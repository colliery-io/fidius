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

//! The capability grants and the `EgressPolicy` apply to WASI 0.3 guests as
//! they apply to WASI 0.2 guests (FIDIUS-T-0213, FIDIUS-A-0012; grants of
//! FIDIUS-A-0005, A-0008, A-0009, FIDIUS-I-0033/0034/0035).
//!
//! Each WASI 0.2 grant test (`wasm_grants_e2e`, `wasm_fs_e2e`,
//! `wasm_egress_e2e`, `tcp_egress_e2e`, `hostname_egress_e2e`,
//! `response_hook_e2e`, and the timeout cases of `macro_egress_e2e`) has a
//! module here with the same case names, run on a WASI 0.3 guest. Module
//! `no_grants` checks the full list of linked WASI 0.3 interfaces.
//!
//! Fixtures, built for `wasm32-wasip3` (they reach WASI 0.3 through the
//! `wasip3` bindings or `fidius_guest::http::p3`):
//! - `macro-async-grants`: probe of every linked interface but wasi:http,
//!   environment, files, TCP, name lookup;
//! - `macro-async-configured-grants`: the configured form (files, TCP);
//! - `macro-async-egress`: wasi:http 0.3 GET, POST, GET with a timeout.

#![cfg(all(feature = "wasm", feature = "wasi-p3"))]
#![allow(unexpected_cfgs, async_fn_in_trait)]

extern crate fidius_core as fidius_guest;

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

use fidius_core::descriptor::BufferStrategyKind;
use fidius_core::wasm_descriptor::WasmInterfaceDescriptor;
use fidius_host::error::CallError;
use fidius_host::executor::{
    EgressDenied, EgressPolicy, ResponseDirective, TcpTarget, WasmComponentExecutor, WasmMethod,
};
use fidius_host::{LoadError, PluginHandle, PluginHost, PluginInfo, PluginRuntimeKind};

include!("../../../tests/wasm-fixtures/macro-async-grants/src/interface.rs");
include!("../../../tests/wasm-fixtures/macro-async-configured-grants/src/interface.rs");
include!("../../../tests/wasm-fixtures/macro-async-egress/src/interface.rs");

use __fidius_AsyncConfigured as configured;
use __fidius_AsyncEgress as egress;
use __fidius_AsyncGrants as grants;

// ── fixtures ───────────────────────────────────────────────────────────────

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

fn grants_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    fixture_bytes(&BYTES, "macro-async-grants", "macro_async_grants.wasm")
}

fn configured_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    fixture_bytes(
        &BYTES,
        "macro-async-configured-grants",
        "macro_async_configured_grants.wasm",
    )
}

fn egress_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    fixture_bytes(&BYTES, "macro-async-egress", "macro_async_egress.wasm")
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

/// A WASI 0.3 executor of `bytes` with `caps` and `policy`.
fn executor(
    bytes: &[u8],
    desc: &WasmInterfaceDescriptor,
    caps: &[String],
    policy: Option<Arc<dyn EgressPolicy>>,
) -> Result<WasmComponentExecutor, CallError> {
    let methods = desc
        .methods
        .iter()
        .map(|m| WasmMethod {
            name: m.name.to_string(),
            wire_raw: m.wire_raw,
            streaming: m.streaming,
        })
        .collect();
    WasmComponentExecutor::from_component_bytes_with_egress(
        bytes,
        desc.interface_export.to_string(),
        methods,
        caps.to_vec(),
        policy,
        info(desc.interface_name, desc.interface_hash),
    )
}

fn grants_handle(caps: &[&str], policy: Option<Arc<dyn EgressPolicy>>) -> PluginHandle {
    let caps: Vec<String> = caps.iter().map(|c| c.to_string()).collect();
    PluginHandle::from_wasm(
        executor(
            grants_bytes(),
            &grants::AsyncGrants_WASM_DESCRIPTOR,
            &caps,
            policy,
        )
        .expect("load the WASI 0.3 grants fixture"),
    )
}

fn egress_handle(
    caps: &[&str],
    policy: Option<Arc<dyn EgressPolicy>>,
) -> Result<PluginHandle, CallError> {
    let caps: Vec<String> = caps.iter().map(|c| c.to_string()).collect();
    executor(
        egress_bytes(),
        &egress::AsyncEgress_WASM_DESCRIPTOR,
        &caps,
        policy,
    )
    .map(PluginHandle::from_wasm)
}

/// Stage a `runtime = "wasm"` package named `name` holding `component`, with
/// `caps` as its manifest capabilities.
fn stage_pkg(root: &Path, name: &str, component: &[u8], caps: &[String]) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let caps = caps
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");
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

/// The import names of a component.
fn imports(bytes: &[u8]) -> Vec<String> {
    let engine = wasmtime::Engine::default();
    let component = wasmtime::component::Component::new(&engine, bytes).unwrap();
    component
        .component_type()
        .imports(&engine)
        .map(|(name, _)| name.to_string())
        .collect()
}

// ── servers ────────────────────────────────────────────────────────────────

/// A loopback TCP server that echoes `n` bytes on one connection.
fn mock_tcp_echo_once_on(host: &str, n: usize) -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind((host, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = vec![0u8; n];
            if stream.read_exact(&mut buf).is_ok() {
                let _ = stream.write_all(&buf);
                let _ = stream.flush();
            }
        }
    });
    (port, h)
}

fn mock_tcp_echo_once(n: usize) -> (u16, std::thread::JoinHandle<()>) {
    mock_tcp_echo_once_on("127.0.0.1", n)
}

/// A loopback HTTP server: serves `responses` in order, one connection each,
/// and sends each request it saw (head and body) on the channel. Extra
/// connections are never accepted.
fn scripted_server(responses: &'static [&'static str]) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for resp in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = tx.send(read_request(&mut stream));
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}/v1/data"), rx)
}

/// Read one HTTP/1.1 request: the head, then a `content-length` body or a
/// chunked body.
fn read_request(stream: &mut std::net::TcpStream) -> String {
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return String::from_utf8_lossy(&buf).into_owned(),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
    let done = |buf: &[u8]| -> bool {
        let body = &buf[head_end..];
        if let Some(len) = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
        {
            body.len() >= len
        } else if head.contains("transfer-encoding: chunked") {
            body.windows(5).any(|w| w == b"0\r\n\r\n")
        } else {
            true
        }
    };
    while !done(&buf) {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn mock_http_once(body: &'static str) -> String {
    let leaked: &'static str = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_boxed_str(),
    );
    let responses: &'static [&'static str] = Box::leak(vec![leaked].into_boxed_slice());
    scripted_server(responses).0
}

/// An HTTP server that answers after `delay`.
fn mock_http_slow(delay: std::time::Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            std::thread::sleep(delay);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nhi");
        }
    });
    url
}

// ── policies ───────────────────────────────────────────────────────────────

struct AllowAll;
impl EgressPolicy for AllowAll {
    fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        Ok(())
    }
}

struct DenyAll;
impl EgressPolicy for DenyAll {
    fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        Err(EgressDenied::new("denied by test policy"))
    }
}

/// Allows TCP to loopback, denies HTTP (as `tcp_egress_e2e`).
struct AllowLoopbackTcp;
impl EgressPolicy for AllowLoopbackTcp {
    fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        Err(EgressDenied::new("http denied by tcp-only test policy"))
    }
    fn authorize_tcp(&self, addr: &SocketAddr) -> Result<(), EgressDenied> {
        if addr.ip().is_loopback() {
            Ok(())
        } else {
            Err(EgressDenied::new("only loopback allow-listed in test"))
        }
    }
}

/// Denies all TCP through the default `authorize_tcp`.
struct DenyAllTcp;
impl EgressPolicy for DenyAllTcp {
    fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        Err(EgressDenied::new("denied"))
    }
}

// ── criterion 1: no grants, full list of linked interfaces ─────────────────

mod no_grants {
    use super::*;

    /// The probe guest imports every linked WASI 0.3 interface but wasi:http,
    /// and the egress guest imports the wasi:http ones: together, the full
    /// list the host links (`wasi_p3_linked_interfaces`, which a unit test
    /// ties to wasmtime's own lists).
    #[test]
    fn the_probes_import_every_linked_wasi_p3_interface() {
        let linked = fidius_host::executor::wasm::wasi_p3_linked_interfaces();
        assert_eq!(linked.len(), 23, "{linked:?}");
        let probe = imports(grants_bytes());
        let http = imports(egress_bytes());
        for (name, gate) in &linked {
            let from = if *gate == "http" { &http } else { &probe };
            assert!(
                from.iter().any(|i| i == name),
                "no fixture imports {name} (gate {gate}); probe imports {probe:?}"
            );
        }
        // And nothing WASI 0.3 that the host does not list.
        for name in probe.iter().chain(http.iter()) {
            if name.starts_with("wasi:") && name.contains("@0.3.") {
                assert!(
                    linked.iter().any(|(l, _)| l == name),
                    "{name} is imported but not in the linked list"
                );
            }
        }
    }

    /// Criterion 1: with no grants, each linked WASI 0.3 interface gives the
    /// 0.2 baseline: no variable, argument, preopen, stdin byte, terminal;
    /// no lookup, connect, listen or datagram. The servers see nothing.
    #[test]
    fn a_wasi_p3_guest_with_no_grants_reaches_nothing() {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        tcp.set_nonblocking(true).unwrap();
        let udp = std::net::UdpSocket::bind(("127.0.0.1", port)).unwrap();
        udp.set_nonblocking(true).unwrap();
        // A variable on the host the guest must not see.
        std::env::set_var("FIDIUS_P3_SECRET", "hunter2");

        let handle = grants_handle(&[], None);
        let report: String = handle
            .call_method(grants::METHOD_PROBE, &(port,))
            .expect("probe");
        eprintln!("probe, no grants:\n{report}");
        let line = |k: &str| {
            report
                .lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .unwrap_or_else(|| panic!("no {k} in {report}"))
                .to_string()
        };
        assert_eq!(line("env"), "0");
        assert_eq!(line("args"), "0");
        assert_eq!(line("cwd"), "None");
        assert!(line("stdin").starts_with("0:"), "{report}");
        assert_eq!(line("terminal_stdin"), "false");
        assert_eq!(line("terminal_stdout"), "false");
        assert_eq!(line("terminal_stderr"), "false");
        assert_eq!(line("preopens"), "0");
        assert!(line("lookup").starts_with("ERR("), "{report}");
        assert!(line("tcp_connect").starts_with("ERR("), "{report}");
        assert!(line("tcp_listen").starts_with("ERR("), "{report}");
        assert!(line("udp_send").starts_with("ERR("), "{report}");
        // Baseline interfaces work as in 0.2.
        assert_eq!(line("clocks"), "ok");
        assert_eq!(line("random"), "8");

        assert!(tcp.accept().is_err(), "the TCP server saw a connection");
        let mut buf = [0u8; 16];
        assert!(
            udp.recv_from(&mut buf).is_err(),
            "the UDP server saw a datagram"
        );

        let secret: String = handle
            .call_method(grants::METHOD_ENV_VAR, &("FIDIUS_P3_SECRET".to_string(),))
            .unwrap();
        assert_eq!(secret, "UNSET");
        let file: String = handle
            .call_method(
                grants::METHOD_READ_FILE,
                &(env!("CARGO_MANIFEST_DIR").to_string() + "/Cargo.toml",),
            )
            .unwrap();
        assert_eq!(file, "");
    }

    /// With no grants, a guest that imports wasi:http 0.3 does not load: the
    /// interfaces are not linked.
    #[test]
    fn a_wasi_p3_http_guest_with_no_grants_does_not_load() {
        assert!(matches!(
            egress_handle(&[], None),
            Err(CallError::Backend { .. })
        ));
    }

    /// `wasi:cli/exit` ends the guest's call with an error, as in 0.2.
    #[test]
    fn exit_ends_the_call() {
        let handle = grants_handle(&[], None);
        let res: Result<String, _> = handle.call_method(grants::METHOD_EXIT_NOW, &());
        assert!(res.is_err(), "exit must end the call: {res:?}");
    }
}

// ── criterion 6: env:VAR_NAME ──────────────────────────────────────────────

mod env {
    use super::*;

    #[test]
    fn env_grant_exposes_exactly_that_variable() {
        std::env::set_var("FIDIUS_P3_GRANTED", "visible");
        std::env::set_var("FIDIUS_P3_OTHER", "hidden");
        let handle = grants_handle(&["env:FIDIUS_P3_GRANTED"], None);
        let got: String = handle
            .call_method(grants::METHOD_ENV_VAR, &("FIDIUS_P3_GRANTED".to_string(),))
            .unwrap();
        assert_eq!(got, "visible");
        let other: String = handle
            .call_method(grants::METHOD_ENV_VAR, &("FIDIUS_P3_OTHER".to_string(),))
            .unwrap();
        assert_eq!(other, "UNSET");
        let report: String = handle.call_method(grants::METHOD_PROBE, &(1u16,)).unwrap();
        assert!(report.lines().any(|l| l == "env=1"), "{report}");
    }

    #[test]
    fn unset_granted_variable_is_skipped() {
        std::env::remove_var("FIDIUS_P3_NEVER_SET");
        let handle = grants_handle(&["env:FIDIUS_P3_NEVER_SET"], None);
        let got: String = handle
            .call_method(
                grants::METHOD_ENV_VAR,
                &("FIDIUS_P3_NEVER_SET".to_string(),),
            )
            .unwrap();
        assert_eq!(got, "UNSET");
    }

    #[test]
    fn bare_env_is_rejected_at_load() {
        let res = executor(
            grants_bytes(),
            &grants::AsyncGrants_WASM_DESCRIPTOR,
            &["env".to_string()],
            None,
        );
        assert!(res.is_err(), "bare env must be rejected");
    }
}

// ── wasm_grants_e2e on a WASI 0.3 guest (configured, load-time grants) ─────

mod grants_override {
    use super::*;

    #[derive(serde::Serialize)]
    struct Cfg {
        suffix: String,
    }

    fn host_for(manifest_caps: &[String]) -> (tempfile::TempDir, PluginHost) {
        let tmp = tempfile::TempDir::new().unwrap();
        stage_pkg(
            tmp.path(),
            "async-configured",
            configured_bytes(),
            manifest_caps,
        );
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .build()
            .unwrap();
        (tmp, host)
    }

    #[test]
    fn load_time_grant_overrides_empty_manifest_and_config_is_bound() {
        let (_pkg, host) = host_for(&[]);
        let data = tempfile::TempDir::new().unwrap();
        let seed = data.path().join("seed.txt");
        std::fs::write(&seed, "body").unwrap();
        let handle = host
            .load_wasm_configured_with_grants(
                "async-configured",
                &configured::AsyncConfigured_WASM_DESCRIPTOR,
                &Cfg { suffix: "!".into() },
                vec![format!("fs:ro:{}", data.path().display())],
                None,
            )
            .expect("load with fs grant");
        let got: String = handle
            .call_method(configured::METHOD_READ_FILE, &(seed.display().to_string(),))
            .unwrap();
        assert_eq!(got, "body!");
    }

    #[test]
    fn empty_grant_denies_io_even_when_manifest_would_allow() {
        let data = tempfile::TempDir::new().unwrap();
        let seed = data.path().join("seed.txt");
        std::fs::write(&seed, "body").unwrap();
        let (_pkg, host) = host_for(&[format!("fs:ro:{}", data.path().display())]);
        let handle = host
            .load_wasm_configured_with_grants(
                "async-configured",
                &configured::AsyncConfigured_WASM_DESCRIPTOR,
                &Cfg { suffix: "!".into() },
                vec![],
                None,
            )
            .expect("load with no grant");
        let got: String = handle
            .call_method(configured::METHOD_READ_FILE, &(seed.display().to_string(),))
            .unwrap();
        assert_eq!(got, "!");
    }

    #[test]
    fn coarse_grant_is_rejected_at_load() {
        let (_pkg, host) = host_for(&[]);
        let res = host.load_wasm_configured_with_grants(
            "async-configured",
            &configured::AsyncConfigured_WASM_DESCRIPTOR,
            &Cfg { suffix: "!".into() },
            vec!["env".into()],
            None,
        );
        let err = match res {
            Ok(_) => panic!("bare env must be rejected at load"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("env"), "{err}");
    }
}

// ── wasm_fs_e2e on a WASI 0.3 guest (criterion 5) ──────────────────────────

mod fs {
    use super::*;

    fn handle_for(caps: &[String]) -> PluginHandle {
        let tmp = tempfile::TempDir::new().unwrap();
        stage_pkg(tmp.path(), "async-grants", grants_bytes(), caps);
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .build()
            .unwrap();
        let handle = host
            .load_wasm("async-grants", &grants::AsyncGrants_WASM_DESCRIPTOR)
            .expect("load");
        // The package dir is only read at load.
        drop(tmp);
        handle
    }

    #[test]
    fn rw_grant_round_trips_a_write_and_read() {
        let data = tempfile::TempDir::new().unwrap();
        let handle = handle_for(&[format!("fs:rw:{}", data.path().display())]);
        let file = data.path().join("out.txt").display().to_string();
        let ok: bool = handle
            .call_method(
                grants::METHOD_WRITE_FILE,
                &(file.clone(), "written by p3".to_string()),
            )
            .unwrap();
        assert!(ok, "write under fs:rw must succeed");
        let back: String = handle
            .call_method(grants::METHOD_READ_FILE, &(file.clone(),))
            .unwrap();
        assert_eq!(back, "written by p3");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "written by p3");
    }

    #[test]
    fn no_grant_denies_all_io() {
        let data = tempfile::TempDir::new().unwrap();
        let file = data.path().join("seed.txt");
        std::fs::write(&file, "secret").unwrap();
        let handle = handle_for(&[]);
        let read: String = handle
            .call_method(grants::METHOD_READ_FILE, &(file.display().to_string(),))
            .unwrap();
        assert_eq!(read, "");
        let wrote: bool = handle
            .call_method(
                grants::METHOD_WRITE_FILE,
                &(file.display().to_string(), "x".to_string()),
            )
            .unwrap();
        assert!(!wrote);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "secret");
    }

    #[test]
    fn ro_grant_allows_read_but_denies_write() {
        let data = tempfile::TempDir::new().unwrap();
        let file = data.path().join("seed.txt");
        std::fs::write(&file, "readable").unwrap();
        let handle = handle_for(&[format!("fs:ro:{}", data.path().display())]);
        let read: String = handle
            .call_method(grants::METHOD_READ_FILE, &(file.display().to_string(),))
            .unwrap();
        assert_eq!(read, "readable");
        let wrote: bool = handle
            .call_method(
                grants::METHOD_WRITE_FILE,
                &(file.display().to_string(), "overwrite".to_string()),
            )
            .unwrap();
        assert!(!wrote, "write under fs:ro must be denied");
        let created: bool = handle
            .call_method(
                grants::METHOD_WRITE_FILE,
                &(
                    data.path().join("new.txt").display().to_string(),
                    "x".to_string(),
                ),
            )
            .unwrap();
        assert!(!created, "create under fs:ro must be denied");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "readable");
        assert!(!data.path().join("new.txt").exists());
    }

    /// A path outside the preopen is not reachable, even with `..`.
    #[test]
    fn rw_grant_does_not_reach_outside_the_preopen() {
        let outer = tempfile::TempDir::new().unwrap();
        let inner = outer.path().join("granted");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(outer.path().join("outside.txt"), "outside").unwrap();
        let handle = handle_for(&[format!("fs:rw:{}", inner.display())]);
        let read: String = handle
            .call_method(
                grants::METHOD_READ_FILE,
                &(format!("{}/../outside.txt", inner.display()),),
            )
            .unwrap();
        assert_eq!(read, "");
    }
}

// ── wasm_egress_e2e on a WASI 0.3 guest (criterion 2) ──────────────────────

mod http_egress {
    use super::*;

    #[test]
    fn egress_allowed_fetches_body() {
        let url = mock_http_once("hello from mock");
        let handle = egress_handle(&["http"], Some(Arc::new(AllowAll))).expect("load");
        let body: String = handle.call_method(egress::METHOD_FETCH, &(url,)).unwrap();
        assert_eq!(body, "200 hello from mock");
    }

    /// The generic denied error: the guest sees `HTTP-request-denied`, with no
    /// reason from the policy.
    #[test]
    fn egress_denied_by_policy() {
        let handle = egress_handle(&["http"], Some(Arc::new(DenyAll))).expect("load");
        let body: String = handle
            .call_method(egress::METHOD_FETCH, &("http://127.0.0.1:1/".to_string(),))
            .unwrap();
        assert!(body.starts_with("ERROR:"), "{body}");
        assert!(body.contains("HttpRequestDenied"), "{body}");
        assert!(!body.contains("denied by test policy"), "{body}");
    }

    #[test]
    fn no_policy_fails_closed() {
        assert!(matches!(
            egress_handle(&["http"], None),
            Err(CallError::Backend { .. })
        ));
    }

    #[test]
    fn no_capability_fails_closed() {
        assert!(matches!(
            egress_handle(&[], Some(Arc::new(AllowAll))),
            Err(CallError::Backend { .. })
        ));
    }

    fn stage(root: &Path) {
        stage_pkg(root, "async-egress", egress_bytes(), &["http".to_string()]);
    }

    #[test]
    fn egress_via_builder_default_policy() {
        let url = mock_http_once("hello via builder");
        let tmp = tempfile::TempDir::new().unwrap();
        stage(tmp.path());
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .egress(AllowAll)
            .build()
            .unwrap();
        let handle = host
            .load_wasm("async-egress", &egress::AsyncEgress_WASM_DESCRIPTOR)
            .expect("load_wasm");
        let body: String = handle.call_method(egress::METHOD_FETCH, &(url,)).unwrap();
        assert_eq!(body, "200 hello via builder");
    }

    #[test]
    fn egress_via_per_plugin_policy() {
        let url = mock_http_once("hello per-plugin");
        let tmp = tempfile::TempDir::new().unwrap();
        stage(tmp.path());
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .build()
            .unwrap();
        let handle = host
            .load_wasm_with_egress(
                "async-egress",
                &egress::AsyncEgress_WASM_DESCRIPTOR,
                AllowAll,
            )
            .expect("load_wasm_with_egress");
        let body: String = handle.call_method(egress::METHOD_FETCH, &(url,)).unwrap();
        assert_eq!(body, "200 hello per-plugin");
    }

    #[test]
    fn load_wasm_without_egress_fails_closed() {
        let tmp = tempfile::TempDir::new().unwrap();
        stage(tmp.path());
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .build()
            .unwrap();
        let res = host.load_wasm("async-egress", &egress::AsyncEgress_WASM_DESCRIPTOR);
        assert!(matches!(res, Err(LoadError::WasmLoad(_))));
    }

    #[test]
    fn egress_via_builder_arc_dyn_policy() {
        let url = mock_http_once("hello via arc");
        let tmp = tempfile::TempDir::new().unwrap();
        stage(tmp.path());
        let policy: Arc<dyn EgressPolicy> = Arc::new(AllowAll);
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .egress_policy(policy)
            .build()
            .unwrap();
        let handle = host
            .load_wasm("async-egress", &egress::AsyncEgress_WASM_DESCRIPTOR)
            .expect("load_wasm");
        let body: String = handle.call_method(egress::METHOD_FETCH, &(url,)).unwrap();
        assert_eq!(body, "200 hello via arc");
    }

    /// `authorize` sees the request and its headers can be changed: the
    /// server gets the injected header.
    #[test]
    fn authorize_sees_and_decorates_the_request() {
        struct Stamp(Mutex<Vec<String>>);
        impl EgressPolicy for Stamp {
            fn authorize(&self, parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
                self.0
                    .lock()
                    .unwrap()
                    .push(format!("{} {}", parts.method, parts.uri));
                parts
                    .headers
                    .insert("x-cred", "host-secret".parse().unwrap());
                Ok(())
            }
        }
        static RESPONSES: &[&str] =
            &["HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"];
        let (url, heads) = scripted_server(RESPONSES);
        let policy = Arc::new(Stamp(Mutex::new(Vec::new())));
        let handle = egress_handle(&["http"], Some(policy.clone())).expect("load");
        let body: String = handle
            .call_method(egress::METHOD_FETCH, &(url.clone(),))
            .unwrap();
        assert_eq!(body, "200 ok");
        assert_eq!(*policy.0.lock().unwrap(), vec![format!("GET {url}")]);
        assert!(heads.recv().unwrap().contains("x-cred: host-secret"));
    }
}

// ── macro_egress_e2e timeouts on a WASI 0.3 guest (criterion 4) ────────────

mod http_timeouts {
    use super::*;

    #[test]
    fn times_out_on_slow_upstream() {
        let url = mock_http_slow(std::time::Duration::from_secs(2));
        let handle = egress_handle(&["http"], Some(Arc::new(AllowAll))).expect("load");
        let started = std::time::Instant::now();
        let body: String = handle
            .call_method(egress::METHOD_FETCH_TIMEOUT, &(url, 300u64))
            .unwrap();
        let elapsed = started.elapsed();
        assert!(body.starts_with("ERROR:"), "{body}");
        assert!(
            elapsed < std::time::Duration::from_millis(1500),
            "timeout should fail fast (~300ms), took {elapsed:?}"
        );
    }

    #[test]
    fn timeout_allows_a_fast_response() {
        let url = mock_http_once("quick");
        let handle = egress_handle(&["http"], Some(Arc::new(AllowAll))).expect("load");
        let body: String = handle
            .call_method(egress::METHOD_FETCH_TIMEOUT, &(url, 1000u64))
            .unwrap();
        assert_eq!(body, "200 quick");
    }

    /// The timeouts apply per attempt when the policy retries, as in 0.2.
    #[test]
    fn times_out_on_slow_upstream_with_an_observing_policy() {
        struct Observe;
        impl EgressPolicy for Observe {
            fn authorize(&self, _p: &mut http::request::Parts) -> Result<(), EgressDenied> {
                Ok(())
            }
            fn observes_responses(&self) -> bool {
                true
            }
        }
        let url = mock_http_slow(std::time::Duration::from_secs(2));
        let handle = egress_handle(&["http"], Some(Arc::new(Observe))).expect("load");
        let started = std::time::Instant::now();
        let body: String = handle
            .call_method(egress::METHOD_FETCH_TIMEOUT, &(url, 300u64))
            .unwrap();
        assert!(body.starts_with("ERROR:"), "{body}");
        assert!(started.elapsed() < std::time::Duration::from_millis(1500));
    }
}

// ── response_hook_e2e on a WASI 0.3 guest (criterion 3) ────────────────────

mod response_hook {
    use super::*;

    struct RefreshOn401 {
        stamps: AtomicUsize,
        observations: Mutex<Vec<(u16, bool)>>,
    }

    impl RefreshOn401 {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                stamps: AtomicUsize::new(0),
                observations: Mutex::new(Vec::new()),
            })
        }
    }

    impl EgressPolicy for RefreshOn401 {
        fn authorize(&self, parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            assert!(
                parts.headers.get("x-cred").is_none(),
                "retry must re-authorize a clean pre-authorize clone"
            );
            let cred = if self.stamps.fetch_add(1, Ordering::SeqCst) == 0 {
                "stale"
            } else {
                "fresh"
            };
            parts.headers.insert("x-cred", cred.parse().unwrap());
            Ok(())
        }
        fn observes_responses(&self) -> bool {
            true
        }
        fn on_response(
            &self,
            _request: &http::request::Parts,
            status: http::StatusCode,
            _headers: &http::HeaderMap,
            retry_available: bool,
        ) -> ResponseDirective {
            self.observations
                .lock()
                .unwrap()
                .push((status.as_u16(), retry_available));
            if status == http::StatusCode::UNAUTHORIZED && retry_available {
                ResponseDirective::RetryOnce
            } else {
                ResponseDirective::Forward
            }
        }
    }

    static AUTH_RETRY: &[&str] = &[
        "HTTP/1.1 401 Unauthorized\r\ncontent-length: 4\r\nconnection: close\r\n\r\nnope",
        "HTTP/1.1 200 OK\r\ncontent-length: 13\r\nconnection: close\r\n\r\nfresh payload",
    ];

    /// The retry mechanics on a WASI 0.3 request (a POST: see
    /// `bodiless_get_is_not_replayable` for a GET): the guest's single call
    /// succeeds; the server saw a stale then a fresh credential.
    #[test]
    fn auth_retry_is_invisible_to_the_guest() {
        let (url, heads) = scripted_server(AUTH_RETRY);
        let policy = RefreshOn401::new();
        let handle = egress_handle(&["http"], Some(policy.clone())).expect("load");
        let body: String = handle
            .call_method(egress::METHOD_POST, &(url, "q".to_string()))
            .unwrap();
        assert_eq!(body, "200 fresh payload", "guest sees only the 200");
        let first = heads.recv().unwrap();
        let second = heads.recv().unwrap();
        assert!(first.contains("x-cred: stale"), "first: {first}");
        assert!(second.contains("x-cred: fresh"), "second: {second}");
        assert!(heads.try_recv().is_err(), "exactly two wire requests");
        assert_eq!(
            *policy.observations.lock().unwrap(),
            vec![(401, true), (200, false)]
        );
    }

    /// A WASI 0.3 GET with no body: its body is piped by the store after
    /// dispatch starts, so the observing path waits up to 50 ms for it to
    /// finish (FIDIUS-T-0213, Dylan's decision 2026-12-01). It then retries
    /// like a 0.2 GET: one 401, a fresh credential, the 200.
    #[test]
    fn bodiless_get_retries_like_wasi_p2() {
        let (url, heads) = scripted_server(AUTH_RETRY);
        let policy = RefreshOn401::new();
        let handle = egress_handle(&["http"], Some(policy.clone())).expect("load");
        let body: String = handle.call_method(egress::METHOD_FETCH, &(url,)).unwrap();
        assert_eq!(body, "200 fresh payload");
        let _first = heads.recv().unwrap();
        let second = heads.recv().unwrap();
        assert!(second.contains("x-cred: fresh"), "second: {second}");
        assert!(heads.try_recv().is_err(), "exactly two wire requests");
        assert_eq!(
            *policy.observations.lock().unwrap(),
            vec![(401, true), (200, false)]
        );
    }

    /// A WASI 0.3 request body is a stream; a small POST body that the guest
    /// finished before the response is replayed on the retry.
    #[test]
    fn auth_retry_replays_a_post_body() {
        let (url, heads) = scripted_server(AUTH_RETRY);
        let policy = RefreshOn401::new();
        let handle = egress_handle(&["http"], Some(policy.clone())).expect("load");
        let body: String = handle
            .call_method(
                egress::METHOD_POST,
                &(url, "{\"q\":\"select 1\"}".to_string()),
            )
            .unwrap();
        assert_eq!(body, "200 fresh payload");
        let first = heads.recv().unwrap();
        let second = heads.recv().unwrap();
        assert!(first.contains("{\"q\":\"select 1\"}"), "first: {first}");
        assert!(second.contains("{\"q\":\"select 1\"}"), "second: {second}");
        assert!(second.contains("x-cred: fresh"), "second: {second}");
        assert_eq!(
            *policy.observations.lock().unwrap(),
            vec![(401, true), (200, false)]
        );
    }

    struct AlwaysRetry;
    impl EgressPolicy for AlwaysRetry {
        fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            Ok(())
        }
        fn observes_responses(&self) -> bool {
            true
        }
        fn on_response(
            &self,
            _request: &http::request::Parts,
            _status: http::StatusCode,
            _headers: &http::HeaderMap,
            _retry_available: bool,
        ) -> ResponseDirective {
            ResponseDirective::RetryOnce
        }
    }

    #[test]
    fn second_retry_directive_is_ignored() {
        static RESPONSES: &[&str] = &[
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: 5\r\nconnection: close\r\n\r\nfirst",
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: 11\r\nconnection: close\r\n\r\nstill stale",
        ];
        let (url, heads) = scripted_server(RESPONSES);
        let handle = egress_handle(&["http"], Some(Arc::new(AlwaysRetry))).expect("load");
        let body: String = handle
            .call_method(egress::METHOD_POST, &(url, "q".to_string()))
            .unwrap();
        assert_eq!(body, "401 still stale");
        let _ = heads.recv().unwrap();
        let _ = heads.recv().unwrap();
        assert!(
            heads.try_recv().is_err(),
            "exactly two requests, never more"
        );
    }

    struct DenyOnRetry(AtomicUsize);
    impl EgressPolicy for DenyOnRetry {
        fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(()),
                _ => Err(EgressDenied::new("re-mint failed")),
            }
        }
        fn observes_responses(&self) -> bool {
            true
        }
        fn on_response(
            &self,
            _request: &http::request::Parts,
            _status: http::StatusCode,
            _headers: &http::HeaderMap,
            _retry_available: bool,
        ) -> ResponseDirective {
            ResponseDirective::RetryOnce
        }
    }

    #[test]
    fn deny_on_retry_surfaces_as_denied() {
        static RESPONSES: &[&str] =
            &["HTTP/1.1 401 Unauthorized\r\ncontent-length: 4\r\nconnection: close\r\n\r\nnope"];
        let (url, heads) = scripted_server(RESPONSES);
        let handle = egress_handle(&["http"], Some(Arc::new(DenyOnRetry(AtomicUsize::new(0)))))
            .expect("load");
        let body: String = handle
            .call_method(egress::METHOD_POST, &(url, "q".to_string()))
            .unwrap();
        assert!(body.starts_with("ERROR:"), "{body}");
        assert!(body.contains("HttpRequestDenied"), "{body}");
        let _ = heads.recv().unwrap();
        assert!(heads.try_recv().is_err(), "no second dispatch after deny");
    }

    #[test]
    fn policy_without_overrides_is_unaffected() {
        static RESPONSES: &[&str] =
            &["HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nplain"];
        let (url, heads) = scripted_server(RESPONSES);
        let handle = egress_handle(&["http"], Some(Arc::new(AllowAll))).expect("load");
        let body: String = handle.call_method(egress::METHOD_FETCH, &(url,)).unwrap();
        assert_eq!(body, "200 plain");
        let _ = heads.recv().unwrap();
        assert!(heads.try_recv().is_err(), "exactly one request");
    }
}

// ── tcp_egress_e2e on a WASI 0.3 guest (criterion 7) ───────────────────────

mod tcp {
    use super::*;

    #[test]
    fn tcp_egress_allowed_echoes() {
        let payload = b"postgres-startup".to_vec();
        let (port, server) = mock_tcp_echo_once(payload.len());
        let handle = grants_handle(&["tcp"], Some(Arc::new(AllowLoopbackTcp)));
        let echoed: Vec<u8> = handle
            .call_method(
                grants::METHOD_TCP_ECHO,
                &(format!("127.0.0.1:{port}"), payload.clone()),
            )
            .unwrap();
        server.join().unwrap();
        assert_eq!(echoed, payload);
    }

    #[test]
    fn tcp_egress_denied_by_policy() {
        let handle = grants_handle(&["tcp"], Some(Arc::new(DenyAllTcp)));
        let echoed: Vec<u8> = handle
            .call_method(
                grants::METHOD_TCP_ECHO,
                &("127.0.0.1:1".to_string(), b"x".to_vec()),
            )
            .unwrap();
        assert!(echoed.is_empty());
    }

    #[test]
    fn tcp_no_capability_fails_closed() {
        let handle = grants_handle(&[], Some(Arc::new(AllowLoopbackTcp)));
        let echoed: Vec<u8> = handle
            .call_method(
                grants::METHOD_TCP_ECHO,
                &("127.0.0.1:1".to_string(), b"x".to_vec()),
            )
            .unwrap();
        assert!(echoed.is_empty());
    }

    #[test]
    fn tcp_no_policy_fails_closed() {
        let handle = grants_handle(&["tcp"], None);
        let echoed: Vec<u8> = handle
            .call_method(
                grants::METHOD_TCP_ECHO,
                &("127.0.0.1:1".to_string(), b"x".to_vec()),
            )
            .unwrap();
        assert!(echoed.is_empty());
    }

    fn stage(root: &Path) {
        stage_pkg(root, "async-grants", grants_bytes(), &["tcp".to_string()]);
    }

    #[test]
    fn tcp_egress_via_builder_default_policy() {
        let payload = b"hello via builder".to_vec();
        let (port, server) = mock_tcp_echo_once(payload.len());
        let tmp = tempfile::TempDir::new().unwrap();
        stage(tmp.path());
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .egress(AllowLoopbackTcp)
            .build()
            .unwrap();
        let handle = host
            .load_wasm("async-grants", &grants::AsyncGrants_WASM_DESCRIPTOR)
            .expect("load_wasm");
        let echoed: Vec<u8> = handle
            .call_method(
                grants::METHOD_TCP_ECHO,
                &(format!("127.0.0.1:{port}"), payload.clone()),
            )
            .unwrap();
        server.join().unwrap();
        assert_eq!(echoed, payload);
    }

    #[test]
    fn tcp_egress_via_per_plugin_policy() {
        let payload = b"hello per-plugin".to_vec();
        let (port, server) = mock_tcp_echo_once(payload.len());
        let tmp = tempfile::TempDir::new().unwrap();
        stage(tmp.path());
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .build()
            .unwrap();
        let handle = host
            .load_wasm_with_egress(
                "async-grants",
                &grants::AsyncGrants_WASM_DESCRIPTOR,
                AllowLoopbackTcp,
            )
            .expect("load_wasm_with_egress");
        let echoed: Vec<u8> = handle
            .call_method(
                grants::METHOD_TCP_ECHO,
                &(format!("127.0.0.1:{port}"), payload.clone()),
            )
            .unwrap();
        server.join().unwrap();
        assert_eq!(echoed, payload);
    }

    /// Under a `tcp` grant, a TCP listen and a UDP datagram stay denied (the
    /// 0.2 `SocketAddrUse` mapping), even with a policy that allows loopback.
    #[test]
    fn tcp_grant_denies_listen_and_udp() {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_nonblocking(true).unwrap();
        let port = udp.local_addr().unwrap().port();
        let handle = grants_handle(&["tcp"], Some(Arc::new(AllowLoopbackTcp)));
        let report: String = handle.call_method(grants::METHOD_PROBE, &(port,)).unwrap();
        eprintln!("probe, tcp grant:\n{report}");
        assert!(report.contains("tcp_listen=ERR("), "{report}");
        assert!(report.contains("udp_send=ERR("), "{report}");
        let mut buf = [0u8; 16];
        assert!(udp.recv_from(&mut buf).is_err(), "a datagram got out");
    }
}

// ── hostname_egress_e2e on a WASI 0.3 guest (criterion 7: DNS, pin) ────────

mod hostname {
    use super::*;

    struct NameAllowList {
        allowed: Vec<String>,
        seen: Arc<Mutex<Vec<(Option<String>, SocketAddr)>>>,
        dns: Arc<Mutex<Vec<String>>>,
        deny_dns_for: Option<String>,
    }

    impl NameAllowList {
        fn new(allowed: &[&str]) -> Self {
            Self {
                allowed: allowed.iter().map(|s| s.to_string()).collect(),
                seen: Arc::new(Mutex::new(Vec::new())),
                dns: Arc::new(Mutex::new(Vec::new())),
                deny_dns_for: None,
            }
        }
    }

    impl EgressPolicy for NameAllowList {
        fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            Err(EgressDenied::new("http denied by tcp-only test policy"))
        }
        fn authorize_tcp_target(&self, target: &TcpTarget<'_>) -> Result<(), EgressDenied> {
            self.seen
                .lock()
                .unwrap()
                .push((target.host.map(str::to_string), target.addr));
            match target.host {
                Some(host) if self.allowed.iter().any(|a| a == host) => Ok(()),
                _ => Err(EgressDenied::new("host not in name allow-list")),
            }
        }
        fn authorize_dns(&self, name: &str) -> Result<(), EgressDenied> {
            self.dns.lock().unwrap().push(name.to_string());
            match &self.deny_dns_for {
                Some(denied) if denied == name => Err(EgressDenied::new("dns denied")),
                _ => Ok(()),
            }
        }
    }

    type TestResolver = Arc<dyn Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync>;

    fn load(policy: Arc<dyn EgressPolicy>) -> PluginHandle {
        load_with(policy, None)
    }

    fn load_with(policy: Arc<dyn EgressPolicy>, resolver: Option<TestResolver>) -> PluginHandle {
        let mut exec = executor(
            grants_bytes(),
            &grants::AsyncGrants_WASM_DESCRIPTOR,
            &["tcp".to_string()],
            Some(policy),
        )
        .expect("load");
        if let Some(resolver) = resolver {
            exec.set_resolver(resolver);
        }
        PluginHandle::from_wasm(exec)
    }

    fn echo(handle: &PluginHandle, addr: String, payload: &[u8]) -> Vec<u8> {
        handle
            .call_method(grants::METHOD_TCP_ECHO, &(addr, payload.to_vec()))
            .expect("call")
    }

    fn seq(handle: &PluginHandle, addrs: Vec<String>, payload: &[u8]) -> Vec<Vec<u8>> {
        handle
            .call_method(grants::METHOD_TCP_SEQ, &(addrs, payload.to_vec()))
            .expect("seq")
    }

    fn map_resolver(entries: &[(&str, IpAddr)]) -> TestResolver {
        let map: Vec<(String, IpAddr)> =
            entries.iter().map(|(n, ip)| (n.to_string(), *ip)).collect();
        Arc::new(move |name| {
            map.iter()
                .find(|(n, _)| n == name)
                .map(|(_, ip)| vec![*ip])
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "unknown name"))
        })
    }

    fn rotating_resolver() -> TestResolver {
        let v4: IpAddr = "127.0.0.1".parse().unwrap();
        let v6: IpAddr = "::1".parse().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        Arc::new(move |name| {
            if name == "db.internal" {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![if n == 0 { v4 } else { v6 }])
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "unknown name",
                ))
            }
        })
    }

    #[test]
    fn hostname_dial_reaches_policy_with_name_and_echoes() {
        let payload = b"select 1".to_vec();
        let (port, server) = mock_tcp_echo_once(payload.len());
        let policy = Arc::new(NameAllowList::new(&["localhost"]));
        let seen = policy.seen.clone();
        let handle = load(policy);
        let echoed = echo(&handle, format!("localhost:{port}"), &payload);
        server.join().unwrap();
        assert_eq!(echoed, payload);
        let observed = seen.lock().unwrap();
        assert!(
            observed
                .iter()
                .any(|(h, a)| h.as_deref() == Some("localhost") && a.port() == port),
            "{observed:?}"
        );
    }

    #[test]
    fn ip_literal_dial_reaches_policy_as_none_and_is_denied() {
        let policy = Arc::new(NameAllowList::new(&["localhost"]));
        let seen = policy.seen.clone();
        let handle = load(policy);
        assert!(echo(&handle, "127.0.0.1:1".into(), b"x").is_empty());
        let observed = seen.lock().unwrap();
        assert!(
            observed.iter().any(|(h, _)| h.is_none()),
            "policy must see host: None; saw {observed:?}"
        );
    }

    #[test]
    fn authorize_dns_denial_fails_lookup_before_connect() {
        let mut policy = NameAllowList::new(&["localhost"]);
        policy.deny_dns_for = Some("localhost".to_string());
        let policy = Arc::new(policy);
        let seen = policy.seen.clone();
        let handle = load(policy);
        assert!(echo(&handle, "localhost:1".into(), b"x").is_empty());
        assert!(seen.lock().unwrap().is_empty());
        // The guest sees the same failure as a lookup denied outright.
        let res: String = handle
            .call_method(grants::METHOD_LOOKUP, &("localhost".to_string(),))
            .unwrap();
        assert!(res.contains("PermanentResolverFailure"), "{res}");
    }

    struct LegacyLoopbackOnly;
    impl EgressPolicy for LegacyLoopbackOnly {
        fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            Err(EgressDenied::new("http denied"))
        }
        fn authorize_tcp(&self, addr: &SocketAddr) -> Result<(), EgressDenied> {
            if addr.ip().is_loopback() {
                Ok(())
            } else {
                Err(EgressDenied::new("only loopback"))
            }
        }
    }

    #[test]
    fn legacy_policy_hostname_dial_unchanged() {
        let payload = b"legacy".to_vec();
        let (port, server) = mock_tcp_echo_once(payload.len());
        let handle = load(Arc::new(LegacyLoopbackOnly));
        let echoed = echo(&handle, format!("localhost:{port}"), &payload);
        server.join().unwrap();
        assert_eq!(echoed, payload);
    }

    #[test]
    fn same_ip_second_name_denied_unless_listed() {
        let payload = b"pin".to_vec();
        let (p1, server) = mock_tcp_echo_once(payload.len());
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let resolver = map_resolver(&[("db.internal", lo), ("evil.internal", lo)]);
        let policy = Arc::new(NameAllowList::new(&["db.internal"]));
        let seen = policy.seen.clone();
        let handle = load_with(policy, Some(resolver));
        let results = seq(
            &handle,
            vec![format!("db.internal:{p1}"), format!("evil.internal:{p1}")],
            &payload,
        );
        server.join().unwrap();
        assert_eq!(results[0], payload);
        assert!(results[1].is_empty());
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .any(|(h, _)| h.as_deref() == Some("evil.internal")));
    }

    #[test]
    fn unlisted_name_denied() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let handle = load_with(
            Arc::new(NameAllowList::new(&["db.internal"])),
            Some(map_resolver(&[("other.internal", lo)])),
        );
        assert!(echo(&handle, "other.internal:1".into(), b"x").is_empty());
    }

    #[test]
    fn literal_dial_to_pinned_ip_is_attributed_to_the_name() {
        let payload = b"attrib".to_vec();
        let (p1, s1) = mock_tcp_echo_once(payload.len());
        let (p2, s2) = mock_tcp_echo_once(payload.len());
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let handle = load_with(
            Arc::new(NameAllowList::new(&["db.internal"])),
            Some(map_resolver(&[("db.internal", lo)])),
        );
        let results = seq(
            &handle,
            vec![format!("db.internal:{p1}"), format!("127.0.0.1:{p2}")],
            &payload,
        );
        s1.join().unwrap();
        s2.join().unwrap();
        assert_eq!(results[0], payload);
        assert_eq!(results[1], payload);
    }

    #[test]
    fn rotation_replaces_pin_and_stale_ip_loses_authority() {
        let payload = b"rotate".to_vec();
        let (p1, s1) = mock_tcp_echo_once_on("127.0.0.1", payload.len());
        let (p2, s2) = mock_tcp_echo_once_on("::1", payload.len());
        let policy = Arc::new(NameAllowList::new(&["db.internal"]));
        let seen = policy.seen.clone();
        let handle = load_with(policy, Some(rotating_resolver()));
        let results = seq(
            &handle,
            vec![
                format!("db.internal:{p1}"),
                format!("db.internal:{p2}"),
                format!("127.0.0.1:{p1}"),
            ],
            &payload,
        );
        s1.join().unwrap();
        s2.join().unwrap();
        assert_eq!(results[0], payload);
        assert_eq!(results[1], payload);
        assert!(results[2].is_empty());
        let v4: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .any(|(h, a)| h.is_none() && a.ip() == v4));
    }

    #[test]
    fn mixed_case_dial_matches_lowercase_allow_list() {
        let payload = b"case".to_vec();
        let (port, server) = mock_tcp_echo_once(payload.len());
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let policy = Arc::new(NameAllowList::new(&["db.internal"]));
        let seen = policy.seen.clone();
        let dns = policy.dns.clone();
        let handle = load_with(policy, Some(map_resolver(&[("db.internal", lo)])));
        let echoed = echo(&handle, format!("DB.INTERNAL:{port}"), &payload);
        server.join().unwrap();
        assert_eq!(echoed, payload);
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .any(|(h, _)| h.as_deref() == Some("db.internal")));
        assert_eq!(*dns.lock().unwrap(), vec!["db.internal".to_string()]);
    }

    #[test]
    fn unresolvable_name_fails_lookup_without_reaching_policy() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let policy = Arc::new(NameAllowList::new(&["db.internal", "nope.internal"]));
        let seen = policy.seen.clone();
        let handle = load_with(policy, Some(map_resolver(&[("db.internal", lo)])));
        assert!(echo(&handle, "nope.internal:1".into(), b"x").is_empty());
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn multi_ip_resolution_pins_all_candidates() {
        let payload = b"multi".to_vec();
        let (port, server) = mock_tcp_echo_once_on("127.0.0.1", payload.len());
        let v6: IpAddr = "::1".parse().unwrap();
        let v4: IpAddr = "127.0.0.1".parse().unwrap();
        let resolver: TestResolver = Arc::new(move |name| {
            if name == "db.internal" {
                Ok(vec![v6, v4])
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "unknown name",
                ))
            }
        });
        let policy = Arc::new(NameAllowList::new(&["db.internal"]));
        let seen = policy.seen.clone();
        let handle = load_with(policy, Some(resolver));
        let echoed = echo(&handle, format!("db.internal:{port}"), &payload);
        server.join().unwrap();
        assert_eq!(echoed, payload);
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .any(|(h, a)| h.as_deref() == Some("db.internal") && a.ip() == v4));
    }

    #[test]
    fn configured_instance_pins_persist_and_rotate_across_calls() {
        #[derive(serde::Serialize)]
        struct Cfg {
            suffix: String,
        }
        let payload = b"resident".to_vec();
        let (p1, s1) = mock_tcp_echo_once_on("127.0.0.1", payload.len());
        let (p2, s2) = mock_tcp_echo_once_on("::1", payload.len());
        let policy = Arc::new(NameAllowList::new(&["db.internal"]));
        let seen = policy.seen.clone();
        let mut exec = executor(
            configured_bytes(),
            &configured::AsyncConfigured_WASM_DESCRIPTOR,
            &["tcp".to_string()],
            Some(policy),
        )
        .expect("load");
        exec.set_resolver(rotating_resolver());
        let cfg = fidius_core::wire::serialize(&Cfg {
            suffix: String::new(),
        })
        .unwrap();
        exec.configure(&cfg).expect("configure");
        let handle = PluginHandle::from_wasm(exec);
        let call = |addr: String| -> Vec<u8> {
            let mut out: Vec<Vec<u8>> = handle
                .call_method(configured::METHOD_TCP_SEQ, &(vec![addr], payload.clone()))
                .expect("call");
            out.remove(0)
        };
        assert_eq!(call(format!("db.internal:{p1}")), payload);
        s1.join().unwrap();
        assert_eq!(call(format!("db.internal:{p2}")), payload);
        s2.join().unwrap();
        assert!(call(format!("127.0.0.1:{p1}")).is_empty());
        let v4: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .any(|(h, a)| h.is_none() && a.ip() == v4));
    }

    #[test]
    fn builder_path_hostname_dial_authorized_by_name() {
        let payload = b"builder".to_vec();
        let (port, server) = mock_tcp_echo_once(payload.len());
        let tmp = tempfile::TempDir::new().unwrap();
        stage_pkg(
            tmp.path(),
            "async-grants",
            grants_bytes(),
            &["tcp".to_string()],
        );
        let policy = Arc::new(NameAllowList::new(&["localhost"]));
        let seen = policy.seen.clone();
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .egress_policy(policy)
            .build()
            .unwrap();
        let handle = host
            .load_wasm("async-grants", &grants::AsyncGrants_WASM_DESCRIPTOR)
            .expect("load_wasm");
        let echoed = echo(&handle, format!("localhost:{port}"), &payload);
        server.join().unwrap();
        assert_eq!(echoed, payload);
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .any(|(h, _)| h.as_deref() == Some("localhost")));
    }

    /// Under the `tcp` tier a 0.3 lookup goes through `authorize_dns` (the
    /// 0.3 shadow), not wasmtime's unchecked lookup.
    #[test]
    fn every_wasi_p3_lookup_reaches_authorize_dns() {
        let policy = Arc::new(NameAllowList::new(&[]));
        let dns = policy.dns.clone();
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let handle = load_with(policy, Some(map_resolver(&[("db.internal", lo)])));
        let res: String = handle
            .call_method(grants::METHOD_LOOKUP, &("Db.Internal".to_string(),))
            .unwrap();
        assert_eq!(res, "127.0.0.1");
        assert_eq!(*dns.lock().unwrap(), vec!["db.internal".to_string()]);
    }
}
