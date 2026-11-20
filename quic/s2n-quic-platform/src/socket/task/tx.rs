// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

use crate::socket::task::worker::RingStats;
use crate::{
    features::Gso,
    message::Message,
    socket::{ring::Consumer, stats, task::events},
};
use core::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use s2n_quic_core::task::cooldown::Cooldown;

pub use events::TxEvents as Events;

pub trait Socket<T: Message> {
    type Error;

    fn send(
        &mut self,
        cx: &mut Context,
        entries: &mut [T],
        events: &mut Events,
        stats: &stats::Sender,
    ) -> Result<(), Self::Error>;
}

pub struct Sender<T: Message, S: Socket<T>> {
    ring: Consumer<T>,
    /// Implementation of a socket that transmits filled slots in the ring buffer
    tx: S,
    events: Events,
    ring_cooldown: Cooldown,
    io_cooldown: Cooldown,
    stats: stats::Sender,
    has_registered_drop_waker: bool,
    ring_stats: RingStats,
    /// crypto-offload: present if this task seals deferred packets
    offload: Option<offload::TxSealer>,
}

impl<T, S> Sender<T, S>
where
    T: Message + Unpin,
    S: Socket<T> + Unpin,
{
    #[inline]
    pub fn new(
        ring: Consumer<T>,
        tx: S,
        gso: Gso,
        cooldown: Cooldown,
        stats: stats::Sender,
    ) -> Self {
        let ring_stats = RingStats::new("tx", ring.capacity());
        Self {
            ring,
            tx,
            events: Events::new(gso),
            ring_cooldown: cooldown.clone(),
            io_cooldown: cooldown,
            stats,
            has_registered_drop_waker: false,
            ring_stats,
            offload: offload::TxSealer::new::<T>(),
        }
    }

    #[inline]
    fn poll_ring(&mut self, watermark: u32, cx: &mut Context) -> Poll<Result<(), ()>> {
        loop {
            let is_loop = self.ring_cooldown.state().is_loop();

            let count = if is_loop {
                self.ring.acquire(watermark)
            } else {
                match self.ring.poll_acquire(watermark, cx) {
                    Poll::Ready(count) => count,
                    Poll::Pending if !self.ring.is_open() => return Err(()).into(),
                    Poll::Pending => 0,
                }
            };

            self.ring_stats.record(count);

            // if the number of free slots increased since last time then yield
            if count > 0 {
                self.ring_cooldown.on_ready();
                return Ok(()).into();
            }

            if is_loop && self.ring_cooldown.on_pending_task(cx).is_sleep() {
                continue;
            }

            return Poll::Pending;
        }
    }
}

impl<T, S> Future for Sender<T, S>
where
    T: Message + Unpin,
    S: Socket<T> + Unpin,
{
    type Output = Option<S::Error>;

    #[inline]
    fn poll(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Self::Output> {
        let this = self.get_mut();

        if !this.has_registered_drop_waker {
            this.has_registered_drop_waker = true;
            this.ring.register_drop_waker(cx);
        }

        let mut pending_wake = false;

        while !this.events.take_blocked() {
            match this.poll_ring(u32::MAX, cx) {
                Poll::Ready(Ok(_)) => {}
                Poll::Ready(Err(_)) => return None.into(),
                Poll::Pending => {
                    if pending_wake {
                        this.ring.wake();
                    }
                    return Poll::Pending;
                }
            }

            // slice the ring data by the number of items we've already received
            let entries = this.ring.data();

            if let Some(offload) = this.offload.as_mut() {
                offload.seal_entries(entries);
            }

            // perform the send syscall
            match this.tx.send(cx, entries, &mut this.events, &this.stats) {
                Ok(_) => {
                    // increment the number of received messages
                    let count = this.events.take_count() as u32;

                    if count > 0 {
                        this.ring.release_no_wake(count);
                        this.io_cooldown.on_ready();
                        pending_wake = true;
                    }
                }
                Err(err) => return Some(err).into(),
            }
        }

        this.io_cooldown.on_pending_task(cx);

        if pending_wake {
            this.ring.wake();
        }

        if !this.ring.is_open() {
            return Poll::Ready(None);
        }
        Poll::Pending
    }
}

/// crypto-offload: seals the packets the endpoint left as cleartext
mod offload {
    use crate::{
        message::Message,
        socket::task::worker::{BatchStats, Job, Segment, Worker},
    };
    use s2n_quic_core::crypto::offload::{self, Reader, Registry, Snapshot};
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };

    /// Process-wide counters, printed when a sender is dropped
    static SEALED: AtomicU64 = AtomicU64::new(0);
    static FAILED: AtomicU64 = AtomicU64::new(0);

    #[derive(Default)]
    struct SealJob {
        snapshot: Option<Arc<Snapshot>>,
        segments: Vec<Segment>,
        sealed: u64,
        failed: u64,
    }

    impl Job for SealJob {
        fn run(&mut self) {
            let (sealed, failed) = seal_all(self.snapshot.as_deref(), &self.segments);
            self.sealed = sealed;
            self.failed = failed;
        }
    }

    pub struct TxSealer {
        reader: Reader,
        segments: Vec<Segment>,
        worker: Option<Worker<SealJob>>,
        stats: BatchStats,
        sealed: u64,
        failed: u64,
    }

    impl TxSealer {
        pub fn new<T: Message>() -> Option<Self> {
            if !T::SUPPORTS_OFFLOAD || !offload::is_enabled() {
                return None;
            }
            let registry = Registry::global();
            // from now on the endpoint may defer sealing to this task
            registry.set_tx_ready(true);
            Some(Self {
                reader: registry.reader(),
                segments: Vec::with_capacity(256),
                worker: Worker::spawn("TX"),
                stats: BatchStats::new("tx"),
                sealed: 0,
                failed: 0,
            })
        }

        /// Seals every marked segment and clears the marks, so entries that stay in the ring
        /// after a partial send are not sealed twice.
        ///
        /// With a worker (`S2N_QUIC_CRYPTO_WORKERS=2`), the second half of the segments is
        /// sealed by the worker in parallel; this returns only when both halves are done, so
        /// packets are sent in ring order.
        #[inline]
        pub fn seal_entries<T: Message>(&mut self, entries: &mut [T]) {
            self.segments.clear();

            for entry in entries {
                let Some(meta) = entry.offload_meta() else {
                    continue;
                };
                let mut mask = meta.mask;
                if mask == 0 {
                    continue;
                }
                let segment_size = meta.segment_size as usize;
                meta.mask = 0;

                let payload = entry.payload_mut();
                let len = payload.len();
                let ptr = payload.as_mut_ptr();

                while mask != 0 {
                    let index = mask.trailing_zeros() as usize;
                    mask &= mask - 1;

                    let start = index * segment_size;
                    if start >= len {
                        self.failed += 1;
                        continue;
                    }
                    let end = (start + segment_size).min(len);
                    self.segments
                        .push(Segment(unsafe { ptr.add(start) }, end - start));
                }
            }

            if self.segments.is_empty() {
                return;
            }

            let started = self.stats.now();
            let snapshot = self.reader.snapshot_arc();

            // split only if there is enough work to pay for the hand-off
            let split = match self.worker.as_ref() {
                Some(_) if self.segments.len() >= 4 => self.segments.len() / 2,
                _ => self.segments.len(),
            };

            if split < self.segments.len() {
                let rest = &self.segments[split..];
                let snapshot = snapshot.clone();
                self.worker.as_mut().unwrap().start(|job| {
                    job.snapshot = snapshot;
                    job.segments.clear();
                    job.segments.extend_from_slice(rest);
                });
            }

            let first = self.sealed == 0;
            let (sealed, failed) = seal_all(snapshot.as_deref(), &self.segments[..split]);
            self.sealed += sealed;
            self.failed += failed;

            let own_done = self.stats.now();
            if split < self.segments.len() {
                let job = self.worker.as_mut().unwrap().wait();
                self.sealed += job.sealed;
                self.failed += job.failed;
            }
            self.stats.record(started, own_done, self.segments.len());

            if first && self.sealed > 0 {
                eprintln!("crypto-offload tx: first packet sealed");
            }
        }
    }

    #[inline]
    fn seal_all(snapshot: Option<&Snapshot>, segments: &[Segment]) -> (u64, u64) {
        let mut sealed = 0;
        let mut failed = 0;
        for segment in segments {
            let segment = unsafe { segment.as_mut() };
            let result = match snapshot {
                Some(snapshot) => offload::seal_short_packet(snapshot, segment),
                None => Err(offload::SealError::NoKeys),
            };
            match result {
                Ok(()) => sealed += 1,
                Err(_) => {
                    // never let the cleartext reach the wire
                    offload::poison(segment);
                    failed += 1;
                }
            }
        }
        (sealed, failed)
    }

    impl Drop for TxSealer {
        fn drop(&mut self) {
            Registry::global().set_tx_ready(false);
            let sealed = SEALED.fetch_add(self.sealed, Ordering::Relaxed) + self.sealed;
            let failed = FAILED.fetch_add(self.failed, Ordering::Relaxed) + self.failed;
            eprintln!("crypto-offload tx: sealed={sealed} failed={failed}");
            self.stats.report("tx");
        }
    }
}
