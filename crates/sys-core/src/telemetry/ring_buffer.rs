//! Fixed-capacity chronological ring buffer for rolling telemetry history (default 60s).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// Default history length in samples (60 seconds at 1 Hz polling).
pub const DEFAULT_HISTORY_CAPACITY: usize = 60;

/// Fixed-capacity FIFO ring buffer retaining the most recent `capacity` samples.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RingBuffer<T> {
    capacity: usize,
    data: VecDeque<T>,
}

impl<T> RingBuffer<T> {
    /// Creates a new ring buffer with the given maximum capacity (minimum 1).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            data: VecDeque::with_capacity(cap),
        }
    }

    /// Creates a ring buffer with [`DEFAULT_HISTORY_CAPACITY`] (60 samples).
    #[must_use]
    pub fn default_history() -> Self {
        Self::new(DEFAULT_HISTORY_CAPACITY)
    }

    /// Pushes a new sample, evicting the oldest if full.
    pub fn push(&mut self, value: T) {
        if self.data.len() == self.capacity {
            self.data.pop_front();
        }
        self.data.push_back(value);
    }

    /// Returns the configured maximum capacity.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the current number of stored samples.
    #[must_use]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Returns `true` if no samples have been pushed yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Returns the most recently pushed sample, if any.
    #[must_use]
    pub fn latest(&self) -> Option<&T> {
        self.data.back()
    }

    /// Iterates over samples from oldest to newest.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator {
        self.data.iter()
    }

    /// Clears all stored samples without changing capacity.
    pub fn clear(&mut self) {
        self.data.clear();
    }

    /// Clones samples in chronological order into a `Vec<T>`.
    #[must_use]
    pub fn to_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.data.iter().cloned().collect()
    }
}

impl<T> Default for RingBuffer<T> {
    fn default() -> Self {
        Self::default_history()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_at_capacity() {
        let mut rb = RingBuffer::new(3);
        assert!(rb.is_empty());
        rb.push(10);
        rb.push(20);
        rb.push(30);
        assert_eq!(rb.to_vec(), vec![10, 20, 30]);
        rb.push(40);
        assert_eq!(rb.to_vec(), vec![20, 30, 40]);
        assert_eq!(rb.latest(), Some(&40));
        assert_eq!(rb.len(), 3);
    }

    #[test]
    fn zero_capacity_clamps_to_one() {
        let mut rb = RingBuffer::new(0);
        assert_eq!(rb.capacity(), 1);
        rb.push(1);
        rb.push(2);
        assert_eq!(rb.to_vec(), vec![2]);
    }
}
