// Copyright 2026 Colliery, Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Fixed-memory latency histogram and per-case counters.
//!
//! The harness runs for many minutes, so it must not grow its own memory with
//! the number of calls: a growing harness would hide a leak in fidius. Each
//! histogram is a fixed array of buckets.

use serde::Serialize;

/// Sub-buckets per power of two. Bucket width is about 1/8 of its value, so a
/// percentile is exact to about 12%.
const SUB: u32 = 8;
const BUCKETS: usize = (64 * SUB) as usize;

pub struct Histogram {
    counts: Box<[u64; BUCKETS]>,
    max_us: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            counts: Box::new([0; BUCKETS]),
            max_us: 0,
        }
    }
}

// Values below 8 get one bucket each. Above, each power of two `2^p` splits
// into 8 buckets by the three bits after the leading one.
fn bucket(us: u64) -> usize {
    if us < SUB as u64 {
        return us as usize;
    }
    let p = 63 - us.leading_zeros(); // floor(log2), at least 3
    let sub = (us >> (p - 3)) & 7;
    (SUB + (p - 3) * SUB) as usize + sub as usize
}

fn bucket_low(i: usize) -> u64 {
    if i < SUB as usize {
        return i as u64;
    }
    let j = i - SUB as usize;
    let p = (j / SUB as usize) as u32 + 3;
    let sub = (j % SUB as usize) as u64;
    (8 | sub) << (p - 3)
}

impl Histogram {
    pub fn record(&mut self, us: u64) {
        let b = bucket(us).min(BUCKETS - 1);
        self.counts[b] += 1;
        self.max_us = self.max_us.max(us);
    }

    pub fn count(&self) -> u64 {
        self.counts.iter().sum()
    }

    /// The lower edge of the bucket that holds the `q` quantile, in µs.
    pub fn quantile(&self, q: f64) -> u64 {
        let n = self.count();
        if n == 0 {
            return 0;
        }
        let rank = ((q * n as f64).ceil() as u64).max(1);
        let mut seen = 0;
        for (i, c) in self.counts.iter().enumerate() {
            seen += c;
            if seen >= rank {
                return bucket_low(i);
            }
        }
        self.max_us
    }

    pub fn summary(&self) -> Latency {
        Latency {
            p50_us: self.quantile(0.50),
            p95_us: self.quantile(0.95),
            p99_us: self.quantile(0.99),
            max_us: self.max_us,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Latency {
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

/// The outcome classes of one call, as the report counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    PluginError,
    Panic,
    OtherError,
}

impl Outcome {
    pub const ALL: [Outcome; 4] = [
        Outcome::Ok,
        Outcome::PluginError,
        Outcome::Panic,
        Outcome::OtherError,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::PluginError => "plugin_error",
            Outcome::Panic => "panic",
            Outcome::OtherError => "other_error",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_monotonic_and_cover_their_values() {
        let mut last = 0;
        for us in [0u64, 1, 7, 8, 9, 15, 16, 100, 1_000, 65_535, 1 << 40] {
            let b = bucket(us);
            assert!(b >= last, "bucket for {us} went down");
            last = b;
            assert!(bucket_low(b) <= us, "bucket low above value {us}");
            if b + 1 < BUCKETS {
                assert!(bucket_low(b + 1) > us, "value {us} above its bucket");
            }
        }
    }

    #[test]
    fn quantiles_are_within_a_bucket() {
        let mut h = Histogram::default();
        for us in 1..=1000 {
            h.record(us);
        }
        let p50 = h.quantile(0.5) as f64;
        assert!((p50 - 500.0).abs() / 500.0 < 0.13, "p50 {p50}");
        assert_eq!(h.summary().max_us, 1000);
    }
}
