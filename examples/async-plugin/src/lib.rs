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

//! The async plugin of the example `09_async_calls`.
//!
//! One source, two builds:
//! - `cargo build`: a native cdylib. `work` runs on the plugin's own tokio
//!   runtime, and the host cancels it at its next await point.
//! - `cargo build --target wasm32-wasip3`: a WASI 0.3 component. `work` is an
//!   async export, and the host cancels it by dropping its store.

#![allow(async_fn_in_trait)]

include!("interface.rs");

/// Wait `ms` milliseconds without holding a thread.
#[cfg(not(target_family = "wasm"))]
async fn nap(ms: u64) {
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
}

/// Wait `ms` milliseconds with the WASI 0.3 clock.
#[cfg(target_family = "wasm")]
async fn nap(ms: u64) {
    wasip3::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
}

const BACKEND: &str = if cfg!(target_family = "wasm") {
    "wasm"
} else {
    "native"
};

pub struct SleepyWorker;

#[fidius::plugin_impl(Worker, crate = "fidius")]
impl Worker for SleepyWorker {
    async fn work(&self, ms: u64) -> String {
        nap(ms).await;
        format!("{BACKEND}: worked {ms} ms")
    }
}

#[cfg(not(target_family = "wasm"))]
fidius::fidius_plugin_registry!();
