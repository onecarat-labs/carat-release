//! Resource limits (`api/errors.json#default_limits`) and the meter that enforces them.
//!
//! Every statement, expression node and loop iteration costs at least 1 fuel.
//! Built-ins that process N items/code points in one call must charge about N
//! (`Meter::charge`) BEFORE doing the work, and must check the size of a result
//! BEFORE allocating it (`check_str_len`, `check_list_len`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::error::{LimitKind, Stop, VmResult};

#[derive(Debug, Clone)]
pub struct Limits {
    pub fuel_instructions: u64,
    pub wall_clock: Duration,
    /// Call depth at which a catchable RecursionError is raised.
    pub recursion_depth_catchable: u32,
    /// Call depth at which the run stops with E_LIMIT_DEPTH.
    pub recursion_depth_hard: u32,
    /// Maximum container nesting followed by str/repr/==/json.dumps/copy before
    /// they give up (cycle-safe).
    pub nesting_depth_values: u32,
    pub max_str_code_points: u64,
    pub max_list_items: u64,
    pub max_dict_items: u64,
    pub max_total_memory_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            fuel_instructions: 2_000_000_000,
            wall_clock: Duration::from_secs(3600),
            recursion_depth_catchable: 1000,
            recursion_depth_hard: 2000,
            nesting_depth_values: 200,
            max_str_code_points: 67_108_864,
            max_list_items: 10_000_000,
            max_dict_items: 10_000_000,
            max_total_memory_bytes: 2_147_483_648,
        }
    }
}

/// Live heap bytes of the process, maintained by [`CountingAlloc`] when the binary
/// installs it as the global allocator. Stays 0 otherwise (e.g. in unit tests), in
/// which case only the per-value size checks apply.
pub static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Global allocator wrapper that counts live bytes. Install in the executable:
/// `#[global_allocator] static A: carat_vm::limits::CountingAlloc = carat_vm::limits::CountingAlloc;`
pub struct CountingAlloc;

// SAFETY: delegates every call unchanged to the system allocator; only bookkeeping is added.
unsafe impl std::alloc::GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc(layout) };
        if !p.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, layout) };
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc_zeroed(layout) };
        if !p.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { std::alloc::System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            LIVE_BYTES.fetch_add(new_size, Ordering::Relaxed);
            LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        p
    }
}

pub struct Meter {
    pub limits: Limits,
    fuel_left: u64,
    /// Fuel remaining at which the clock, memory and cancel flag are checked next.
    next_slow_check: u64,
    deadline: Instant,
    /// Heap bytes in use when the run started (Runtime overhead is not billed to the program).
    baseline_bytes: usize,
    pub peak_bytes: usize,
    /// Set from another thread (Ctrl+C, Runtime shutdown) to stop the run at the next check.
    pub cancel: Arc<AtomicBool>,
}

const SLOW_CHECK_INTERVAL: u64 = 16_384;

impl Meter {
    pub fn new(limits: Limits) -> Self {
        let fuel_left = limits.fuel_instructions;
        Meter {
            deadline: Instant::now() + limits.wall_clock,
            next_slow_check: fuel_left.saturating_sub(SLOW_CHECK_INTERVAL),
            fuel_left,
            baseline_bytes: LIVE_BYTES.load(Ordering::Relaxed),
            peak_bytes: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            limits,
        }
    }

    /// Start a fresh fuel and wall-clock budget (REPL: one budget per entered snippet).
    pub fn restart(&mut self) {
        self.fuel_left = self.limits.fuel_instructions;
        self.next_slow_check = self.fuel_left.saturating_sub(SLOW_CHECK_INTERVAL);
        self.deadline = Instant::now() + self.limits.wall_clock;
    }

    /// Push the wall-clock deadline back by the time a human took to answer a
    /// Runtime or program dialog (that wait has its own timer and is not program time).
    pub fn extend_deadline(&mut self, waited: Duration) {
        self.deadline += waited;
    }

    /// Time left before the global wall-clock deadline (zero when already past).
    pub fn remaining_wall_clock(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// The stop to return when a host operation (e.g. RUNTIME.SLEEP) ran into the deadline.
    pub fn deadline_stop(&self) -> Stop {
        Stop::limit(LimitKind::Deadline, format!("wall-clock limit of {} s exceeded", self.limits.wall_clock.as_secs()))
    }

    /// Fuel still available (a nested Skill interpreter gets no more than this).
    pub fn remaining_fuel(&self) -> u64 {
        self.fuel_left
    }

    pub fn fuel_used(&self) -> u64 {
        self.limits.fuel_instructions - self.fuel_left
    }

    /// Charge one unit. Call for every statement, expression node and loop iteration.
    #[inline]
    pub fn tick(&mut self) -> VmResult<()> {
        self.charge(1)
    }

    /// Charge `n` units (work proportional to data size).
    #[inline]
    pub fn charge(&mut self, n: u64) -> VmResult<()> {
        if n > self.fuel_left {
            self.fuel_left = 0;
            return Err(Stop::limit(LimitKind::Fuel, format!("fuel limit of {} instructions exhausted", self.limits.fuel_instructions)));
        }
        self.fuel_left -= n;
        if self.fuel_left <= self.next_slow_check { self.slow_check() } else { Ok(()) }
    }

    #[cold]
    fn slow_check(&mut self) -> VmResult<()> {
        self.next_slow_check = self.fuel_left.saturating_sub(SLOW_CHECK_INTERVAL);
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Stop::limit(LimitKind::Deadline, "run cancelled"));
        }
        if Instant::now() >= self.deadline {
            return Err(Stop::limit(LimitKind::Deadline, format!("wall-clock limit of {} s exceeded", self.limits.wall_clock.as_secs())));
        }
        self.check_memory()
    }

    /// Check the cancel flag, the wall-clock deadline and memory right now, without
    /// charging fuel. For single operations that can run long between charges
    /// (e.g. one regex search over a large text).
    pub fn check_now(&mut self) -> VmResult<()> {
        self.slow_check()
    }

    /// Compare live heap bytes with the limit. Also called right after large allocations.
    pub fn check_memory(&mut self) -> VmResult<()> {
        let used = LIVE_BYTES.load(Ordering::Relaxed).saturating_sub(self.baseline_bytes);
        self.peak_bytes = self.peak_bytes.max(used);
        if used as u64 > self.limits.max_total_memory_bytes {
            return Err(Stop::limit(LimitKind::Memory, format!("memory limit of {} bytes exceeded", self.limits.max_total_memory_bytes)));
        }
        Ok(())
    }

    /// Call BEFORE building a str of `code_points` code points.
    pub fn check_str_len(&mut self, code_points: u64) -> VmResult<()> {
        if code_points > self.limits.max_str_code_points {
            return Err(Stop::limit(LimitKind::Memory, format!("str of {code_points} code points exceeds the limit of {}", self.limits.max_str_code_points)));
        }
        // Worst case 4 bytes per code point must still fit in the memory budget.
        self.check_reserve(code_points.saturating_mul(1))
    }

    /// Call BEFORE building a list of `items` items.
    pub fn check_list_len(&mut self, items: u64) -> VmResult<()> {
        if items > self.limits.max_list_items {
            return Err(Stop::limit(LimitKind::Memory, format!("list of {items} items exceeds the limit of {}", self.limits.max_list_items)));
        }
        self.check_reserve(items.saturating_mul(std::mem::size_of::<crate::value::Value>() as u64))
    }

    /// Call BEFORE inserting into a dict that would then have `items` entries.
    pub fn check_dict_len(&mut self, items: u64) -> VmResult<()> {
        if items > self.limits.max_dict_items {
            return Err(Stop::limit(LimitKind::Memory, format!("dict of {items} items exceeds the limit of {}", self.limits.max_dict_items)));
        }
        Ok(())
    }

    /// Refuse an allocation of about `bytes` that would exceed the memory budget.
    pub fn check_reserve(&mut self, bytes: u64) -> VmResult<()> {
        let used = LIVE_BYTES.load(Ordering::Relaxed).saturating_sub(self.baseline_bytes) as u64;
        if used.saturating_add(bytes) > self.limits.max_total_memory_bytes {
            return Err(Stop::limit(LimitKind::Memory, format!("allocation of about {bytes} bytes would exceed the memory limit of {}", self.limits.max_total_memory_bytes)));
        }
        Ok(())
    }
}
