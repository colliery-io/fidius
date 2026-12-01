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

//! Soak harness for fidius (FIDIUS-T-0218).
//!
//! A soak run calls fixture plugins from many tasks at once for a fixed time,
//! with a random but seeded mix of kinds of call. At the end it compares the
//! resource numbers of the process with the numbers after the warm-up, and
//! fails when one grew past its bound or a call gave an outcome that its kind
//! does not allow. See `docs/src/content/docs/how-to/soak-test.md`.

pub mod cases;
pub mod plugins;
pub mod resources;
pub mod stats;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::cases::{Kind, Rng, KINDS, NOT_COVERED};
use crate::plugins::Plugins;
use crate::resources::Sample;
use crate::stats::{Histogram, Latency, Outcome};

#[derive(Debug, Clone)]
pub struct Config {
    pub duration: Duration,
    /// Samples before the end of the warm-up are not used for the bounds.
    pub warmup: Duration,
    pub sample_every: Duration,
    /// Tasks that make calls at the same time.
    pub workers: u64,
    pub seed: u64,
    pub bounds: Bounds,
}

/// How much each resource can grow from the end of the warm-up to the end of
/// the run before the run fails.
#[derive(Debug, Clone, Serialize)]
pub struct Bounds {
    pub rss_growth_kib: u64,
    pub thread_growth: u64,
    pub fd_growth: u64,
}

impl Default for Bounds {
    fn default() -> Self {
        // Loose on purpose: FIDIUS-T-0218 sets them from the first nightly runs.
        Self {
            rss_growth_kib: 128 * 1024,
            thread_growth: 16,
            fd_growth: 32,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct KindReport {
    pub kind: &'static str,
    pub weight: u32,
    pub calls: u64,
    pub outcomes: Vec<(&'static str, u64)>,
    pub violations: u64,
    pub latency: Latency,
}

#[derive(Debug, Clone, Serialize)]
pub struct Growth {
    pub resource: &'static str,
    pub after_warmup: Option<u64>,
    pub at_end: Option<u64>,
    pub growth: Option<i64>,
    pub bound: u64,
    /// Least-squares slope over the samples after the warm-up, per minute.
    pub slope_per_min: Option<f64>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub seed: u64,
    pub duration_s: f64,
    pub workers: u64,
    pub os: &'static str,
    pub features: Vec<&'static str>,
    pub calls: u64,
    pub kinds: Vec<KindReport>,
    pub growth: Vec<Growth>,
    pub samples: Vec<Sample>,
    /// The first violations, at most 50.
    pub violations: Vec<String>,
    pub violation_count: u64,
    pub not_covered: Vec<&'static str>,
    /// How many times the configured WASM instance was built again after a
    /// cancelled call (FIDIUS-T-0214). 0 without the `wasm` feature.
    pub wasm_rebuilds: u64,
    pub passed: bool,
}

struct Shared {
    counts: Vec<[AtomicU64; 4]>,
    violations: Vec<AtomicU64>,
    hist: Vec<Mutex<Histogram>>,
    first_violations: Mutex<Vec<String>>,
}

const MAX_KEPT_VIOLATIONS: usize = 50;

/// Build and load the plugins, run the soak, and give the report.
pub fn run(cfg: &Config) -> Report {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(64)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let plugins = Arc::new(Plugins::build());
    rt.block_on(run_async(cfg, plugins))
}

async fn run_async(cfg: &Config, plugins: Arc<Plugins>) -> Report {
    let shared = Arc::new(Shared {
        counts: KINDS.iter().map(|_| Default::default()).collect(),
        violations: KINDS.iter().map(|_| AtomicU64::new(0)).collect(),
        hist: KINDS
            .iter()
            .map(|_| Mutex::new(Histogram::default()))
            .collect(),
        first_violations: Mutex::new(Vec::new()),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let start = Instant::now();

    let mut workers = Vec::new();
    for w in 0..cfg.workers {
        let (shared, plugins, stop) = (shared.clone(), plugins.clone(), stop.clone());
        let seed = cfg.seed;
        workers.push(tokio::spawn(async move {
            let mut rng = Rng::new(seed, w);
            while !stop.load(Ordering::Relaxed) {
                let kind = rng.pick();
                let t = Instant::now();
                let r = kind.run(&plugins, &mut rng).await;
                record(&shared, kind, r, t.elapsed());
            }
        }));
    }

    let mut samples = vec![resources::sample(0.0)];
    let deadline = start + cfg.duration;
    loop {
        let next = Instant::now() + cfg.sample_every;
        if next >= deadline {
            tokio::time::sleep_until(deadline.into()).await;
            break;
        }
        tokio::time::sleep_until(next.into()).await;
        samples.push(resources::sample(start.elapsed().as_secs_f64()));
    }
    stop.store(true, Ordering::Relaxed);
    for w in workers {
        let _ = w.await;
    }
    // The last sample is taken after each call in flight has ended.
    samples.push(resources::sample(start.elapsed().as_secs_f64()));

    // Every call has ended: no per-call WASM store may be left, and the
    // configured instance holds at most its own (FIDIUS-T-0214).
    #[cfg(feature = "wasm")]
    let wasm_rebuilds = {
        let (spin, configured) = (
            plugins.wasm_spin.live_stores(),
            plugins.wasm_configured.live_stores(),
        );
        if spin != 0 || configured > 1 {
            shared.first_violations.lock().unwrap().push(format!(
                "wasm stores left alive after the run: {spin} per-call, {configured} configured"
            ));
        }
        plugins.wasm_configured.configured_rebuilds()
    };
    #[cfg(not(feature = "wasm"))]
    let wasm_rebuilds = 0;

    let mut report = report(cfg, &shared, samples, start.elapsed());
    report.wasm_rebuilds = wasm_rebuilds;
    report
}

fn record(shared: &Shared, kind: Kind, r: Result<Outcome, String>, took: Duration) {
    let i = kind.index();
    shared.hist[i]
        .lock()
        .unwrap()
        .record(took.as_micros().min(u64::MAX as u128) as u64);
    match r {
        Ok(o) => {
            shared.counts[i][o.index()].fetch_add(1, Ordering::Relaxed);
        }
        Err(msg) => {
            shared.violations[i].fetch_add(1, Ordering::Relaxed);
            let mut kept = shared.first_violations.lock().unwrap();
            if kept.len() < MAX_KEPT_VIOLATIONS {
                kept.push(format!("{}: {msg}", kind.name()));
            }
        }
    }
}

fn growth(
    resource: &'static str,
    bound: u64,
    after: &[Sample],
    get: impl Fn(&Sample) -> Option<u64>,
) -> Growth {
    let first = after.first().and_then(&get);
    let last = after.last().and_then(&get);
    let growth = match (first, last) {
        (Some(a), Some(b)) => Some(b as i64 - a as i64),
        _ => None,
    };
    let pts: Vec<(f64, f64)> = after
        .iter()
        .filter_map(|s| get(s).map(|v| (s.t_s / 60.0, v as f64)))
        .collect();
    let slope = (pts.len() >= 2).then(|| {
        let n = pts.len() as f64;
        let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
        let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
        let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
        if sxx == 0.0 {
            0.0
        } else {
            sxy / sxx
        }
    });
    Growth {
        resource,
        after_warmup: first,
        at_end: last,
        growth,
        bound,
        slope_per_min: slope,
        passed: growth.is_none_or(|g| g <= bound as i64),
    }
}

fn report(cfg: &Config, shared: &Shared, samples: Vec<Sample>, took: Duration) -> Report {
    let warm = cfg.warmup.as_secs_f64();
    let after: Vec<Sample> = samples.iter().filter(|s| s.t_s >= warm).cloned().collect();
    let b = &cfg.bounds;
    let growth = vec![
        growth("rss_kib", b.rss_growth_kib, &after, |s| s.rss_kib),
        growth("threads", b.thread_growth, &after, |s| s.threads),
        growth("fds", b.fd_growth, &after, |s| s.fds),
    ];

    let kinds: Vec<KindReport> = KINDS
        .iter()
        .enumerate()
        .map(|(i, (k, w))| {
            let outcomes: Vec<(&'static str, u64)> = Outcome::ALL
                .iter()
                .map(|o| {
                    (
                        o.name(),
                        shared.counts[i][o.index()].load(Ordering::Relaxed),
                    )
                })
                .collect();
            let violations = shared.violations[i].load(Ordering::Relaxed);
            KindReport {
                kind: k.name(),
                weight: *w,
                calls: outcomes.iter().map(|o| o.1).sum::<u64>() + violations,
                outcomes,
                violations,
                latency: shared.hist[i].lock().unwrap().summary(),
            }
        })
        .collect();

    let kept = shared.first_violations.lock().unwrap().clone();
    // Violations outside a kind (a store left alive) count too.
    let violation_count: u64 = kinds.iter().map(|k| k.violations).sum::<u64>()
        + kept.iter().filter(|v| v.starts_with("wasm stores")).count() as u64;
    let passed = violation_count == 0 && growth.iter().all(|g| g.passed);
    Report {
        seed: cfg.seed,
        duration_s: took.as_secs_f64(),
        workers: cfg.workers,
        os: std::env::consts::OS,
        features: vec![
            "native",
            #[cfg(feature = "wasm")]
            "wasm",
            #[cfg(feature = "wasi-p3")]
            "wasi-p3",
        ],
        calls: kinds.iter().map(|k| k.calls).sum(),
        kinds,
        growth,
        samples,
        violations: kept,
        violation_count,
        not_covered: NOT_COVERED.to_vec(),
        wasm_rebuilds: 0,
        passed,
    }
}

impl Report {
    /// A short text form for a terminal or a CI job summary.
    pub fn text(&self) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let _ = writeln!(
            s,
            "fidius soak: {} — seed {}, {:.0} s, {} workers, {} calls, os {}, features {}",
            if self.passed { "PASSED" } else { "FAILED" },
            self.seed,
            self.duration_s,
            self.workers,
            self.calls,
            self.os,
            self.features.join("+"),
        );
        let _ = writeln!(
            s,
            "\nresource    after-warmup        end     growth      bound   slope/min"
        );
        for g in &self.growth {
            let f = |v: Option<u64>| v.map_or("n/a".to_string(), |v| v.to_string());
            let _ = writeln!(
                s,
                "{:<10} {:>13} {:>10} {:>10} {:>10} {:>11} {}",
                g.resource,
                f(g.after_warmup),
                f(g.at_end),
                g.growth.map_or("n/a".to_string(), |v| v.to_string()),
                g.bound,
                g.slope_per_min
                    .map_or("n/a".to_string(), |v| format!("{v:.1}")),
                if g.passed { "" } else { "  <-- over bound" },
            );
        }
        let _ = writeln!(
            s,
            "\nkind                       calls        ok  plugin_err     panic  other_err  violations    p50us    p95us    p99us    maxus"
        );
        for k in &self.kinds {
            let o = |n: &str| k.outcomes.iter().find(|x| x.0 == n).map_or(0, |x| x.1);
            let _ = writeln!(
                s,
                "{:<24} {:>8} {:>9} {:>11} {:>9} {:>10} {:>11} {:>8} {:>8} {:>8} {:>8}",
                k.kind,
                k.calls,
                o("ok"),
                o("plugin_error"),
                o("panic"),
                o("other_error"),
                k.violations,
                k.latency.p50_us,
                k.latency.p95_us,
                k.latency.p99_us,
                k.latency.max_us,
            );
        }
        if !self.violations.is_empty() {
            let _ = writeln!(s, "\nfirst violations ({} in all):", self.violation_count);
            for v in &self.violations {
                let _ = writeln!(s, "  {v}");
            }
        }
        if self.features.contains(&"wasm") {
            let _ = writeln!(
                s,
                "\nconfigured WASM instance built again after a cancel: {} times",
                self.wasm_rebuilds
            );
        }
        let _ = writeln!(s, "\nnot covered: {}", self.not_covered.join("; "));
        s
    }
}

/// Parse a duration such as `90s`, `30m` or `2h`. A plain number is seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (num, mul) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1),
        Some('m') => (&s[..s.len() - 1], 60),
        Some('h') => (&s[..s.len() - 1], 3600),
        _ => (s, 1),
    };
    let n: u64 = num
        .parse()
        .map_err(|_| format!("bad duration {s:?}: use a number with s, m or h"))?;
    Ok(Duration::from_secs(n * mul))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("90").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("90s").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("30m").unwrap(), Duration::from_secs(1800));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert!(parse_duration("x").is_err());
    }

    fn s(t: f64, rss: u64) -> Sample {
        Sample {
            t_s: t,
            rss_kib: Some(rss),
            threads: None,
            fds: None,
        }
    }

    #[test]
    fn growth_over_bound_fails_and_missing_numbers_pass() {
        let after = [s(60.0, 1000), s(120.0, 1500), s(180.0, 2000)];
        let g = growth("rss_kib", 999, &after, |s| s.rss_kib);
        assert_eq!(g.growth, Some(1000));
        assert!(!g.passed);
        assert!((g.slope_per_min.unwrap() - 500.0).abs() < 1e-9);
        let g = growth("rss_kib", 1000, &after, |s| s.rss_kib);
        assert!(g.passed);
        let g = growth("threads", 0, &after, |s| s.threads);
        assert!(g.passed && g.growth.is_none());
    }
}
