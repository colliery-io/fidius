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

//! A short soak run as an ordinary test (FIDIUS-T-0218). It runs native
//! plugins always, and the WASM plugin with the `wasm` feature.

use std::time::Duration;

use fidius_soak::{run, Bounds, Config};

#[test]
fn short_soak_run_passes() {
    let cfg = Config {
        duration: Duration::from_secs(8),
        warmup: Duration::from_secs(3),
        sample_every: Duration::from_millis(500),
        workers: 8,
        seed: 20261130,
        bounds: Bounds::default(),
    };
    let report = run(&cfg);
    println!("{}", report.text());
    assert!(
        report.violations.is_empty(),
        "violations: {:?}",
        report.violations
    );
    for k in &report.kinds {
        assert!(k.calls > 0, "kind {} made no call", k.kind);
    }
    assert!(report.samples.len() >= 10, "too few samples");
    assert!(report.passed, "the run failed its bounds");
}
