---
title: "Run the Soak Test"
---

<!--
Copyright 2026 Colliery, Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

The soak harness `fidius-soak` calls plugins for a long time, from many tasks
at the same time. It finds problems that a short test does not find: memory,
threads or file descriptors that grow slowly, and failures that occur only
rarely. The nightly workflow runs it for 30 minutes.

## What a run does

1. The harness builds the fixture plugins and loads them:
   - `tests/test-plugin-soak`, a native plugin;
   - `tests/test-plugin-hostcall`, a native plugin that calls host functions;
   - `tests/test-plugin-contract`, the async contract of FIDIUS-A-0012
     section 7 (`execute` and `poll`), called with `call_method_async`, with
     a time limit on one call in four;
   - `tests/wasm-fixtures/macro-async-contract`, the same contract as a WASI
     0.3 plugin (only with the `wasi-p3` feature);
   - `tests/wasm-fixtures/soak`, a WASM plugin (only with the `wasm` feature);
   - a small WASM guest in WAT, in `crates/fidius-soak/src/plugins.rs`, with a
     method that loops for ever: async calls, cancelled calls, and a configured
     instance that is built again after a cancel (only with the `wasm` feature).
2. Many tasks make calls at the same time. Each task picks a kind of call at
   random, by weight, until the time ends.
3. The harness reads the resident memory, the thread count and the count of
   open file descriptors of its process at intervals.
4. At the end, the harness compares each number with its value after the
   warm-up. The run fails when a number grew more than its bound.
5. The run also fails when a call gives an outcome that its kind does not
   allow. For example, an echo call must give back its input.
6. With the `wasm` feature, the run fails when a WASM store is left alive
   after every call has ended. The report says how many times the configured
   instance was built again.

The kinds of call are in `crates/fidius-soak/src/cases.rs`. Each kind has a
weight and the outcomes that it allows.

## Run it

Run the harness with native plugins only:

```sh
cargo run -p fidius-soak --release -- --duration 5m
```

Run it with the WASM plugin too. This needs the `wasm32-wasip2` target:

```sh
rustup target add wasm32-wasip2
cargo run -p fidius-soak --release --features wasm -- --duration 5m --report soak.json
```

The `wasi-p3` feature adds the WASI 0.3 contract plugin. It needs the
`wasm32-wasip3` target too. The nightly run uses it:

```sh
rustup target add wasm32-wasip2 wasm32-wasip3
cargo run -p fidius-soak --release --features wasi-p3 -- --duration 5m
```

The options are:

| Option | Default | What it sets |
|---|---|---|
| `--duration` | `60s` | How long the run is. Use `s`, `m` or `h`. |
| `--warmup` | a tenth of the duration, at least `5s` | The samples before this time are not used for the bounds. |
| `--sample-every` | `10s` | The time between two resource samples. |
| `--workers` | `16` | The number of tasks that make calls at the same time. |
| `--seed` | from the clock | The seed of the random calls. |
| `--report` | none | A file for the full report, as JSON. |
| `--max-rss-growth-kib` | `131072` | The bound on memory growth, in KiB. |
| `--max-thread-growth` | `16` | The bound on thread count growth. |
| `--max-fd-growth` | `32` | The bound on growth of open file descriptors. |

The exit code is 0 when the run passes, 1 when it fails, and 2 when the
harness cannot write the report.

A short run is also a test. `cargo test -p fidius-soak` runs it for 8 seconds
with native plugins. `cargo test -p fidius-soak --features wasm` adds the
WASM plugin.

## Read the report

The first line gives the result, the seed, the duration and the number of
calls.

The resource table gives, for each number:

- the value after the warm-up, and at the end;
- the growth between the two, and its bound;
- the slope per minute, from all samples after the warm-up.

A growth over its bound has the mark `<-- over bound`. A steady positive slope
over a long run can show a leak, also when the growth is under its bound.

The table of kinds gives, for each kind of call:

- the number of calls, and the number of each outcome: `ok`, `plugin_err`,
  `panic` and `other_err`;
- the violations: calls with an outcome or a value that the kind does not
  allow;
- the latency at the 50th, 95th and 99th percentile, and the maximum, in
  microseconds. A percentile is correct to about 12%.

When there are violations, the report gives the first 50. The last line lists
what the run does not cover.

The JSON report has the same data, and each resource sample.

## Do the same run again

Each task has its own random sequence, from the seed and the number of the
task. To do the same calls again, use the seed from the first line of the
report, and the same number of workers:

```sh
cargo run -p fidius-soak --release --features wasm -- --duration 30m --seed 1234567
```

The order in which the calls of different tasks overlap can change from run to
run.

## Add a kind of call

1. Add a variant to `Kind` in `crates/fidius-soak/src/cases.rs`.
2. Add the variant and its weight to `KINDS`.
3. Give the variant a name in `Kind::name`.
4. Write its call in `Kind::run`. Give back `Ok` with the outcome when the
   kind allows it. Give back `Err` with a message when the kind does not allow
   it.
5. If the call needs a new plugin method, add the method to the fixture
   plugins and to the `Soak` interface in `crates/fidius-soak/src/plugins.rs`.
   The interfaces must stay the same, or the WASM plugin does not load.
6. Run `cargo test -p fidius-soak`. The test `every_kind_can_be_picked`
   makes sure that each kind can occur.

## The nightly run

The `soak` job of `.github/workflows/nightly.yml` runs the harness for 30
minutes on Linux, with native and WASM plugins. The job does not block
anything. The job summary shows the text report, and the job uploads the
text and JSON reports as the `soak-report` artifact.
