// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

use crate::{
    endpoint::Endpoint,
    event::{self, EndpointPublisher, IntoEvent as _},
    inet::SocketAddress,
    io::{rx::Rx, tx::Tx},
    task::cooldown::Cooldown,
    time::clock::{ClockWithTimer, Timer},
};
use core::pin::Pin;

pub mod select;
use select::Select;

#[cfg(feature = "std")]
mod loop_stats {
    use crate::time::Timestamp;
    use std::time::{Duration, Instant};

    pub struct LoopStats {
        on: bool,
        last: Instant,
        iters: u64,
        busy: Duration,
        rx: Duration,
        by_rx: u64,
        by_tx: u64,
        by_timer: u64,
        by_app: u64,
    }

    impl LoopStats {
        pub fn new() -> Self {
            Self {
                on: std::env::var("S2N_QUIC_OFFLOAD_STATS")
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(0)
                    != 0,
                last: Instant::now(),
                iters: 0,
                busy: Duration::ZERO,
                rx: Duration::ZERO,
                by_rx: 0,
                by_tx: 0,
                by_timer: 0,
                by_app: 0,
            }
        }

        #[inline]
        pub fn on(&self) -> bool {
            self.on
        }

        #[inline]
        pub fn record(
            &mut self,
            wake: Timestamp,
            mid: Option<Timestamp>,
            sleep: Timestamp,
            causes: (bool, bool, bool, bool),
        ) {
            if !self.on {
                return;
            }
            self.iters += 1;
            self.busy += sleep.saturating_duration_since(wake);
            if let Some(mid) = mid {
                self.rx += mid.saturating_duration_since(wake);
            }
            self.by_rx += causes.0 as u64;
            self.by_tx += causes.1 as u64;
            self.by_timer += causes.2 as u64;
            self.by_app += causes.3 as u64;

            let wall = self.last.elapsed();
            if wall >= Duration::from_secs(1) {
                let w = wall.as_nanos() as f64;
                let n = self.iters as f64;
                eprintln!(
                    "crypto-offload endpoint stats: iters={} busy={:.1}% (receive {:.1}%, transmit+rest {:.1}%) \
                     {:.0}ns/iter wakeups: rx={} tx={} timer={} app={}",
                    self.iters,
                    100.0 * self.busy.as_nanos() as f64 / w,
                    100.0 * self.rx.as_nanos() as f64 / w,
                    100.0 * (self.busy.saturating_sub(self.rx)).as_nanos() as f64 / w,
                    self.busy.as_nanos() as f64 / n,
                    self.by_rx,
                    self.by_tx,
                    self.by_timer,
                    self.by_app,
                );
                *self = Self {
                    on: true,
                    last: Instant::now(),
                    ..Self::new()
                };
            }
        }
    }
}

#[cfg(not(feature = "std"))]
mod loop_stats {
    use crate::time::Timestamp;

    pub struct LoopStats;

    impl LoopStats {
        pub fn new() -> Self {
            Self
        }
        pub fn on(&self) -> bool {
            false
        }
        pub fn record(
            &mut self,
            _wake: Timestamp,
            _mid: Option<Timestamp>,
            _sleep: Timestamp,
            _causes: (bool, bool, bool, bool),
        ) {
        }
    }
}

pub trait Stats {
    fn publish<P: event::EndpointPublisher>(&mut self, publisher: &mut P);
}

pub struct EventLoop<E, C, R, T, S> {
    pub endpoint: E,
    pub clock: C,
    pub rx: R,
    pub tx: T,
    pub cooldown: Cooldown,
    pub stats: S,
}

impl<E, C, R, T, S> EventLoop<E, C, R, T, S>
where
    E: Endpoint,
    C: ClockWithTimer,
    R: Rx<PathHandle = E::PathHandle>,
    T: Tx<PathHandle = E::PathHandle>,
    S: Stats,
{
    /// Starts running the endpoint event loop in an async task
    pub async fn start(self, local_addr: SocketAddress) {
        let Self {
            mut endpoint,
            clock,
            mut rx,
            mut tx,
            mut cooldown,
            mut stats,
        } = self;

        /// Creates a event publisher with the endpoint's subscriber
        macro_rules! publisher {
            ($timestamp:expr) => {{
                let timestamp = $timestamp;
                let subscriber = endpoint.subscriber();
                event::EndpointPublisherSubscriber::new(
                    event::builder::EndpointMeta {
                        endpoint_type: E::ENDPOINT_TYPE,
                        timestamp,
                    },
                    None,
                    subscriber,
                )
            }};
        }

        publisher!(clock.get_time()).on_platform_event_loop_started(
            event::builder::PlatformEventLoopStarted {
                local_address: local_addr.into_event(),
            },
        );

        let mut timer = clock.timer();
        let mut loop_stats = loop_stats::LoopStats::new();

        loop {
            // Poll for RX readiness
            let rx_ready = rx.ready();

            // Poll for TX readiness
            let tx_ready = tx.ready();

            // Poll for any application-driven updates
            let mut wakeups = endpoint.wakeups(&clock);

            // TODO use the [pin macro](https://doc.rust-lang.org/std/pin/macro.pin.html) once
            // available in MSRV
            //
            // See https://github.com/aws/s2n-quic/issues/1751
            let wakeups = unsafe {
                // Safety: the wakeups future is on the stack and won't move
                Pin::new_unchecked(&mut wakeups)
            };

            // Poll for timer expiration
            let timer_ready = timer.ready();

            // Concurrently poll all of the futures and wake up on the first one that's ready
            let select = Select::new(rx_ready, tx_ready, wakeups, timer_ready);

            let select = cooldown.wrap(select);

            let select::Outcome {
                rx_result,
                tx_result,
                timeout_expired,
                application_wakeup,
            } = if let Ok(outcome) = select.await {
                outcome
            } else {
                // The endpoint has shut down; stop the event loop
                return;
            };

            let causes = (
                rx_result.is_some(),
                tx_result.is_some(),
                timeout_expired,
                application_wakeup,
            );

            // notify the application that we woke up and why
            let wakeup_timestamp = clock.get_time();
            {
                let mut publisher = publisher!(wakeup_timestamp);

                publisher.on_platform_event_loop_wakeup(event::builder::PlatformEventLoopWakeup {
                    timeout_expired,
                    rx_ready: rx_result.is_some(),
                    tx_ready: tx_result.is_some(),
                    application_wakeup,
                });

                stats.publish(&mut publisher);
            }

            match rx_result {
                Some(Ok(())) => {
                    // we received some packets. give them to the endpoint.
                    rx.queue(|queue| {
                        endpoint.receive(queue, &clock);
                    });
                }
                Some(Err(error)) => {
                    // The RX provider has encountered an error. shut down the event loop
                    let mut publisher = publisher!(clock.get_time());
                    rx.handle_error(error, &mut publisher);
                    return;
                }
                None => {
                    // We didn't receive any packets; nothing to do
                }
            }

            match tx_result {
                Some(Ok(())) => {
                    // The TX queue was full and now has capacity. The endpoint can now continue to
                    // transmit
                }
                Some(Err(error)) => {
                    // The RX provider has encountered an error. shut down the event loop
                    let mut publisher = publisher!(clock.get_time());
                    tx.handle_error(error, &mut publisher);
                    return;
                }
                None => {
                    // The TX queue is either waiting to be flushed or has capacity. Either way, we
                    // call `endpoint.transmit` to at least update the clock and poll any timer
                    // expirations.
                }
            }

            let mid = loop_stats.on().then(|| clock.get_time());

            // Let the endpoint transmit, if possible
            tx.queue(|queue| {
                endpoint.transmit(queue, &clock);
            });

            // Get the next expiration from the endpoint and update the timer
            let timeout = endpoint.timeout();
            if let Some(timeout) = timeout {
                timer.update(timeout);
            }

            let sleep_timestamp = clock.get_time();
            loop_stats.record(wakeup_timestamp, mid, sleep_timestamp, causes);
            // compute the relative timeout to the current time
            let timeout = timeout.map(|t| t.saturating_duration_since(sleep_timestamp));
            // compute how long it took to process the current iteration
            let processing_duration = sleep_timestamp.saturating_duration_since(wakeup_timestamp);

            // publish the event to the application
            publisher!(sleep_timestamp).on_platform_event_loop_sleep(
                event::builder::PlatformEventLoopSleep {
                    timeout,
                    processing_duration,
                },
            );
        }
    }
}
