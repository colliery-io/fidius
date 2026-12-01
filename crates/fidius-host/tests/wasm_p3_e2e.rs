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

//! fidius-host loads a WASI 0.3 component and calls its async exports
//! (FIDIUS-T-0212, FIDIUS-A-0012 sections 1, 3 and 5), beside the WASI 0.2
//! path, behind the `wasi-p3` feature.
//!
//! Fixtures, built for `wasm32-wasip3`:
//! - `macro-async-fetcher` (FIDIUS-T-0211): async `fetch` / `status` await a
//!   wasi:http 0.3 request; sync `name`.
//! - `macro-async-hostcall`: async methods that call back into the host
//!   through the `fidius:host-call` import.
//!
//! Without `wasi-p3`, the only test here checks that a WASI 0.3 component is
//! refused with a clear error.

#![cfg(feature = "wasm")]
#![allow(unexpected_cfgs, async_fn_in_trait)]

extern crate fidius_core as fidius_guest;

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use fidius_core::descriptor::BufferStrategyKind;
use fidius_host::executor::{WasmComponentExecutor, WasmMethod};
use fidius_host::{PluginInfo, PluginRuntimeKind};

// The fixture's trait, from the same file the fixture builds.
include!("../../../tests/wasm-fixtures/macro-async-fetcher/src/interface.rs");

/// Build a fixture for `wasm32-wasip3` once.
fn fixture_bytes(cell: &'static OnceLock<Vec<u8>>, dir: &str, artifact: &str) -> &'static [u8] {
    cell.get_or_init(|| {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/wasm-fixtures")
            .join(dir);
        let status = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip3", "--release"])
            .current_dir(&fixture)
            .status()
            .expect("run `cargo build --target wasm32-wasip3`");
        assert!(status.success(), "{dir} wasm32-wasip3 build failed");
        let art = fixture.join("target/wasm32-wasip3/release").join(artifact);
        std::fs::read(&art).unwrap_or_else(|e| panic!("read {}: {e}", art.display()))
    })
}

fn fetcher_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    fixture_bytes(&BYTES, "macro-async-fetcher", "macro_async_fetcher.wasm")
}

fn info(name: &str, hash: u64) -> PluginInfo {
    PluginInfo {
        name: name.to_string(),
        interface_name: name.to_string(),
        interface_hash: hash,
        interface_version: 1,
        capabilities: 0,
        buffer_strategy: BufferStrategyKind::PluginAllocated,
        runtime: PluginRuntimeKind::Wasm,
    }
}

/// The executor's method list from a macro-emitted descriptor.
fn methods(desc: &fidius_core::wasm_descriptor::WasmInterfaceDescriptor) -> Vec<WasmMethod> {
    desc.methods
        .iter()
        .map(|m| WasmMethod {
            name: m.name.to_string(),
            wire_raw: m.wire_raw,
            streaming: m.streaming,
        })
        .collect()
}

/// Without the `wasi-p3` feature, a WASI 0.3 component is refused at load
/// with an error that names the feature.
#[cfg(not(feature = "wasi-p3"))]
#[test]
fn a_wasi_p3_component_is_refused_without_the_feature() {
    let desc = &__fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR;
    let err = WasmComponentExecutor::from_component_bytes(
        fetcher_bytes(),
        desc.interface_export.to_string(),
        methods(desc),
        vec![],
        info("async-fetcher", desc.interface_hash),
    )
    .err()
    .expect("a WASI 0.3 component must be refused");
    let msg = err.to_string();
    assert!(msg.contains("WASI 0.3") && msg.contains("wasi-p3"), "{msg}");
}

#[cfg(feature = "wasi-p3")]
mod p3 {
    use super::*;

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use fidius_core::host_ffi::HostFunctionTable;
    use fidius_core::wasm_descriptor::WasmInterfaceDescriptor;
    use fidius_core::{from_value, to_value, PluginError, Value};
    use fidius_host::executor::{EgressDenied, EgressPolicy};
    use fidius_host::{LoadError, PluginHost};

    fn hostcall_bytes() -> &'static [u8] {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        fixture_bytes(&BYTES, "macro-async-hostcall", "macro_async_hostcall.wasm")
    }

    /// A WASI 0.2 fixture, for the "both on one host" test.
    fn greeter_p2_bytes() -> &'static [u8] {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        BYTES.get_or_init(|| {
            let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/wasm-fixtures/macro-greeter");
            let status = Command::new("cargo")
                .args(["build", "--target", "wasm32-wasip2", "--release"])
                .current_dir(&fixture)
                .status()
                .expect("run `cargo build --target wasm32-wasip2`");
            assert!(status.success(), "macro-greeter build failed");
            std::fs::read(fixture.join("target/wasm32-wasip2/release/macro_greeter.wasm")).unwrap()
        })
    }

    // The macro-greeter interface (WASI 0.2), as `macro_wasm.rs` declares it.
    #[allow(dead_code)]
    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait Greeter: Send + Sync {
        fn greet(&self, name: String) -> String;

        #[wire(raw)]
        fn echo(&self, data: Vec<u8>) -> Vec<u8>;
    }

    // The macro-async-hostcall interfaces, with the fixture's signatures.
    #[fidius_macro::host_interface(version = 1, crate = "fidius_core")]
    pub trait AsyncSlotHost: Send + Sync {
        fn release_slot(&self, task_id: String) -> Result<(), PluginError>;
        fn get_value(&self, key: String) -> String;
    }

    #[allow(dead_code)]
    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait AsyncDeferrable: Send + Sync {
        async fn run(&self, task_id: String) -> String;
        async fn try_release(&self, task_id: String) -> String;
        fn host_bound(&self) -> bool;
    }

    /// Allows every outbound request (the test servers are on loopback).
    struct AllowAll;
    impl EgressPolicy for AllowAll {
        fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            Ok(())
        }
    }

    /// The fetcher with the `http` capability and an allow-all policy.
    fn fetcher() -> WasmComponentExecutor {
        let desc = &__fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR;
        WasmComponentExecutor::from_component_bytes_with_egress(
            fetcher_bytes(),
            desc.interface_export.to_string(),
            methods(desc),
            vec!["http".to_string()],
            Some(Arc::new(AllowAll)),
            info("async-fetcher", desc.interface_hash),
        )
        .expect("build the WASI 0.3 executor")
    }

    /// A loopback HTTP server: each connection on its own thread, answered
    /// with `body` after `delay`. Also returns the most connections it held
    /// open at once.
    fn slow_http(delay: Duration, body: &'static str) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let open = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let max_out = max.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let (open, max) = (open.clone(), max.clone());
                std::thread::spawn(move || {
                    let now = open.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(now, Ordering::SeqCst);
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    std::thread::sleep(delay);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (url, max_out)
    }

    /// Stage a `runtime = "wasm"` package named `name` holding `component`.
    fn stage_pkg(root: &std::path::Path, name: &str, component: &[u8], caps: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ninterface = \"{name}\"\n\
                 interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\ncategory = \"test\"\n\n\
                 [wasm]\ncomponent = \"guest.wasm\"\ncapabilities = [{caps}]\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("guest.wasm"), component).unwrap();
    }

    /// Criteria: the loader loads a WASI 0.3 component, checks its interface
    /// hash, and the sync API calls a sync and an async export.
    #[test]
    fn the_loader_loads_a_wasi_p3_component_and_checks_its_hash() {
        let tmp = tempfile::TempDir::new().unwrap();
        stage_pkg(tmp.path(), "async-fetcher", fetcher_bytes(), "\"http\"");
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .egress(AllowAll)
            .build()
            .unwrap();
        let handle = host
            .load_wasm(
                "async-fetcher",
                &__fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR,
            )
            .expect("load the WASI 0.3 component");
        let name: String = handle
            .call_method(__fidius_AsyncFetcher::METHOD_NAME, &())
            .unwrap();
        assert_eq!(name, "async-fetcher");

        // The sync API on an async export blocks on the concurrent call.
        let (url, _) = slow_http(Duration::from_millis(0), "sync over async");
        let body: String = handle
            .call_method(__fidius_AsyncFetcher::METHOD_FETCH, &(url,))
            .unwrap();
        assert_eq!(body, "sync over async");

        // A descriptor with another hash is refused at load.
        static WRONG: WasmInterfaceDescriptor = WasmInterfaceDescriptor {
            interface_hash: 0x0bad_0bad_0bad_0bad,
            ..__fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR
        };
        match host.load_wasm("async-fetcher", &WRONG) {
            Err(LoadError::InterfaceHashMismatch { got, expected }) => {
                assert_eq!(
                    got,
                    __fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR.interface_hash
                );
                assert_eq!(expected, WRONG.interface_hash);
            }
            Err(other) => panic!("expected InterfaceHashMismatch, got {other:?}"),
            Ok(_) => panic!("a wrong interface hash must be refused"),
        }
    }

    /// Criteria: an async call holds no host thread while the guest awaits,
    /// and the guest's wasi:http 0.3 request completes during the call. On a
    /// current-thread runtime, another task runs while the request waits on
    /// the server.
    #[test]
    fn an_async_call_holds_no_thread_while_the_guest_awaits_http() {
        let exec = fetcher();
        let (url, _) = slow_http(Duration::from_millis(300), "hello from p3");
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
            let out = exec
                .call_async(
                    __fidius_AsyncFetcher::METHOD_FETCH,
                    to_value(&(url,)).unwrap(),
                )
                .await
                .unwrap();
            let took = started.elapsed();
            assert_eq!(from_value::<String>(out).unwrap(), "hello from p3");
            assert!(took >= Duration::from_millis(300), "{took:?}");
            let seen = ticks.load(Ordering::Relaxed);
            assert!(
                seen >= 20,
                "the thread was held while the guest awaited: {seen} ticks"
            );
            counter.abort();
        });
    }

    /// Criterion: fifty unary calls in flight, each on its own store, complete
    /// on a runtime with two workers. Each request waits 500 ms on the server:
    /// two held threads would need about 12.5 s.
    #[test]
    fn fifty_calls_in_flight_complete_on_two_workers() {
        let exec = Arc::new(fetcher());
        let (url, max_open) = slow_http(Duration::from_millis(500), "in flight");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let took = rt.block_on(async {
            let started = Instant::now();
            let calls: Vec<_> = (0..50)
                .map(|_| {
                    let exec = exec.clone();
                    let url = url.clone();
                    tokio::spawn(async move {
                        exec.call_async(
                            __fidius_AsyncFetcher::METHOD_FETCH,
                            to_value(&(url,)).unwrap(),
                        )
                        .await
                    })
                })
                .collect();
            for call in calls {
                let out = call.await.unwrap().unwrap();
                assert_eq!(from_value::<String>(out).unwrap(), "in flight");
            }
            started.elapsed()
        });
        let open = max_open.load(Ordering::SeqCst);
        println!("50 calls in {took:?}; the server held {open} connections at once");
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert!(open >= 25, "the calls did not overlap: {open} at once");
    }

    /// Criterion: each existing WASI 0.2 fixture loads and runs on the same
    /// host. Here one 0.2 and one 0.3 component, one host, one process; the
    /// full 0.2 suite runs with `--features wasm,wasi-p3` too.
    #[test]
    fn a_wasi_p2_component_runs_beside_a_wasi_p3_one() {
        let tmp = tempfile::TempDir::new().unwrap();
        stage_pkg(tmp.path(), "greeter-p2", greeter_p2_bytes(), "");
        // The fetcher imports wasi:http 0.3, so it needs both keys to load.
        stage_pkg(tmp.path(), "async-fetcher", fetcher_bytes(), "\"http\"");
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .egress(AllowAll)
            .build()
            .unwrap();
        let p2 = host
            .load_wasm("greeter-p2", &__fidius_Greeter::Greeter_WASM_DESCRIPTOR)
            .expect("load the WASI 0.2 component");
        let p3 = host
            .load_wasm(
                "async-fetcher",
                &__fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR,
            )
            .expect("load the WASI 0.3 component");
        let hi: String = p2.call_method(0, &("Ada".to_string(),)).unwrap();
        assert_eq!(hi, "Hello, Ada!");
        assert_eq!(p2.call_method_raw(1, b"abc").unwrap(), b"cba");
        let name: String = p3
            .call_method(__fidius_AsyncFetcher::METHOD_NAME, &())
            .unwrap();
        assert_eq!(name, "async-fetcher");
    }

    /// Records each host-function call.
    #[derive(Default)]
    struct RecordingHost {
        calls: Mutex<Vec<String>>,
    }

    impl AsyncSlotHost for RecordingHost {
        fn release_slot(&self, task_id: String) -> Result<(), PluginError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("release:{task_id}"));
            Ok(())
        }
        fn get_value(&self, key: String) -> String {
            self.calls.lock().unwrap().push(format!("get:{key}"));
            format!("value-of-{key}")
        }
    }

    fn table(host: Arc<RecordingHost>) -> *const HostFunctionTable {
        __fidius_host_AsyncSlotHost::__fidius_build_host_table(host as Arc<dyn AsyncSlotHost>)
    }

    fn hostcall_executor() -> WasmComponentExecutor {
        let desc = &__fidius_AsyncDeferrable::AsyncDeferrable_WASM_DESCRIPTOR;
        let exec = WasmComponentExecutor::from_component_bytes(
            hostcall_bytes(),
            desc.interface_export.to_string(),
            methods(desc),
            vec![],
            info("async-hostcall", desc.interface_hash),
        )
        .expect("build the WASI 0.3 hostcall executor");
        assert_eq!(exec.interface_hash().unwrap(), desc.interface_hash);
        exec
    }

    /// Criterion: the host-function gate works for a 0.3 component. An async
    /// export calls a bound host function; a table with another interface
    /// hash is refused by the gate and never dispatched; with no table, the
    /// guest sees NotBound.
    #[test]
    fn the_host_function_gate_works_for_a_wasi_p3_component() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        // Bound: the async export calls the host and gets its answers.
        let exec = hostcall_executor();
        let host = Arc::new(RecordingHost::default());
        // SAFETY: `table` builds a fresh, leaked (process-lifetime) table.
        unsafe { exec.bind_host_table(table(host.clone())) }.expect("bind");
        let out = rt
            .block_on(exec.call_async(
                __fidius_AsyncDeferrable::METHOD_RUN,
                to_value(&("t1".to_string(),)).unwrap(),
            ))
            .unwrap();
        assert_eq!(
            from_value::<String>(out).unwrap(),
            "deferred:t1:cond=value-of-cond:t1"
        );
        assert_eq!(
            host.calls.lock().unwrap().clone(),
            vec!["release:t1", "get:cond:t1"]
        );

        // Hash drift: the gate refuses before any dispatch.
        let exec = hostcall_executor();
        let host = Arc::new(RecordingHost::default());
        let good = table(host.clone());
        let mut doctored = unsafe { std::ptr::read(good) };
        doctored.interface_hash ^= 0xdead_beef;
        // SAFETY: the doctored copy is leaked too (process lifetime).
        unsafe { exec.bind_host_table(Box::into_raw(Box::new(doctored))) }.expect("bind");
        let out = rt
            .block_on(exec.call_async(
                __fidius_AsyncDeferrable::METHOD_TRY_RELEASE,
                to_value(&("t2".to_string(),)).unwrap(),
            ))
            .unwrap();
        let out: String = from_value(out).unwrap();
        assert!(out.contains("HashMismatch"), "{out}");
        assert!(host.calls.lock().unwrap().is_empty());

        // Not bound.
        let exec = hostcall_executor();
        let out = rt
            .block_on(exec.call_async(
                __fidius_AsyncDeferrable::METHOD_TRY_RELEASE,
                to_value(&("t3".to_string(),)).unwrap(),
            ))
            .unwrap();
        let out: String = from_value(out).unwrap();
        assert!(out.contains("NotBound"), "{out}");
        let bound = rt
            .block_on(exec.call_async(__fidius_AsyncDeferrable::METHOD_HOST_BOUND, Value::Unit))
            .unwrap();
        assert!(!from_value::<bool>(bound).unwrap());
    }

    /// Streaming methods on a WASI 0.3 component are refused with a clear
    /// error (not in FIDIUS-T-0212).
    #[cfg(feature = "streaming")]
    #[test]
    fn streaming_on_a_wasi_p3_component_is_refused() {
        use fidius_host::stream::StreamExecutor;

        let desc = &__fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR;
        let mut ms = methods(desc);
        let name = __fidius_AsyncFetcher::METHOD_NAME;
        ms[name].streaming = true;
        let exec = WasmComponentExecutor::from_component_bytes_with_egress(
            fetcher_bytes(),
            desc.interface_export.to_string(),
            ms,
            vec!["http".to_string()],
            Some(Arc::new(AllowAll)),
            info("async-fetcher", desc.interface_hash),
        )
        .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(exec.call_streaming(name, Value::Unit))
            .err()
            .expect("server streaming must be refused");
        assert!(err.to_string().contains("WASI 0.3"), "{err}");

        let err = exec
            .call_client_streaming(name, Box::new(std::iter::empty()), Value::Unit)
            .expect_err("client streaming must be refused");
        assert!(err.to_string().contains("WASI 0.3"), "{err}");
    }
}
