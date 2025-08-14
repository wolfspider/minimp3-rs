
use alloc::vec;
use std::vec::Vec;
use zeroize::Zeroize;

/// A safe, owned ring buffer for `u8` that:
/// - starts zero-initialized
/// - securely zeroes memory on drop
#[derive(Debug)]

pub struct SecureRing {
    buf: Vec<u8>,
    first: u32, // index of oldest (head)
    len: u32,   // live bytes in the ring
}

impl SecureRing {
    pub fn with_capacity(cap: usize) -> Self {
        assert!(cap > 0);
        Self {
            buf: vec![0u8; cap],
            first: 0,
            len: 0,
        }
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.buf.len()
    }
    #[inline]
    fn cap_u32(&self) -> u32 {
        self.buf.len() as u32
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }
    #[inline]
    pub fn free_space(&self) -> usize {
        self.capacity() - self.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    // ---- C-equivalent helpers (no modulo) ----

    #[inline]
    fn next(i: u32, cap: u32) -> u32 {
        if i + 1 == cap { 0 } else { i + 1 }
    }

    /* #[inline]
    fn prev(i: u32, cap: u32) -> u32 {
        if i > 0 { i - 1 } else { cap - 1 }
    } */

    #[inline]
    fn one_past_last(i: u32, len: u32, cap: u32) -> u32 {
        // same cases as C:
        if len == cap {
            i
        } else if i >= cap - len {
            len - (cap - i)
        } else {
            i + len
        }
    }

    // ---- Readable (head) views ----

    /// Returns (&head_contiguous, &head_wrap); total = self.len()
    pub fn as_slices(&self) -> (&[u8], &[u8]) {
        let cap = self.cap_u32();
        let f = self.first as usize;
        let l = self.len as usize;
        if l == 0 {
            return (&[], &[]);
        }

        // contiguous head length = min(cap - first, len)
        let head = ((cap - self.first) as usize).min(l);
        let s1 = &self.buf[f..f + head];
        let rem = l - head;
        let s2 = if rem > 0 { &self.buf[0..rem] } else { &[] };
        (s1, s2)
    }

    /// If head is contiguous (or empty), returns Some(&head). Else None.
    pub fn contiguous_head(&self) -> Option<&[u8]> {
        let (s1, s2) = self.as_slices();
        if s2.is_empty() { Some(s1) } else { None }
    }

    // ---- Consume (head) ----

    /// Advance head by n (no modulo), n <= len guaranteed by caller.
    pub fn consume(&mut self, n: usize) {
        debug_assert!(n <= self.len());
        let cap = self.cap_u32();
        let add = n as u32;

        // first += add with one wrap max (since add <= cap)
        let space_to_end = cap - self.first;
        if add <= space_to_end {
            self.first += add;
        } else {
            self.first = add - space_to_end;
        }
        self.len -= add;
    }

    /// Optional: zeroize bytes as they are consumed.
    pub fn consume_zeroize(&mut self, n: usize) {
        debug_assert!(n <= self.len());
        let cap = self.capacity();
        let f = self.first as usize;
        let head = (cap - f).min(n);

        let (left, right) = self.buf.split_at_mut(f);
        right[..head].zeroize();
        if n > head {
            left[..(n - head)].zeroize();
        }
        self.consume(n);
    }

    // ---- Writable (tail) zero-copy views ----

    /// Return the two free tail regions you may write into directly.
    /// Write at most s1.len() into s1, then (optionally) into s2.
    pub fn free_slices_mut(&mut self) -> (&mut [u8], &mut [u8]) {
        let cap = self.capacity();
        let free = self.free_space();
        if free == 0 {
            return (&mut [], &mut []);
        }

        let tail = Self::one_past_last(self.first, self.len, self.cap_u32()) as usize;
        let (left, right) = self.buf.split_at_mut(tail);

        // first chunk length = min(cap - tail, free)
        let first_chunk = (cap - tail).min(free);
        let s1 = &mut right[..first_chunk];

        let rem = free - first_chunk;
        let s2 = if rem > 0 { &mut left[..rem] } else { &mut [] };
        (s1, s2)
    }

    /// Tell the ring how many bytes were actually written into the free
    /// regions.
    pub fn did_write(&mut self, n: usize) {
        debug_assert!(n <= self.free_space());
        self.len += n as u32;
    }

    // ---- Byte-at-a-time push/pop with identical semantics to C ----

    /// push_cont: if not full, append at tail; if full, overwrite oldest
    /// and advance first.
    pub fn push_cont(&mut self, byte: u8) {
        let cap = self.cap_u32();
        if self.len < cap {
            let dest = Self::one_past_last(self.first, self.len, cap) as usize;
            self.buf[dest] = byte;
            self.len += 1;
        } else {
            let idx = self.first as usize;
            self.buf[idx] = byte;
            self.first = Self::next(self.first, cap);
        }
    }

    /// pop oldest byte (debug-asserts non-empty)
    pub fn pop(&mut self) -> u8 {
        debug_assert!(self.len > 0);
        let cap = self.cap_u32();
        let b = self.buf[self.first as usize];
        self.first = Self::next(self.first, cap);
        self.len -= 1;
        b
    }
}

impl Drop for SecureRing {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            self.buf.zeroize(); // securely wipe
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_c_semantics() {
        let mut r = SecureRing::with_capacity(4);
        r.push_cont(10);
        r.push_cont(20);
        r.push_cont(30);
        r.push_cont(40);
        assert_eq!(r.len(), 4);

        // full: overwrites oldest (10) and advances `first`
        r.push_cont(50);

        assert_eq!(r.pop(), 20);
        assert_eq!(r.pop(), 30);
        assert_eq!(r.pop(), 40);
        assert_eq!(r.pop(), 50);
        assert!(r.is_empty());
    }

    #[test]
    fn fifo_wrap() {
        let mut r = SecureRing::with_capacity(4);
        for &b in &[10, 20, 30, 40, 50] {
            r.push_cont(b);
        }
        assert_eq!(r.pop(), 20);
        assert_eq!(r.pop(), 30);
        assert_eq!(r.pop(), 40);
        assert_eq!(r.pop(), 50);
    }
}
