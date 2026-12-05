// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

use crate::socket::task::worker::RingStats;
use crate::{
    message::Message,
    socket::{ring::Producer, stats, task::events},
};
use core::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use s2n_quic_core::task::cooldown::Cooldown;

pub use events::RxEvents as Events;

pub trait Socket<T: Message> {
    type Error;

    fn recv(
        &mut self,
        cx: &mut Context,
        entries: &mut [T],
        events: &mut Events,
        stats: &stats::Sender,
    ) -> Result<(), Self::Error>;
}

pub struct Receiver<T: Message, S: Socket<T>> {
    ring: Producer<T>,
    /// Primary socket (high priority in priority mode, only socket in normal mode)
    rx: S,
    /// Optional low-priority socket for priority scheduling
    socket_low: Option<S>,
    ring_cooldown: Cooldown,
    io_cooldown: Cooldown,
    stats: stats::Sender,
    has_registered_drop_waker: bool,
    ring_stats: RingStats,
    /// crypto-offload: present if this task opens packets for the endpoint
    offload: Option<offload::RxOpener>,
}

impl<T, S> Receiver<T, S>
where
    T: Message + Unpin,
    S: Socket<T> + Unpin,
{
    /// Creates a new Receiver.
    ///
    /// If `socket_low` is provided, the receiver operates in priority mode:
    /// `rx` is the high-priority socket (drained first), `socket_low` is the low-priority socket.
    #[inline]
    pub fn new(
        ring: Producer<T>,
        rx: S,
        socket_low: Option<S>,
        cooldown: Cooldown,
        stats: stats::Sender,
    ) -> Self {
        let ring_stats = RingStats::new("rx", ring.capacity());
        Self {
            ring,
            rx,
            socket_low,
            ring_cooldown: cooldown.clone(),
            io_cooldown: cooldown,
            stats,
            has_registered_drop_waker: false,
            ring_stats,
            offload: offload::RxOpener::new::<T>(),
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

            let capacity = self.ring.capacity();
            self.ring_stats.record(capacity.saturating_sub(count));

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

impl<T, S> Future for Receiver<T, S>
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

        let mut events = Events::default();
        let mut pending_wake = false;

        macro_rules! poll_ring {
            () => {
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
            };
        }

        macro_rules! drain_socket {
            ($socket:expr $(, $on_recv:expr)?) => {{
                let entries = this.ring.data();
                match $socket.recv(cx, entries, &mut events, &this.stats) {
                    Ok(_) => {
                        let count = events.take_count() as u32;
                        if count > 0 {
                            if let Some(offload) = this.offload.as_mut() {
                                offload.open_entries(&mut this.ring.data()[..count as usize]);
                            }
                            $( this.stats.on_recv_socket_packets($on_recv, count as usize); )?
                            this.ring.release_no_wake(count);
                            this.io_cooldown.on_ready();
                            pending_wake = true;
                        }
                        Ok(count)
                    }
                    Err(err) => Err(err),
                }
            }};
        }

        if this.socket_low.is_some() {
            // Priority mode: drain high-priority socket completely, then allow
            // the low-priority socket a single drain before looping back.
            loop {
                // Drain the high-priority socket until it is blocked.
                while !events.take_blocked() {
                    poll_ring!();

                    if let Err(err) = drain_socket!(&mut this.rx, true) {
                        return Some(err).into();
                    }
                }

                // High-priority socket is blocked. Give the low-priority socket one drain call.
                poll_ring!();

                if let Err(err) = drain_socket!(this.socket_low.as_mut().unwrap(), false) {
                    return Some(err).into();
                }

                // If the low-priority socket is also blocked, we're done.
                // Otherwise loop back to drain the high-priority socket again.
                if events.take_blocked() {
                    break;
                }
            }
        } else {
            while !events.take_blocked() {
                poll_ring!();

                if let Err(err) = drain_socket!(&mut this.rx) {
                    return Some(err).into();
                }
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

/// crypto-offload: opens short packets of the registered connection before the endpoint sees them
mod offload {
    use crate::{
        message::Message,
        socket::task::worker::{BatchStats, Job, Segment, Worker},
    };
    use s2n_quic_core::{
        crypto::offload::{self, OpenError, Reader, Registry, RxState, Snapshot},
        path::LocalAddress,
    };
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };

    static OPENED: AtomicU64 = AtomicU64::new(0);
    static FAILED: AtomicU64 = AtomicU64::new(0);

    /// A segment plus where its result goes
    #[derive(Clone, Copy)]
    struct Item {
        segment: Segment,
        entry: u32,
        index: u8,
    }

    #[derive(Default)]
    struct OpenJob {
        snapshot: Option<Arc<Snapshot>>,
        state: RxState,
        items: Vec<Item>,
        opened: Vec<bool>,
        failed: u64,
    }

    impl Job for OpenJob {
        fn run(&mut self) {
            let Some(snapshot) = self.snapshot.as_deref() else {
                self.opened.clear();
                self.opened.resize(self.items.len(), false);
                return;
            };
            self.failed = open_all(snapshot, &mut self.state, &self.items, &mut self.opened);
        }
    }

    /// Opens `items`, writing one result per item into `opened`; returns the AEAD failures
    #[inline]
    fn open_all(
        snapshot: &Snapshot,
        state: &mut RxState,
        items: &[Item],
        opened: &mut Vec<bool>,
    ) -> u64 {
        opened.clear();
        let mut failed = 0;
        for item in items {
            let segment = unsafe { item.segment.as_mut() };
            let ok = match offload::open_short_packet(snapshot, state, segment) {
                Ok(()) => true,
                Err(OpenError::Crypto) => {
                    failed += 1;
                    false
                }
                Err(_) => false,
            };
            opened.push(ok);
        }
        failed
    }

    pub struct RxOpener {
        reader: Reader,
        state: RxState,
        local_address: LocalAddress,
        items: Vec<Item>,
        opened: Vec<bool>,
        masks: Vec<u64>,
        worker: Option<Worker<OpenJob>>,
        stats: BatchStats,
        count: u64,
        /// AEAD failures (the inline path then retries the packet)
        failed: u64,
    }

    impl RxOpener {
        pub fn new<T: Message>() -> Option<Self> {
            if !T::SUPPORTS_OFFLOAD || !offload::is_enabled() {
                return None;
            }
            Some(Self {
                reader: Registry::global().reader(),
                state: RxState::default(),
                local_address: Default::default(),
                items: Vec::with_capacity(256),
                opened: Vec::with_capacity(256),
                masks: Vec::with_capacity(256),
                worker: Worker::spawn("RX"),
                stats: BatchStats::new("rx"),
                count: 0,
                failed: 0,
            })
        }

        /// Opens what it can and records, per entry, which GRO segments were opened.
        ///
        /// With a worker (`S2N_QUIC_CRYPTO_WORKERS=2`), the second half of the segments is
        /// opened in parallel; this returns only when both halves are done.
        #[inline]
        pub fn open_entries<T: Message>(&mut self, entries: &mut [T]) {
            let Some(snapshot) = self.reader.snapshot_arc() else {
                return;
            };

            self.items.clear();
            for (entry_index, entry) in entries.iter_mut().enumerate() {
                // only the segment size is needed; the header is read again by the endpoint
                let Some(segment_size) = entry
                    .rx_read(&self.local_address)
                    .map(|message| message.segment_size)
                else {
                    continue;
                };
                if segment_size == 0 {
                    continue;
                }
                let payload = entry.payload_mut();
                // segments past 64 can't be flagged; they take the inline path
                for (index, segment) in payload.chunks_mut(segment_size).take(64).enumerate() {
                    self.items.push(Item {
                        segment: Segment(segment.as_mut_ptr(), segment.len()),
                        entry: entry_index as u32,
                        index: index as u8,
                    });
                }
            }

            if self.items.is_empty() {
                return;
            }

            let started = self.stats.now();
            let split = match self.worker.as_ref() {
                Some(_) if self.items.len() >= 4 => self.items.len() / 2,
                _ => self.items.len(),
            };

            // the worker expands packet numbers from the same reference as this thread
            if split < self.items.len() {
                let rest = &self.items[split..];
                let state = self.state;
                let snapshot = snapshot.clone();
                self.worker.as_mut().unwrap().start(|job| {
                    job.snapshot = Some(snapshot);
                    job.state = state;
                    job.items.clear();
                    job.items.extend_from_slice(rest);
                });
            }

            self.failed += open_all(
                &snapshot,
                &mut self.state,
                &self.items[..split],
                &mut self.opened,
            );

            // collect the results of both halves into the entries' masks
            let masks = &mut self.masks;
            masks.clear();
            masks.resize(entries.len(), 0);
            let mut mark = |items: &[Item], opened: &[bool], count: &mut u64| {
                for (item, ok) in items.iter().zip(opened) {
                    if *ok {
                        *count += 1;
                        if let Some(mask) = masks.get_mut(item.entry as usize) {
                            *mask |= 1u64 << item.index;
                        }
                    }
                }
            };
            let before = self.count;
            mark(&self.items[..split], &self.opened, &mut self.count);

            let own_done = self.stats.now();
            if split < self.items.len() {
                let job = self.worker.as_mut().unwrap().wait();
                mark(&self.items[split..], &job.opened, &mut self.count);
                self.failed += job.failed;
                self.state.merge(&job.state);
            }
            self.stats.record(started, own_done, self.items.len());

            for (entry, mask) in entries.iter_mut().zip(self.masks.iter()) {
                if let Some(meta) = entry.offload_meta() {
                    meta.mask = *mask;
                }
            }

            if before == 0 && self.count > 0 {
                eprintln!("crypto-offload rx: first packet opened");
            }
            if before / 2_000_000 != self.count / 2_000_000 {
                eprintln!(
                    "crypto-offload rx: opened={} failed={}",
                    self.count, self.failed
                );
            }
        }
    }

    impl Drop for RxOpener {
        fn drop(&mut self) {
            let opened = OPENED.fetch_add(self.count, Ordering::Relaxed) + self.count;
            let failed = FAILED.fetch_add(self.failed, Ordering::Relaxed) + self.failed;
            eprintln!("crypto-offload rx: opened={opened} failed={failed}");
            self.stats.report("rx");
        }
    }
}
