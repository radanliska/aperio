//! A byte-bounded ring of serialized events. Keeps the newest events; counts what it pushed out.

use std::collections::VecDeque;

/// Bookkeeping cost charged per entry on top of its text (the `String` header and the deque slot).
const ENTRY_OVERHEAD: usize = 32;

pub struct Ring {
    cap: usize,
    bytes: usize,
    dropped: u64,
    lines: VecDeque<String>,
}

impl Ring {
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            cap: cap_bytes.max(1024),
            bytes: 0,
            dropped: 0,
            lines: VecDeque::new(),
        }
    }

    /// Appends a line, evicting the oldest ones to stay within the cap. A line bigger than the
    /// whole ring is dropped.
    pub fn push(&mut self, line: String) {
        let cost = line.len() + ENTRY_OVERHEAD;
        if cost > self.cap {
            self.dropped += 1;
            return;
        }
        while self.bytes + cost > self.cap {
            match self.lines.pop_front() {
                Some(old) => {
                    self.bytes -= old.len() + ENTRY_OVERHEAD;
                    self.dropped += 1;
                }
                None => break,
            }
        }
        self.bytes += cost;
        self.lines.push_back(line);
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Bytes charged to the ring (text plus bookkeeping).
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The held lines, oldest first.
    pub fn snapshot(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_stays_within_its_cap_and_keeps_the_newest() {
        let mut ring = Ring::new(4096);
        for i in 0..1000 {
            ring.push(format!("{i:0>100}"));
            assert!(ring.bytes() <= ring.capacity());
        }
        let lines = ring.snapshot();
        assert!(lines.len() < 40);
        assert!(lines.last().unwrap().ends_with("999"));
        assert_eq!(ring.dropped() as usize, 1000 - lines.len());
    }

    #[test]
    fn a_line_bigger_than_the_ring_is_dropped() {
        let mut ring = Ring::new(2048);
        ring.push("x".repeat(5000));
        assert!(ring.is_empty());
        assert_eq!(ring.dropped(), 1);
    }
}
