//! Tears server bootstrap.
use std::time::Duration;
use tears_core::{DEFAULT_TICK_INTERVAL, TickClock, WorkQueue};
use tears_protocol::PacketLimits;

fn main() {
    let tick_budget = DEFAULT_TICK_INTERVAL;
    let packet_limits = PacketLimits::default();
    let background_jobs: WorkQueue<()> = WorkQueue::new(256);
    let mut clock = TickClock::new(tick_budget);
    println!("Tears 0.1.0 — Minecraft Java 1.21.11 foundation");
    println!("tick budget: {} ms", duration_ms(tick_budget));
    println!("packet limit: {} bytes", packet_limits.max_packet_bytes);
    let report = clock.finish(clock.begin());
    debug_assert!(background_jobs.is_empty());
    debug_assert!(!report.over_budget());
}
fn duration_ms(duration: Duration) -> u128 {
    duration.as_millis()
}
