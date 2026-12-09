//! Deterministic server scheduling primitives.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Minecraft's normal 20 ticks per second target.
pub const DEFAULT_TICK_INTERVAL: Duration = Duration::from_millis(50);
/// A completed tick and its budget status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickReport {
    /// Sequential tick number.
    pub number: u64,
    /// Execution time.
    pub elapsed: Duration,
    /// Configured budget.
    pub budget: Duration,
}
impl TickReport {
    /// Whether this tick exceeded its budget.
    #[must_use]
    pub fn over_budget(self) -> bool {
        self.elapsed > self.budget
    }
}
/// Measures ticks without prescribing how the caller sleeps or runs I/O.
#[derive(Debug)]
pub struct TickClock {
    budget: Duration,
    number: u64,
}
impl TickClock {
    /// Creates a clock with one time budget per tick.
    #[must_use]
    pub fn new(budget: Duration) -> Self {
        Self { budget, number: 0 }
    }
    /// Starts measurement for one tick.
    #[must_use]
    pub fn begin(&self) -> Instant {
        Instant::now()
    }
    /// Completes a previously started tick.
    pub fn finish(&mut self, started: Instant) -> TickReport {
        self.number += 1;
        TickReport { number: self.number, elapsed: started.elapsed(), budget: self.budget }
    }
}
/// A bounded FIFO admission queue for background work.
#[derive(Debug)]
pub struct WorkQueue<T> {
    capacity: usize,
    entries: VecDeque<T>,
}
impl<T> WorkQueue<T> {
    /// Creates a queue holding at most `capacity` unfinished jobs.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self { capacity, entries: VecDeque::with_capacity(capacity) }
    }
    /// Adds a job, refusing it when overloaded rather than consuming more RAM.
    ///
    /// # Errors
    ///
    /// Returns the supplied item when the queue is at capacity.
    pub fn try_push(&mut self, item: T) -> Result<(), T> {
        if self.entries.len() == self.capacity {
            return Err(item);
        }
        self.entries.push_back(item);
        Ok(())
    }
    /// Removes the oldest queued job.
    pub fn pop(&mut self) -> Option<T> {
        self.entries.pop_front()
    }
    /// Current unfinished-job count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Whether no job is waiting.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_applies_backpressure() {
        let mut queue = WorkQueue::new(1);
        assert_eq!(queue.try_push("first"), Ok(()));
        assert_eq!(queue.try_push("second"), Err("second"));
        assert_eq!(queue.pop(), Some("first"));
    }
    #[test]
    fn tick_numbers_are_monotonic() {
        let mut clock = TickClock::new(DEFAULT_TICK_INTERVAL);
        let first = clock.finish(clock.begin());
        let second = clock.finish(clock.begin());
        assert_eq!((first.number, second.number), (1, 2));
    }
}
