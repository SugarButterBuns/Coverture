//! Port of `BetterShuffleOrder`: a shuffle order whose insertions are placed contiguously (rather
//! than randomly spread out like media3's `DefaultShuffleOrder`), plus a small PRNG.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A small SplitMix64 pseudo-random generator used for shuffling (equivalent in role to Kotlin's
/// `Random.Default`). Seedable for deterministic tests.
#[derive(Clone, Debug)]
pub struct ShuffleRng(u64);

impl ShuffleRng {
    /// A generator with a fixed seed.
    pub fn with_seed(seed: u64) -> Self {
        Self(seed)
    }

    /// A generator seeded from the clock and a process-wide counter.
    pub fn from_entropy() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
        let c = COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        Self(t ^ c.rotate_left(17))
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A uniformly distributed integer in `0..=max` (like Kotlin's `(0..max).random()`).
    pub fn up_to_inclusive(&mut self, max: usize) -> usize {
        let range = max as u64 + 1;
        // Lemire's multiply-shift reduction (bias is negligible for queue sizes).
        ((self.next_u64() as u128 * range as u128) >> 64) as usize
    }
}

/// A shuffle order over `len` heap (insertion-order) indices: `shuffled[i]` is the heap index
/// played at shuffled position `i`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BetterShuffleOrder {
    shuffled: Vec<usize>,
    index_in_shuffled: Vec<usize>,
}

impl BetterShuffleOrder {
    /// Build an order from an explicit permutation of `0..len`.
    ///
    /// # Panics
    /// If `shuffled` is not a permutation of `0..shuffled.len()`.
    pub fn from_order(shuffled: Vec<usize>) -> Self {
        let mut index_in_shuffled = vec![usize::MAX; shuffled.len()];
        for (i, &s) in shuffled.iter().enumerate() {
            assert!(s < shuffled.len() && index_in_shuffled[s] == usize::MAX, "not a permutation");
            index_in_shuffled[s] = i;
        }
        Self { shuffled, index_in_shuffled }
    }

    /// Like [`from_order`](Self::from_order), but returns `None` instead of panicking if `shuffled`
    /// is not a permutation of `0..shuffled.len()`.
    pub fn try_from_order(shuffled: Vec<usize>) -> Option<Self> {
        let mut seen = vec![false; shuffled.len()];
        for &s in &shuffled {
            if s >= seen.len() || seen[s] {
                return None;
            }
            seen[s] = true;
        }
        Some(Self::from_order(shuffled))
    }

    /// A random order of `len` items. If `start_index` is given, that item is swapped to the front
    /// so it plays first (the `BetterShuffleOrder(length, startIndex)` constructor).
    pub fn new(len: usize, start_index: Option<usize>, rng: &mut ShuffleRng) -> Self {
        let mut shuffled = vec![0usize; len];
        for i in 0..len {
            let swap_index = rng.up_to_inclusive(i);
            shuffled[i] = shuffled[swap_index];
            shuffled[swap_index] = i;
        }
        if let Some(start) = start_index
            && let Some(pos) = shuffled.iter().position(|&s| s == start) {
                shuffled.swap(0, pos);
            }
        Self::from_order(shuffled)
    }

    /// The number of items.
    pub fn len(&self) -> usize {
        self.shuffled.len()
    }

    /// Whether the order is empty.
    pub fn is_empty(&self) -> bool {
        self.shuffled.is_empty()
    }

    /// The permutation (`shuffled[i]` = heap index at shuffled position `i`).
    pub fn as_slice(&self) -> &[usize] {
        &self.shuffled
    }

    /// The shuffled position of a heap index.
    pub fn position_of(&self, heap_index: usize) -> usize {
        self.index_in_shuffled[heap_index]
    }

    /// The heap index played after `index`, if any.
    pub fn next_index(&self, index: usize) -> Option<usize> {
        self.shuffled.get(self.index_in_shuffled[index] + 1).copied()
    }

    /// The heap index played before `index`, if any.
    pub fn previous_index(&self, index: usize) -> Option<usize> {
        let pos = self.index_in_shuffled[index];
        pos.checked_sub(1).map(|p| self.shuffled[p])
    }

    /// The last heap index in the order.
    pub fn last_index(&self) -> Option<usize> {
        self.shuffled.last().copied()
    }

    /// The first heap index in the order.
    pub fn first_index(&self) -> Option<usize> {
        self.shuffled.first().copied()
    }

    /// Port of `cloneAndInsert`: `count` items were inserted into the heap at `insertion_index`.
    /// They are placed contiguously in the order, right where the item previously at
    /// `insertion_index` was played (or at the end if appended).
    pub fn clone_and_insert(&self, insertion_index: usize, count: usize, rng: &mut ShuffleRng) -> Self {
        if self.shuffled.is_empty() {
            return Self::new(count, None, rng);
        }
        let len = self.shuffled.len();
        let mut new_shuffled = vec![0usize; len + count];
        let pivot = if insertion_index < len { self.index_in_shuffled[insertion_index] } else { len };
        for (i, &value) in self.shuffled.iter().enumerate() {
            let mut current = value;
            if current > insertion_index {
                current += count;
            }
            if i <= pivot {
                new_shuffled[i] = current;
            } else {
                new_shuffled[i + count] = current;
            }
        }
        if insertion_index < len {
            for i in 0..count {
                new_shuffled[pivot + i + 1] = insertion_index + i + 1;
            }
        } else {
            for i in 0..count {
                new_shuffled[pivot + i] = insertion_index + i;
            }
        }
        Self::from_order(new_shuffled)
    }

    /// Port of `cloneAndRemove`: heap items `from..to_exclusive` were removed.
    pub fn clone_and_remove(&self, from: usize, to_exclusive: usize) -> Self {
        let removed = to_exclusive - from;
        let mut new_shuffled = Vec::with_capacity(self.shuffled.len() - removed);
        for &s in &self.shuffled {
            if (from..to_exclusive).contains(&s) {
                continue;
            }
            new_shuffled.push(if s >= from { s - removed } else { s });
        }
        Self::from_order(new_shuffled)
    }

    /// Port of `cloneAndClear`.
    pub fn clone_and_clear(&self) -> Self {
        Self::from_order(Vec::new())
    }
}
