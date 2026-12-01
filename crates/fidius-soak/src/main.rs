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

//! `fidius-soak`: run the soak harness from the command line.

use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Parser;
use fidius_soak::{parse_duration, run, Bounds, Config};

/// Run a mix of fidius plugin calls for a fixed time, and report leaks.
#[derive(Parser)]
#[command(name = "fidius-soak")]
struct Args {
    /// How long to run, for example `90s`, `30m` or `2h`.
    #[arg(long, default_value = "60s", value_parser = parse_duration)]
    duration: Duration,
    /// Samples before this time are not used for the bounds. Default: a tenth
    /// of the duration, at least 5 s.
    #[arg(long, value_parser = parse_duration)]
    warmup: Option<Duration>,
    /// Time between two resource samples.
    #[arg(long, default_value = "10s", value_parser = parse_duration)]
    sample_every: Duration,
    /// Tasks that make calls at the same time.
    #[arg(long, default_value_t = 16)]
    workers: u64,
    /// Seed of the call sequence. Default: from the clock. The report gives it.
    #[arg(long)]
    seed: Option<u64>,
    /// Write the full report as JSON to this file.
    #[arg(long)]
    report: Option<std::path::PathBuf>,
    /// Bound on resident memory growth after the warm-up, in KiB.
    #[arg(long)]
    max_rss_growth_kib: Option<u64>,
    /// Bound on thread count growth after the warm-up.
    #[arg(long)]
    max_thread_growth: Option<u64>,
    /// Bound on open file descriptor growth after the warm-up.
    #[arg(long)]
    max_fd_growth: Option<u64>,
}

fn main() -> ExitCode {
    let a = Args::parse();
    let seed = a.seed.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1)
    });
    let d = Bounds::default();
    let cfg = Config {
        duration: a.duration,
        warmup: a
            .warmup
            .unwrap_or_else(|| (a.duration / 10).max(Duration::from_secs(5))),
        sample_every: a.sample_every,
        workers: a.workers,
        seed,
        bounds: Bounds {
            rss_growth_kib: a.max_rss_growth_kib.unwrap_or(d.rss_growth_kib),
            thread_growth: a.max_thread_growth.unwrap_or(d.thread_growth),
            fd_growth: a.max_fd_growth.unwrap_or(d.fd_growth),
        },
    };
    eprintln!(
        "fidius-soak: seed {seed}, {} s, {} workers; building the fixture plugins",
        cfg.duration.as_secs(),
        cfg.workers
    );
    let report = run(&cfg);
    print!("{}", report.text());
    if let Some(path) = a.report {
        let json = serde_json::to_string_pretty(&report).expect("report to JSON");
        if let Err(e) = std::fs::write(&path, json) {
            eprintln!("fidius-soak: cannot write {}: {e}", path.display());
            return ExitCode::from(2);
        }
    }
    if report.passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
