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

//! Cancel of async WASM calls (FIDIUS-T-0214, FIDIUS-A-0012 section 4).
//!
//! - A dropped unary call drops its store, and with it the guest call and its
//!   sockets. Other calls in flight go on.
//! - A dropped call on a configured instance drops the instance's store. The
//!   next call builds the instance again from its saved config. A configured
//!   instance runs one call at a time.
//!
//! Guests:
//! - a WAT component (no toolchain) whose `spin` loops for ever, for the
//!   WASI 0.2 call path;
//! - with `wasi-p3`: `macro-async-fetcher` (FIDIUS-T-0211) for unary calls,
//!   and `macro-async-configured`, a configured plugin that tells the host
//!   when a call has started and asks the host whether a build may finish.
//!
//! Each cancel test cancels a call only after the guest has started it.

#![cfg(feature = "wasm")]
#![allow(unexpected_cfgs, async_fn_in_trait)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use fidius_core::descriptor::BufferStrategyKind;
use fidius_core::{from_value, to_value, Value};
use fidius_host::executor::{WasmComponentExecutor, WasmMethod};
use fidius_host::{PluginInfo, PluginRuntimeKind};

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

fn rt(workers: usize) -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .unwrap()
}

/// Wait until `cond` holds, or panic after `limit`.
async fn eventually(limit: Duration, what: &str, mut cond: impl FnMut() -> bool) {
    let started = Instant::now();
    while !cond() {
        assert!(started.elapsed() < limit, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

const SPIN_WAT: &str = r#"
(component
  (core module $m
    (func (export "spin") (result i64)
      (loop $l (br $l))
      unreachable)
    (func (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add))
  (core instance $i (instantiate $m))
  (func $spin (result u64) (canon lift (core func $i "spin")))
  (func $add (param "a" u32) (param "b" u32) (result u32)
    (canon lift (core func $i "add")))
  (instance $iface
    (export "spin" (func $spin))
    (export "add" (func $add)))
  (export "fidius:spin/spin@0.1.0" (instance $iface)))
"#;

/// A dropped unary call on the WASI 0.2 path (a sync export called through
/// `call_async`) drops its store: no store of the executor is left alive.
#[test]
fn a_dropped_unary_call_drops_its_store() {
    let method = |name: &str| WasmMethod {
        name: name.to_string(),
        wire_raw: false,
        streaming: false,
    };
    let exec = Arc::new(
        WasmComponentExecutor::from_component_bytes(
            SPIN_WAT.as_bytes(),
            "fidius:spin/spin@0.1.0".to_string(),
            vec![method("spin"), method("add")],
            vec![],
            info("spin", 0),
        )
        .unwrap(),
    );
    rt(2).block_on(async {
        let e = exec.clone();
        let call = tokio::spawn(async move { e.call_async(0, Value::Unit).await });
        eventually(
            Duration::from_secs(5),
            "the spin call holds a store",
            || exec.live_stores() == 1,
        )
        .await;
        call.abort();
        assert!(call.await.unwrap_err().is_cancelled());
        assert_eq!(exec.live_stores(), 0, "the dropped call's store is alive");
        let out = exec
            .call_async(1, to_value(&(2u32, 3u32)).unwrap())
            .await
            .unwrap();
        assert_eq!(from_value::<u32>(out).unwrap(), 5);
        assert_eq!(exec.live_stores(), 0);
    });
}

/// A dropped server stream releases its store (the pump thread drops it at
/// its next item), as before FIDIUS-T-0214.
#[cfg(feature = "streaming")]
#[test]
fn a_dropped_stream_releases_its_store() {
    use fidius_host::stream::StreamExecutor;
    use futures::StreamExt;

    #[allow(dead_code)]
    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait Ticker: Send + Sync {
        fn tick(&self, count: u32) -> fidius_core::Stream<u64>;
    }

    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/wasm-fixtures/macro-ticker");
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let bytes = BYTES.get_or_init(|| {
        let status = std::process::Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--release"])
            .current_dir(&fixture)
            .status()
            .expect("run `cargo build --target wasm32-wasip2`");
        assert!(status.success(), "macro-ticker build failed");
        std::fs::read(fixture.join("target/wasm32-wasip2/release/macro_ticker.wasm")).unwrap()
    });
    let desc = &__fidius_Ticker::Ticker_WASM_DESCRIPTOR;
    let exec = WasmComponentExecutor::from_component_bytes(
        bytes,
        desc.interface_export.to_string(),
        vec![WasmMethod {
            name: "tick".into(),
            wire_raw: false,
            streaming: true,
        }],
        vec![],
        info("ticker", desc.interface_hash),
    )
    .unwrap();
    rt(2).block_on(async {
        let mut stream = exec
            .call_streaming(0, to_value(&(u32::MAX,)).unwrap())
            .await
            .unwrap();
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(from_value::<u64>(first).unwrap(), 0);
        assert_eq!(exec.live_stores(), 1);
        drop(stream);
        eventually(
            Duration::from_secs(5),
            "the stream's store is dropped",
            || exec.live_stores() == 0,
        )
        .await;
    });
}

#[cfg(feature = "wasi-p3")]
mod p3 {
    use super::*;

    use std::collections::HashSet;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{mpsc, Mutex, OnceLock};

    use fidius_core::host_ffi::HostFunctionTable;
    use fidius_core::wasm_descriptor::WasmInterfaceDescriptor;
    use fidius_host::executor::{EgressDenied, EgressPolicy};
    use fidius_host::CallError;

    extern crate fidius_core as fidius_guest;

    mod fetcher {
        #![allow(dead_code)]
        use super::fidius_guest;
        include!("../../../tests/wasm-fixtures/macro-async-fetcher/src/interface.rs");
    }
    mod configured {
        #![allow(dead_code)]
        use super::fidius_guest;
        include!("../../../tests/wasm-fixtures/macro-async-configured/src/interface.rs");
    }
    use configured::{__fidius_Counter as counter, __fidius_host_ProbeHost, ProbeHost};
    use fetcher::__fidius_AsyncFetcher as fetch_iface;

    /// The config of `macro-async-configured`.
    #[derive(serde::Serialize)]
    struct Cfg {
        label: String,
        gated: bool,
    }

    /// Build a `wasm32-wasip3` fixture once per process.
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

    fn methods(desc: &WasmInterfaceDescriptor) -> Vec<WasmMethod> {
        desc.methods
            .iter()
            .map(|m| WasmMethod {
                name: m.name.to_string(),
                wire_raw: m.wire_raw,
                streaming: m.streaming,
            })
            .collect()
    }

    /// Denies requests to one port; allows the rest (loopback test servers).
    struct DenyPort(Option<u16>);
    impl EgressPolicy for DenyPort {
        fn authorize(&self, parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            if self.0.is_some() && parts.uri.port_u16() == self.0 {
                return Err(EgressDenied::new("port denied by the test policy"));
            }
            Ok(())
        }
    }

    fn fetcher() -> Arc<WasmComponentExecutor> {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        let desc = &fetch_iface::AsyncFetcher_WASM_DESCRIPTOR;
        Arc::new(
            WasmComponentExecutor::from_component_bytes_with_egress(
                fixture_bytes(&BYTES, "macro-async-fetcher", "macro_async_fetcher.wasm"),
                desc.interface_export.to_string(),
                methods(desc),
                vec!["http".to_string()],
                Some(Arc::new(DenyPort(None))),
                info("async-fetcher", desc.interface_hash),
            )
            .unwrap(),
        )
    }

    /// The host side of `ProbeHost`: records started calls by id, counts
    /// builds, and says whether a build may finish.
    struct Probe {
        allow: AtomicBool,
        builds: AtomicU64,
        started: Mutex<HashSet<u64>>,
    }

    impl Probe {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                allow: AtomicBool::new(true),
                builds: AtomicU64::new(0),
                started: Mutex::new(HashSet::new()),
            })
        }
        fn has_started(&self, id: u64) -> bool {
            self.started.lock().unwrap().contains(&id)
        }
    }

    impl ProbeHost for Probe {
        fn may_build(&self, _label: String) -> bool {
            self.builds.fetch_add(1, Ordering::SeqCst);
            self.allow.load(Ordering::SeqCst)
        }
        fn started(&self, id: u64) {
            self.started.lock().unwrap().insert(id);
        }
    }

    /// A configured `macro-async-configured` instance with `probe` bound.
    fn configured(
        label: &str,
        gated: bool,
        probe: &Arc<Probe>,
        deny_port: Option<u16>,
    ) -> Arc<WasmComponentExecutor> {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        let desc = &counter::Counter_WASM_DESCRIPTOR;
        let mut exec = WasmComponentExecutor::from_component_bytes_with_egress(
            fixture_bytes(
                &BYTES,
                "macro-async-configured",
                "macro_async_configured.wasm",
            ),
            desc.interface_export.to_string(),
            methods(desc),
            vec!["http".to_string()],
            Some(Arc::new(DenyPort(deny_port))),
            info("async-configured", desc.interface_hash),
        )
        .unwrap();
        let table: *const HostFunctionTable =
            __fidius_host_ProbeHost::__fidius_build_host_table(probe.clone() as Arc<dyn ProbeHost>);
        // SAFETY: the generated builder leaks the table (process lifetime).
        unsafe { exec.bind_host_table(table) }.unwrap();
        let cfg = fidius_core::wire::serialize(&Cfg {
            label: label.to_string(),
            gated,
        })
        .unwrap();
        exec.configure(&cfg).unwrap();
        Arc::new(exec)
    }

    async fn label(exec: &WasmComponentExecutor) -> Result<String, CallError> {
        exec.call_async(counter::METHOD_LABEL, Value::Unit)
            .await
            .map(|v| from_value(v).unwrap())
    }

    async fn bump(exec: &WasmComponentExecutor) -> u64 {
        from_value(
            exec.call_async(counter::METHOD_BUMP, Value::Unit)
                .await
                .unwrap(),
        )
        .unwrap()
    }

    /// Spawn `wait(id, ms)` on the configured instance.
    fn spawn_wait(
        exec: &Arc<WasmComponentExecutor>,
        id: u64,
        ms: u64,
    ) -> tokio::task::JoinHandle<Result<u64, CallError>> {
        let exec = exec.clone();
        tokio::spawn(async move {
            exec.call_async(counter::METHOD_WAIT, to_value(&(id, ms)).unwrap())
                .await
                .map(|v| from_value(v).unwrap())
        })
    }

    /// What a test server saw on one connection.
    enum Seen {
        /// The request arrived.
        Request,
        /// The client closed the connection (read gave 0 or an error).
        Closed(Instant),
    }

    /// A loopback HTTP server. Each connection reports `Seen::Request`, then
    /// answers with `body` after `delay`, or with `delay == None` never
    /// answers and reports when the client closes.
    fn server(delay: Option<Duration>, body: &'static str) -> (String, u16, mpsc::Receiver<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let _ = tx.send(Seen::Request);
                    match delay {
                        Some(d) => {
                            std::thread::sleep(d);
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        }
                        None => loop {
                            match stream.read(&mut buf) {
                                Ok(0) | Err(_) => {
                                    let _ = tx.send(Seen::Closed(Instant::now()));
                                    return;
                                }
                                Ok(_) => {}
                            }
                        },
                    }
                });
            }
        });
        (format!("http://127.0.0.1:{port}/"), port, rx)
    }

    fn expect_request(rx: &mpsc::Receiver<Seen>) {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Seen::Request) => {}
            Ok(Seen::Closed(_)) => panic!("closed before the request"),
            Err(e) => panic!("no request: {e}"),
        }
    }

    fn expect_closed(rx: &mpsc::Receiver<Seen>, after: Instant) -> Duration {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Seen::Closed(at)) => at.saturating_duration_since(after),
            Ok(Seen::Request) => panic!("another request, not a close"),
            Err(e) => panic!("the socket was not closed after the drop: {e}"),
        }
    }

    /// Criteria 1 and 2: dropping a unary call drops its store and closes its
    /// socket; another call in flight goes on and completes.
    #[test]
    fn a_dropped_unary_call_closes_its_socket_and_leaves_other_calls() {
        let exec = fetcher();
        let (hold_url, _, hold) = server(None, "");
        let (slow_url, _, slow) = server(Some(Duration::from_millis(400)), "the other call");
        rt(2).block_on(async {
            let fetch = |url: String| {
                let exec = exec.clone();
                tokio::spawn(async move {
                    exec.call_async(fetch_iface::METHOD_FETCH, to_value(&(url,)).unwrap())
                        .await
                })
            };
            let dropped = fetch(hold_url);
            let other = fetch(slow_url);
            tokio::task::block_in_place(|| {
                expect_request(&hold);
                expect_request(&slow);
            });
            assert_eq!(exec.live_stores(), 2);

            dropped.abort();
            let at = Instant::now();
            assert!(dropped.await.unwrap_err().is_cancelled());
            let took = tokio::task::block_in_place(|| expect_closed(&hold, at));
            println!("the server saw the close {took:?} after the drop");

            let out = other.await.unwrap().unwrap();
            assert_eq!(from_value::<String>(out).unwrap(), "the other call");
            assert_eq!(exec.live_stores(), 0);
        });
    }

    /// Criteria 3 and 4: dropping a call on a configured instance drops the
    /// instance's store; the next call builds it again from the saved config
    /// and succeeds. In-memory state is lost.
    #[test]
    fn a_dropped_configured_call_drops_the_store_and_the_next_call_rebuilds() {
        let probe = Probe::new();
        let exec = configured("alpha", false, &probe, None);
        rt(2).block_on(async {
            assert_eq!(bump(&exec).await, 1);
            assert_eq!(bump(&exec).await, 2);
            assert_eq!(exec.live_stores(), 1);

            let call = spawn_wait(&exec, 1, 60_000);
            eventually(Duration::from_secs(5), "wait(1) started", || {
                probe.has_started(1)
            })
            .await;
            call.abort();
            assert!(call.await.unwrap_err().is_cancelled());
            assert_eq!(exec.live_stores(), 0, "the instance's store is alive");
            assert_eq!(exec.configured_rebuilds(), 0);

            assert_eq!(label(&exec).await.unwrap(), "alpha");
            assert_eq!(exec.configured_rebuilds(), 1);
            assert_eq!(exec.live_stores(), 1);
            // The count restarted: in-memory state does not survive a cancel.
            assert_eq!(bump(&exec).await, 1);
            assert_eq!(bump(&exec).await, 2);
            assert_eq!(exec.configured_rebuilds(), 1);
        });
    }

    /// Criterion 5: a second call on a configured instance waits until the
    /// first ends, or until it is dropped.
    #[test]
    fn a_second_call_on_a_configured_instance_waits() {
        let probe = Probe::new();
        let exec = configured("beta", false, &probe, None);
        rt(2).block_on(async {
            // The first call ends.
            let first = spawn_wait(&exec, 10, 400);
            eventually(Duration::from_secs(5), "wait(10) started", || {
                probe.has_started(10)
            })
            .await;
            let second = spawn_wait(&exec, 11, 0);
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert!(!probe.has_started(11), "the second call overlapped");
            assert!(!second.is_finished());
            let n1 = first.await.unwrap().unwrap();
            let n2 = second.await.unwrap().unwrap();
            assert_eq!((n1, n2), (1, 2), "the second call ran after the first");

            // Four calls at once run one after another.
            let started = Instant::now();
            let calls: Vec<_> = (20..24).map(|id| spawn_wait(&exec, id, 100)).collect();
            for call in calls {
                call.await.unwrap().unwrap();
            }
            let took = started.elapsed();
            assert!(
                took >= Duration::from_millis(400),
                "calls overlapped: {took:?}"
            );

            // The first call is dropped: the waiting call runs, on a rebuilt
            // instance.
            let first = spawn_wait(&exec, 30, 60_000);
            eventually(Duration::from_secs(5), "wait(30) started", || {
                probe.has_started(30)
            })
            .await;
            let waiting = {
                let exec = exec.clone();
                tokio::spawn(async move { label(&exec).await })
            };
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert!(!waiting.is_finished(), "the label call did not wait");
            first.abort();
            let got = tokio::time::timeout(Duration::from_secs(5), waiting)
                .await
                .expect("the waiting call ran after the drop")
                .unwrap()
                .unwrap();
            assert_eq!(got, "beta");
            assert_eq!(exec.configured_rebuilds(), 1);
        });
    }

    /// Criterion 6: a rebuild that fails gives the caller a typed error, and
    /// the next call tries again.
    #[test]
    fn a_failed_rebuild_is_an_error_and_the_next_call_tries_again() {
        let probe = Probe::new();
        let exec = configured("gamma", true, &probe, None);
        assert_eq!(probe.builds.load(Ordering::SeqCst), 1);
        rt(2).block_on(async {
            let call = spawn_wait(&exec, 1, 60_000);
            eventually(Duration::from_secs(5), "wait(1) started", || {
                probe.has_started(1)
            })
            .await;
            call.abort();
            let _ = call.await;

            probe.allow.store(false, Ordering::SeqCst);
            for attempt in 2..=3 {
                match label(&exec).await {
                    Err(CallError::Backend { runtime, message }) => {
                        assert_eq!(runtime, "wasm");
                        assert!(message.contains("could not be built again"), "{message}");
                    }
                    other => panic!("expected a rebuild error, got {other:?}"),
                }
                assert_eq!(probe.builds.load(Ordering::SeqCst), attempt);
                assert_eq!(exec.live_stores(), 0);
            }

            probe.allow.store(true, Ordering::SeqCst);
            assert_eq!(label(&exec).await.unwrap(), "gamma");
            assert_eq!(probe.builds.load(Ordering::SeqCst), 4);
            assert_eq!(exec.configured_rebuilds(), 1);
        });
    }

    /// Criterion 7: what the dropped call held is released: its socket
    /// closes, its store (with its host-function access and resource table)
    /// is gone, and the host functions work for the next call.
    #[test]
    fn a_dropped_configured_call_releases_what_it_held() {
        let probe = Probe::new();
        let exec = configured("delta", false, &probe, None);
        let (hold_url, _, hold) = server(None, "");
        rt(2).block_on(async {
            let call = {
                let exec = exec.clone();
                tokio::spawn(async move {
                    exec.call_async(counter::METHOD_FETCH, to_value(&(hold_url,)).unwrap())
                        .await
                })
            };
            tokio::task::block_in_place(|| expect_request(&hold));
            call.abort();
            let at = Instant::now();
            assert!(call.await.unwrap_err().is_cancelled());
            tokio::task::block_in_place(|| expect_closed(&hold, at));
            assert_eq!(exec.live_stores(), 0);

            let n = spawn_wait(&exec, 40, 0).await.unwrap().unwrap();
            assert_eq!(n, 1);
            assert!(probe.has_started(40), "the host function was not called");
        });
    }

    /// Risk of the task: the egress policy and per-store state (hostname
    /// pins) start again on a rebuilt instance, and still apply.
    #[test]
    fn the_egress_policy_applies_on_a_rebuilt_instance() {
        let probe = Probe::new();
        let (denied_url, denied_port, _denied) = server(Some(Duration::ZERO), "should not see");
        let exec = configured("eps", false, &probe, Some(denied_port));
        let (ok_url, _, _ok) = server(Some(Duration::ZERO), "allowed");
        rt(2).block_on(async {
            let fetch = |url: &str| {
                let exec = exec.clone();
                let url = url.to_string();
                async move {
                    let v = exec
                        .call_async(counter::METHOD_FETCH, to_value(&(url,)).unwrap())
                        .await
                        .unwrap();
                    from_value::<String>(v).unwrap()
                }
            };
            for round in 0..2 {
                let denied = fetch(&denied_url).await;
                assert!(denied.starts_with("ERROR"), "round {round}: {denied}");
                assert_eq!(fetch(&ok_url).await, "allowed", "round {round}");
                if round == 0 {
                    let call = spawn_wait(&exec, 50, 60_000);
                    eventually(Duration::from_secs(5), "wait(50) started", || {
                        probe.has_started(50)
                    })
                    .await;
                    call.abort();
                    let _ = call.await;
                }
            }
            assert_eq!(exec.configured_rebuilds(), 1);
        });
    }
}
