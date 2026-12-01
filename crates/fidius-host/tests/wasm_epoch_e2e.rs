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

//! Epoch interruption on every WASM guest call (FIDIUS-T-0210, FIDIUS-A-0012
//! section 4).
//!
//! The guest is a small component written in WAT, so the test needs no guest
//! toolchain: `spin` loops for ever without awaiting, `add` returns.

#![cfg(feature = "wasm")]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fidius_core::descriptor::BufferStrategyKind;
use fidius_core::{from_value, to_value, Value};
use fidius_host::executor::{ValueExecutor, WasmComponentExecutor, WasmMethod};
use fidius_host::{PluginInfo, PluginRuntimeKind};

const IFACE: &str = "fidius:spin/spin@0.1.0";

const SPIN_WAT: &str = r#"
(component
  (core module $m
    (func (export "spin") (result i64)
      (loop $l (br $l))
      unreachable)
    (func (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add)
    (func (export "hash") (result i64)
      i64.const 42))
  (core instance $i (instantiate $m))
  (func $spin (result u64) (canon lift (core func $i "spin")))
  (func $add (param "a" u32) (param "b" u32) (result u32)
    (canon lift (core func $i "add")))
  (func $hash (result u64) (canon lift (core func $i "hash")))
  (instance $iface
    (export "spin" (func $spin))
    (export "add" (func $add))
    (export "fidius-interface-hash" (func $hash)))
  (export "fidius:spin/spin@0.1.0" (instance $iface)))
"#;

const SPIN: usize = 0;
const ADD: usize = 1;

fn executor() -> WasmComponentExecutor {
    let info = PluginInfo {
        name: "spin".to_string(),
        interface_name: "spin".to_string(),
        interface_hash: 42,
        interface_version: 1,
        capabilities: 0,
        buffer_strategy: BufferStrategyKind::PluginAllocated,
        runtime: PluginRuntimeKind::Wasm,
    };
    let method = |name: &str| WasmMethod {
        name: name.to_string(),
        wire_raw: false,
        streaming: false,
    };
    WasmComponentExecutor::from_component_bytes(
        SPIN_WAT.as_bytes(),
        IFACE.to_string(),
        vec![method("spin"), method("add")],
        vec![],
        info,
    )
    .expect("build executor")
}

fn add_sync(exec: &WasmComponentExecutor, a: u32, b: u32) -> u32 {
    from_value(exec.call(ADD, to_value(&(a, b)).unwrap()).unwrap()).unwrap()
}

#[test]
fn sync_call_returns_as_before() {
    let exec = executor();
    assert_eq!(add_sync(&exec, 2, 3), 5);
    assert_eq!(exec.interface_hash().unwrap(), 42);
}

#[test]
fn sync_call_works_inside_a_multi_thread_runtime() {
    let exec = executor();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let got = rt.block_on(async { add_sync(&exec, 4, 5) });
    assert_eq!(got, 9);
}

#[test]
fn sync_call_works_inside_a_current_thread_runtime() {
    let exec = executor();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let got = rt.block_on(async { add_sync(&exec, 6, 7) });
    assert_eq!(got, 13);
}

/// A guest that loops without awaiting yields at each epoch tick: on a
/// current-thread runtime, another task runs and the host's timeout fires.
/// Dropping the call (the timeout drops it) frees the thread, which then runs
/// another call on the same executor.
#[test]
fn looping_guest_yields_and_its_dropped_call_frees_the_thread() {
    let exec = executor();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let ticks = Arc::new(AtomicU64::new(0));
        let counter = {
            let ticks = ticks.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    ticks.fetch_add(1, Ordering::Relaxed);
                }
            })
        };

        let started = Instant::now();
        let r = tokio::time::timeout(
            Duration::from_millis(300),
            exec.call_async(SPIN, Value::Unit),
        )
        .await;
        let waited = started.elapsed();
        assert!(r.is_err(), "the spinning call must not return: {r:?}");
        assert!(
            waited < Duration::from_secs(2),
            "the timeout fired late: {waited:?}"
        );
        // The other task ran while the guest looped: the guest yielded.
        let seen = ticks.load(Ordering::Relaxed);
        assert!(seen >= 5, "the guest did not yield: {seen} ticks");

        // The thread is free: the same thread runs another call.
        let out = exec
            .call_async(ADD, to_value(&(20u32, 22u32)).unwrap())
            .await
            .unwrap();
        assert_eq!(from_value::<u32>(out).unwrap(), 42);
        counter.abort();
    });
}

/// What the sync `call` does with a guest that loops for ever (FIDIUS-T-0210
/// asks to report it, not to change it): it does not return, and the calling
/// thread stays in the call. Ignored because the thread spins until the test
/// process ends. Run: `cargo test -p fidius-host --features wasm --test
/// wasm_epoch_e2e -- --ignored sync_call_of_a_looping_guest`.
#[test]
#[ignore]
fn sync_call_of_a_looping_guest_does_not_return() {
    let exec = Arc::new(executor());
    let (tx, rx) = std::sync::mpsc::channel();
    let e = exec.clone();
    std::thread::spawn(move || {
        let r = e.call(SPIN, Value::Unit);
        let _ = tx.send(r.is_ok());
    });
    let got = rx.recv_timeout(Duration::from_secs(2));
    assert!(got.is_err(), "the sync call returned: {got:?}");
    // The executor still serves other calls (per-call stores).
    assert_eq!(add_sync(&exec, 1, 1), 2);
}

/// Call-heavy timing for the tick overhead. Ignored: prints numbers only.
#[test]
#[ignore]
fn timing_sync_calls() {
    let exec = executor();
    for _ in 0..200 {
        add_sync(&exec, 1, 2);
    }
    let n = 5_000;
    let started = Instant::now();
    for i in 0..n {
        add_sync(&exec, i, 1);
    }
    let per = started.elapsed() / n;
    println!("sync add: {per:?} per call over {n} calls");
}
