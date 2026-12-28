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

//! Async calls (FIDIUS-A-0012): one async plugin, built as a native cdylib
//! and as a WASI 0.3 component, called with `call_method_async` and a time
//! limit that the host sets with `tokio::time::timeout`.
//!
//! The plugin is the crate `examples/async-plugin`: one `async fn work` that
//! waits, then reports. This example builds it twice with cargo (into
//! `target/example-async-plugin`), loads each build, and on each one:
//!
//! 1. calls `work(50)` inside a 2 s time limit;
//! 2. calls `work(10000)` inside a 100 ms time limit: the timeout drops the
//!    future, and the drop cancels the call in the plugin;
//! 3. starts 20 calls of `work(200)` at once on a host runtime with 2
//!    workers: they take about 200 ms in total, because no call holds a host
//!    thread while the plugin waits.
//!
//! Run both halves (Rust 1.100 or later, with the `wasm32-wasip3` target:
//! `rustup target add wasm32-wasip3 --toolchain 1.100.0`):
//!
//! ```sh
//! cargo +1.100.0 run -p fidius-examples --features wasi-p3 --example 09_async_calls
//! ```
//!
//! Without `--features wasi-p3`, it runs the native half only:
//! `cargo run -p fidius-examples --example 09_async_calls`.
#![allow(async_fn_in_trait)]

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use fidius::{PluginHandle, PluginHost};
use tokio::time::timeout;

// The interface, the same file the plugin builds from.
include!("../async-plugin/src/interface.rs");

/// The plugin crate.
fn plugin_crate() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("async-plugin")
}

/// Where the plugin builds go.
fn build_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/example-async-plugin")
}

/// Build the plugin crate with the cargo (and toolchain) that runs this example.
fn build_plugin(args: &[&str]) {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .arg("build")
        .args(args)
        .arg("--manifest-path")
        .arg(plugin_crate().join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", build_dir())
        .status()
        .expect("run cargo build for examples/async-plugin");
    assert!(
        status.success(),
        "the build of examples/async-plugin failed"
    );
}

/// Build the native cdylib and load it.
fn load_native() -> PluginHandle {
    build_plugin(&[]);
    let host = PluginHost::builder()
        .search_path(build_dir().join("debug"))
        // The worker count of the plugin's own tokio runtime. Without it the
        // runtime has the author's default, or 1 worker.
        .async_workers(2)
        .build()
        .expect("build the host");
    let plugin = host.load("SleepyWorker").expect("load the native plugin");
    PluginHandle::from_loaded(plugin).expect("the plugin needs no config")
}

/// Build the WASI 0.3 component, put it in a package directory, and load it.
#[cfg(feature = "wasi-p3")]
fn load_wasm() -> PluginHandle {
    build_plugin(&["--target", "wasm32-wasip3", "--release"]);
    let component = build_dir().join("wasm32-wasip3/release/fidius_example_async_plugin.wasm");
    let packages = build_dir().join("packages");
    let package = packages.join("worker");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("package.toml"),
        "[package]\nname = \"worker\"\nversion = \"0.1.0\"\ninterface = \"worker\"\n\
         interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\ncategory = \"example\"\n\n\
         [wasm]\ncomponent = \"worker.wasm\"\n",
    )
    .unwrap();
    std::fs::copy(&component, package.join("worker.wasm")).expect("copy the component");
    let host = PluginHost::builder()
        .search_path(&packages)
        .build()
        .expect("build the host");
    host.load_wasm("worker", &__fidius_Worker::Worker_WASM_DESCRIPTOR)
        .expect("load the WASM plugin")
}

/// The same three steps on each backend.
async fn run(backend: &str, handle: PluginHandle) {
    let worker = WorkerClient::from_handle(handle).expect("the plugin has this interface");

    // 1. A call that ends inside its time limit.
    let out = timeout(Duration::from_secs(2), worker.work_async(&50))
        .await
        .expect("work(50) ends inside 2 s")
        .expect("work(50) succeeds");
    println!("{backend}: work(50) gave {out:?}");

    // 2. A call that does not end inside its time limit. `timeout` drops the
    //    future; the drop is the cancel.
    let start = Instant::now();
    let result = timeout(Duration::from_millis(100), worker.work_async(&10_000)).await;
    assert!(result.is_err(), "work(10000) must not end inside 100 ms");
    println!(
        "{backend}: work(10000) stopped by a 100 ms time limit after {} ms",
        start.elapsed().as_millis()
    );

    // 3. Many calls in flight. Each future is `Send + 'static`: spawn it.
    let start = Instant::now();
    let calls: Vec<_> = (0..20)
        .map(|_| tokio::spawn(worker.work_async(&200)))
        .collect();
    for call in calls {
        call.await.expect("join").expect("work(200) succeeds");
    }
    println!(
        "{backend}: 20 calls of work(200) at once took {} ms",
        start.elapsed().as_millis()
    );
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    run("native", load_native()).await;

    #[cfg(feature = "wasi-p3")]
    run("wasm", load_wasm()).await;

    #[cfg(not(feature = "wasi-p3"))]
    println!("wasm: not run; add `--features wasi-p3` (Rust 1.100 or later, target wasm32-wasip3)");
}
