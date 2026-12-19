//! The shared time base: `CLOCK_MONOTONIC`, which is system-wide, so the daemon, vrserver and games
//! (also inside Steam's pressure-vessel containers, which share the kernel) agree on it.

/// `CLOCK_MONOTONIC` now, in nanoseconds.
pub fn monotonic_now_ns() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    // CLOCK_MONOTONIC is never negative.
    (t.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(t.tv_nsec as u64)
}
