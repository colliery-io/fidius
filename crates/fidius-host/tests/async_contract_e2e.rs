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

//! The contract of FIDIUS-A-0012 section 7, as cloacina will use it
//! (FIDIUS-T-0215), on native and on WASM from one trait source
//! (`tests/wasm-fixtures/macro-async-contract/src/interface.rs`):
//!
//! 1. One trait: an `async fn execute` and an `async fn poll`, both
//!    `Result<_, PluginError>`.
//! 2. `PluginHandle::call_method_async` gives a `Send + 'static` future the
//!    host awaits on its own tokio runtime; many calls are in flight.
//! 3. The time limit is the host's: `tokio::time::timeout` around the call;
//!    the drop stops the work (the plugin never reports it finished).
//! 4. A plugin error arrives as `CallError::Plugin`.
//! 5. A trigger's cursor goes in and out through `poll`.
//!
//! The same function, [`run_contract`], runs against both handles.

#![cfg(all(feature = "async", feature = "wasm", feature = "wasi-p3"))]
#![allow(unexpected_cfgs, async_fn_in_trait)]

extern crate fidius_core as fidius_guest;

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use fidius_host::{CallError, PluginHandle, PluginHost};
use fidius_macro::{host_interface, plugin_interface};
use fidius_test::dylib_fixture;

include!("../../../tests/wasm-fixtures/macro-async-contract/src/interface.rs");

use __fidius_Provider::{METHOD_EXECUTE, METHOD_POLL};

/// The host side of `ContractHost`: which tasks started and finished.
#[derive(Default)]
struct Recorder {
    started: Mutex<HashSet<u64>>,
    finished: Mutex<HashSet<u64>>,
}

impl ContractHost for Recorder {
    fn started(&self, id: u64) {
        self.started.lock().unwrap().insert(id);
    }
    fn finished(&self, id: u64) {
        self.finished.lock().unwrap().insert(id);
    }
}

fn table(host: &Arc<Recorder>) -> *const fidius_core::host_ffi::HostFunctionTable {
    __fidius_host_ContractHost::__fidius_build_host_table(host.clone() as Arc<dyn ContractHost>)
}

fn native(host: &Arc<Recorder>) -> PluginHandle {
    let fixture = dylib_fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-contract"),
    )
    .build();
    let plugins = PluginHost::builder()
        .search_path(fixture.dir())
        .build()
        .unwrap();
    let plugin = plugins
        .load("NativeProvider")
        .expect("load the native provider");
    let bound = fidius_host::host_import::bind_host_interface(
        &plugin.library,
        "ContractHost",
        ContractHostBinding::INTERFACE_HASH,
        ContractHostBinding::INTERFACE_VERSION,
        || table(host),
    )
    .expect("bind ContractHost");
    assert!(bound, "the native provider does not import ContractHost");
    PluginHandle::from_loaded(plugin).unwrap()
}

fn wasm(host: &Arc<Recorder>, root: &std::path::Path) -> PluginHandle {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    let bytes = BYTES.get_or_init(|| {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/wasm-fixtures/macro-async-contract");
        let status = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip3", "--release"])
            .current_dir(&fixture)
            .status()
            .expect("run `cargo build --target wasm32-wasip3`");
        assert!(status.success(), "macro-async-contract build failed");
        std::fs::read(fixture.join("target/wasm32-wasip3/release/macro_async_contract.wasm"))
            .unwrap()
    });
    let dir = root.join("provider");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        "[package]\nname = \"provider\"\nversion = \"0.1.0\"\ninterface = \"provider\"\n\
         interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\ncategory = \"test\"\n\n\
         [wasm]\ncomponent = \"guest.wasm\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("guest.wasm"), bytes).unwrap();
    let plugins = PluginHost::builder().search_path(root).build().unwrap();
    let handle = plugins
        .load_wasm("provider", &__fidius_Provider::Provider_WASM_DESCRIPTOR)
        .expect("load the WASM provider");
    // SAFETY: `table` builds a fresh, leaked (process-lifetime) table.
    unsafe { handle.bind_wasm_host_table(table(host)) }.expect("bind ContractHost");
    handle
}

/// The future `call_method_async` gives is `Send + 'static`.
fn assert_send_static<T: Send + 'static>(t: T) -> T {
    t
}

/// The contract, the same for every backend. Many calls in flight on a
/// 2-worker host runtime; a time limit on every third call.
fn run_contract(what: &str, handle: PluginHandle, host: Arc<Recorder>) {
    const CALLS: u64 = 60;
    const WORK_MS: u64 = 300;
    const LIMITED_WORK_MS: u64 = 1_500;
    const LIMIT: Duration = Duration::from_millis(100);

    // Two workers and two blocking threads: a call that held a thread
    // would make the unlimited calls take about 40 × 300 ms / 2 = 6 s.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let handle = Arc::new(handle);
    rt.block_on(async {
        let started = Instant::now();
        let calls: Vec<_> = (0..CALLS)
            .map(|id| {
                let limited = id % 3 == 0;
                let ms = if limited { LIMITED_WORK_MS } else { WORK_MS };
                let call = assert_send_static(
                    handle.call_method_async::<_, String>(METHOD_EXECUTE, &(id, ms, false)),
                );
                tokio::spawn(async move {
                    if limited {
                        (id, tokio::time::timeout(LIMIT, call).await.ok())
                    } else {
                        (id, Some(call.await))
                    }
                })
            })
            .collect();
        let mut limited = Vec::new();
        for call in calls {
            match call.await.unwrap() {
                (id, Some(r)) => assert_eq!(r.unwrap(), format!("done:{id}"), "{what}"),
                (id, None) => limited.push(id),
            }
        }
        let took = started.elapsed();
        println!(
            "{what}: {CALLS} calls in {took:?}, {} stopped by the time limit",
            limited.len()
        );
        assert_eq!(limited.len() as u64, CALLS / 3, "{what}");
        assert!(took < Duration::from_secs(3), "{what}: {took:?}");

        // The time limit stopped the work: no limited task reports it
        // finished, after its work time has passed.
        tokio::time::sleep(Duration::from_millis(LIMITED_WORK_MS + 500)).await;
        let started_ids = host.started.lock().unwrap().clone();
        let finished_ids = host.finished.lock().unwrap().clone();
        let limited_started = limited.iter().filter(|id| started_ids.contains(id)).count();
        assert!(limited_started > 0, "{what}: no limited call started");
        for id in &limited {
            assert!(
                !finished_ids.contains(id),
                "{what}: task {id} finished after its time limit"
            );
        }
        for id in (0..CALLS).filter(|id| id % 3 != 0) {
            assert!(
                finished_ids.contains(&id),
                "{what}: task {id} did not finish"
            );
        }

        // A plugin error arrives as `CallError::Plugin`.
        match handle
            .call_method_async::<_, String>(METHOD_EXECUTE, &(99u64, 0u64, true))
            .await
        {
            Err(CallError::Plugin(e)) => {
                assert_eq!(e.code, "TASK", "{what}");
                assert_eq!(e.message, "task 99 failed", "{what}");
            }
            other => panic!("{what}: expected a plugin error, got {other:?}"),
        }

        // A trigger's cursor goes in and out through `poll`, also across a
        // poll stopped by the time limit.
        let mut cursor = 0u64;
        for _ in 0..5 {
            cursor = handle
                .call_method_async::<_, u64>(METHOD_POLL, &(cursor,))
                .await
                .unwrap();
        }
        assert_eq!(cursor, 5, "{what}");
        let stopped = tokio::time::timeout(
            Duration::from_micros(1),
            handle.call_method_async::<_, u64>(METHOD_POLL, &(cursor,)),
        )
        .await;
        if let Ok(r) = stopped {
            cursor = r.unwrap();
        }
        let next = handle
            .call_method_async::<_, u64>(METHOD_POLL, &(cursor,))
            .await
            .unwrap();
        assert_eq!(next, cursor + 1, "{what}");
    });
}

#[test]
fn the_contract_holds_on_native() {
    let host = Arc::new(Recorder::default());
    run_contract("native", native(&host), host);
}

#[test]
fn the_contract_holds_on_wasm() {
    let host = Arc::new(Recorder::default());
    let tmp = tempfile::TempDir::new().unwrap();
    let handle = wasm(&host, tmp.path());
    run_contract("wasm", handle, host);
}
