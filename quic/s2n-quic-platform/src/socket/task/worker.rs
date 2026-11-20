// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

//! crypto-offload step 5: one pinned, busy-polling helper thread that a socket task hands half
//! of each batch to (fork-join). The socket task waits for the helper before the batch moves
//! on, so packet order never changes.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Instant,
};

fn stats_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env::<u32>("S2N_QUIC_OFFLOAD_STATS").unwrap_or(0) != 0)
}

const REPORT_EVERY: u64 = 100_000;

pub struct BatchStats {
    on: bool,
    label: &'static str,
    created: Instant,
    batches: u64,
    segments: u64,
    own_ns: u64,
    wait_ns: u64,
    max_wait_ns: u64,
}

impl BatchStats {
    pub fn new(label: &'static str) -> Self {
        Self {
            on: stats_enabled(),
            label,
            created: Instant::now(),
            batches: 0,
            segments: 0,
            own_ns: 0,
            wait_ns: 0,
            max_wait_ns: 0,
        }
    }

    #[inline]
    pub fn now(&self) -> Option<Instant> {
        self.on.then(Instant::now)
    }

    #[inline]
    pub fn record(&mut self, start: Option<Instant>, own_done: Option<Instant>, segments: usize) {
        let (Some(start), Some(own_done)) = (start, own_done) else {
            return;
        };
        let end = Instant::now();
        let wait = (end - own_done).as_nanos() as u64;
        self.batches += 1;
        self.segments += segments as u64;
        self.own_ns += (own_done - start).as_nanos() as u64;
        self.wait_ns += wait;
        self.max_wait_ns = self.max_wait_ns.max(wait);
        if self.batches % REPORT_EVERY == 0 {
            self.report(self.label);
        }
    }

    pub fn report(&self, label: &str) {
        if !self.on || self.batches == 0 {
            return;
        }
        let wall = self.created.elapsed().as_nanos() as f64;
        let n = self.batches as f64;
        eprintln!(
            "crypto-offload {label} stats: batches={} segs/batch={:.1} own={:.0}ns/batch wait={:.0}ns/batch (max {}ns) \
             crypto-section={:.1}% of task wall (own {:.1}%, wait {:.1}%)",
            self.batches,
            self.segments as f64 / n,
            self.own_ns as f64 / n,
            self.wait_ns as f64 / n,
            self.max_wait_ns,
            100.0 * (self.own_ns + self.wait_ns) as f64 / wall,
            100.0 * self.own_ns as f64 / wall,
            100.0 * self.wait_ns as f64 / wall,
        );
    }
}

pub struct RingStats {
    on: bool,
    label: &'static str,
    capacity: u32,
    created: Instant,
    empty: u64,
    buckets: [u64; 4],
    fill_sum: u64,
    ready: u64,
}

impl RingStats {
    pub fn new(label: &'static str, capacity: u32) -> Self {
        Self {
            on: stats_enabled(),
            label,
            capacity: capacity.max(1),
            created: Instant::now(),
            empty: 0,
            buckets: [0; 4],
            fill_sum: 0,
            ready: 0,
        }
    }

    #[inline]
    pub fn record(&mut self, fill: u32) {
        if !self.on {
            return;
        }
        if fill == 0 {
            self.empty += 1;
            return;
        }
        let pct = fill as u64 * 100 / self.capacity as u64;
        let b = match pct {
            0..=9 => 0,
            10..=49 => 1,
            50..=89 => 2,
            _ => 3,
        };
        self.buckets[b] += 1;
        self.fill_sum += fill as u64;
        self.ready += 1;
        if self.ready % REPORT_EVERY == 0 {
            self.report();
        }
    }

    pub fn report(&self) {
        if !self.on || self.ready == 0 {
            return;
        }
        let n = self.ready as f64;
        let total = (self.ready + self.empty) as f64;
        eprintln!(
            "crypto-offload {} ring stats: capacity={} samples={} empty={:.1}% avg-fill-when-ready={:.1} ({:.1}% of cap) \
             fill<10%={:.1}% 10-50%={:.1}% 50-90%={:.1}% >=90%={:.1}% (of non-empty) wall={:.1}s",
            self.label,
            self.capacity,
            self.ready + self.empty,
            100.0 * self.empty as f64 / total,
            self.fill_sum as f64 / n,
            100.0 * self.fill_sum as f64 / n / self.capacity as f64,
            100.0 * self.buckets[0] as f64 / n,
            100.0 * self.buckets[1] as f64 / n,
            100.0 * self.buckets[2] as f64 / n,
            100.0 * self.buckets[3] as f64 / n,
            self.created.elapsed().as_secs_f64(),
        );
    }
}

/// Work handed to a helper
pub trait Job: Default + Send + 'static {
    fn run(&mut self);
}

pub struct Worker<J: Job> {
    shared: Arc<Shared<J>>,
    seq: u64,
}

struct Shared<J> {
    /// Incremented by the socket task to post a job
    posted: AtomicU64,
    /// Set by the helper to the job number it finished
    done: AtomicU64,
    stop: AtomicBool,
    job: Mutex<J>,
    timing: bool,
    direction: &'static str,
    created: Instant,
    /// Time spent inside `Job::run`, and the number of jobs
    busy_ns: AtomicU64,
    jobs: AtomicU64,
}

impl<J: Job> Worker<J> {
    /// Spawns a helper if `S2N_QUIC_CRYPTO_WORKERS >= 2`, pinned to `S2N_QUIC_CRYPTO_<dir>_WORKER_CPU`
    pub fn spawn(direction: &'static str) -> Option<Self> {
        let workers = env::<usize>("S2N_QUIC_CRYPTO_WORKERS").unwrap_or(1);
        if workers < 2 {
            return None;
        }
        let cpu = env::<usize>(&format!("S2N_QUIC_CRYPTO_{direction}_WORKER_CPU"));

        let shared = Arc::new(Shared {
            posted: AtomicU64::new(0),
            done: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            job: Mutex::new(J::default()),
            timing: stats_enabled(),
            direction,
            created: Instant::now(),
            busy_ns: AtomicU64::new(0),
            jobs: AtomicU64::new(0),
        });

        let worker = shared.clone();
        std::thread::Builder::new()
            .name(format!("s2n-quic-{}w", direction.to_lowercase()))
            .spawn(move || {
                if let Some(cpu) = cpu {
                    pin(cpu, direction);
                }
                eprintln!("crypto-offload {direction}: worker started, cpu={cpu:?}");
                worker.run();
            })
            .expect("could not spawn the crypto worker");

        Some(Self { shared, seq: 0 })
    }

    /// Fills in and posts a job
    pub fn start(&mut self, fill: impl FnOnce(&mut J)) {
        fill(&mut self.shared.job.lock().unwrap());
        self.seq += 1;
        self.shared.posted.store(self.seq, Ordering::Release);
    }

    /// Waits for the posted job and returns it, to read the results
    pub fn wait(&mut self) -> MutexGuard<'_, J> {
        while self.shared.done.load(Ordering::Acquire) != self.seq {
            core::hint::spin_loop();
        }
        self.shared.job.lock().unwrap()
    }
}

impl<J: Job> Drop for Worker<J> {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if self.shared.timing {
            self.shared.report();
        }
    }
}

impl<J> Shared<J> {
    fn report(&self) {
        let jobs = self.jobs.load(Ordering::Relaxed);
        if jobs == 0 {
            return;
        }
        let wall = self.created.elapsed().as_nanos() as f64;
        let busy = self.busy_ns.load(Ordering::Relaxed) as f64;
        eprintln!(
            "crypto-offload {} worker stats: jobs={} busy={:.1}% of wall ({:.0}ns/job)",
            self.direction,
            jobs,
            100.0 * busy / wall,
            busy / jobs as f64,
        );
    }
}

impl<J: Job> Shared<J> {
    fn run(&self) {
        let mut seen = 0;
        let mut idle: u32 = 0;
        while !self.stop.load(Ordering::Acquire) {
            let posted = self.posted.load(Ordering::Acquire);
            if posted == seen {
                // busy-poll; back off a little if nothing arrives for a long time
                idle = idle.saturating_add(1);
                if idle > 1_000_000 {
                    std::thread::yield_now();
                } else {
                    core::hint::spin_loop();
                }
                continue;
            }
            idle = 0;
            seen = posted;
            if self.timing {
                let t = Instant::now();
                self.job.lock().unwrap().run();
                self.busy_ns
                    .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
                if self.jobs.fetch_add(1, Ordering::Relaxed) % REPORT_EVERY == REPORT_EVERY - 1 {
                    self.report();
                }
            } else {
                self.job.lock().unwrap().run();
            }
            self.done.store(posted, Ordering::Release);
        }
    }
}

fn env<T: core::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

#[cfg(target_os = "linux")]
fn pin(cpu: usize, direction: &str) {
    unsafe {
        let mut set: libc::cpu_set_t = core::mem::zeroed();
        libc::CPU_SET(cpu, &mut set);
        if libc::sched_setaffinity(0, core::mem::size_of::<libc::cpu_set_t>(), &set) != 0 {
            eprintln!("crypto-offload {direction}: could not pin worker to cpu {cpu}");
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn pin(_cpu: usize, _direction: &str) {}

/// A slice of a ring entry's payload, sent to a worker
#[derive(Clone, Copy)]
pub struct Segment(pub *mut u8, pub usize);

// Safety: segments point into ring entries that the socket task owns until the batch moves on;
// the socket task waits for the worker before that.
unsafe impl Send for Segment {}

impl Segment {
    /// # Safety
    /// The segment must still be owned by the calling socket task (see above).
    #[inline]
    pub unsafe fn as_mut(&self) -> &mut [u8] {
        core::slice::from_raw_parts_mut(self.0, self.1)
    }
}
