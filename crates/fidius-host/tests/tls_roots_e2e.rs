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

//! Extra CA roots for `wasi:http` (FIDIUS-T-0221). A real guest makes an HTTPS
//! GET to a loopback server whose certificate comes from a test CA:
//!   - the host has `tls_roots` with that CA → the guest gets the body;
//!   - the host has no `tls_roots`, or the roots of another CA → the guest gets
//!     a TLS error.
//!
//! WASI 0.2: the `macro-fetcher` fixture. WASI 0.3: the `macro-async-fetcher`
//! fixture, with the `wasi-p3` feature. Both are built at test time.

#![cfg(feature = "wasm")]
#![allow(unexpected_cfgs, async_fn_in_trait)]

extern crate fidius_core as fidius_guest;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fidius_host::executor::{EgressDenied, EgressPolicy, ResponseDirective};
use fidius_host::{PluginHost, TlsRoots};

/// A test CA, and a server config with a `localhost` certificate it signs.
struct TestCa {
    pem: String,
    server: Arc<rustls::ServerConfig>,
}

fn test_ca() -> TestCa {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".to_string()])
        .unwrap()
        .signed_by(&leaf_key, &Issuer::new(ca_params, ca_key))
        .unwrap();
    let server = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
        )
        .unwrap();
    TestCa {
        pem: ca.pem(),
        server: Arc::new(server),
    }
}

/// A loopback HTTPS server with the certificate of `ca`: each connection gets
/// one `200 OK` with `body`. A failed handshake closes that connection.
fn https_server(ca: &TestCa, body: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = Arc::clone(&ca.server);
    std::thread::spawn(move || {
        for tcp in listener.incoming() {
            let Ok(tcp) = tcp else { return };
            let config = Arc::clone(&config);
            std::thread::spawn(move || {
                let conn = rustls::ServerConnection::new(config).unwrap();
                let mut tls = rustls::StreamOwned::new(conn, tcp);
                let mut buf = Vec::new();
                let mut chunk = [0u8; 2048];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(resp.as_bytes());
                tls.conn.send_close_notify();
                let _ = tls.flush();
            });
        }
    });
    format!("https://localhost:{port}/")
}

struct AllowAll;
impl EgressPolicy for AllowAll {
    fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        Ok(())
    }
}

/// Allows all, and observes each response: the egress path of FIDIUS-I-0035.
struct AllowAllObserving;
impl EgressPolicy for AllowAllObserving {
    fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        Ok(())
    }
    fn observes_responses(&self) -> bool {
        true
    }
    fn on_response(
        &self,
        _parts: &http::request::Parts,
        _status: http::StatusCode,
        _headers: &http::HeaderMap,
        _retry_available: bool,
    ) -> ResponseDirective {
        ResponseDirective::Forward
    }
}

/// Stage a `runtime = "wasm"` package with the `http` capability.
fn stage_pkg(root: &Path, name: &str, component: &[u8]) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ninterface = \"{name}\"\n\
             interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\ncategory = \"test\"\n\n\
             [wasm]\ncomponent = \"guest.wasm\"\ncapabilities = [\"http\"]\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("guest.wasm"), component).unwrap();
}

fn host(root: &Path, policy: impl EgressPolicy, roots: Option<TlsRoots>) -> PluginHost {
    let mut b = PluginHost::builder().search_path(root).egress(policy);
    if let Some(roots) = roots {
        b = b.tls_roots(roots);
    }
    b.build().unwrap()
}

// ── WASI 0.2: the `macro-fetcher` fixture (`fidius_guest::http`).

// The interface of the `macro-fetcher` fixture; the macro gives the descriptor.
#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Fetcher: Send + Sync {
    fn fetch(&self, url: String) -> String;
    fn fetch_timeout(&self, url: String) -> String;
}

fn fetcher_p2() -> &'static [u8] {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BYTES.get_or_init(|| {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/wasm-fixtures/macro-fetcher");
        let status = std::process::Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--release"])
            .current_dir(&fixture)
            .status()
            .expect("run `cargo build --target wasm32-wasip2`");
        assert!(status.success(), "macro-fetcher build failed");
        std::fs::read(fixture.join("target/wasm32-wasip2/release/macro_fetcher.wasm")).unwrap()
    })
}

/// GET `url` from the WASI 0.2 guest on a host with `policy` and `roots`.
fn fetch_p2(url: String, policy: impl EgressPolicy, roots: Option<TlsRoots>) -> String {
    let tmp = tempfile::TempDir::new().unwrap();
    stage_pkg(tmp.path(), "fetcher", fetcher_p2());
    let handle = host(tmp.path(), policy, roots)
        .load_wasm("fetcher", &__fidius_Fetcher::Fetcher_WASM_DESCRIPTOR)
        .expect("load the fetcher");
    handle
        .call_method(__fidius_Fetcher::METHOD_FETCH, &(url,))
        .expect("call fetch")
}

#[test]
fn p2_a_host_with_the_ca_reaches_a_server_of_that_ca() {
    let ca = test_ca();
    let url = https_server(&ca, "hello over a private ca");
    let roots = TlsRoots::from_pem(&ca.pem).unwrap();
    assert_eq!(
        fetch_p2(url, AllowAll, Some(roots)),
        "hello over a private ca"
    );
}

#[test]
fn p2_the_observing_egress_path_uses_the_roots_too() {
    let ca = test_ca();
    let url = https_server(&ca, "observed");
    let roots = TlsRoots::from_pem(&ca.pem).unwrap();
    assert_eq!(fetch_p2(url, AllowAllObserving, Some(roots)), "observed");
}

#[test]
fn p2_without_roots_a_private_ca_is_refused() {
    let ca = test_ca();
    let url = https_server(&ca, "never");
    let body = fetch_p2(url, AllowAll, None);
    assert!(
        body.starts_with("ERROR:"),
        "expected a TLS error, got: {body}"
    );
}

#[test]
fn p2_a_server_of_another_ca_is_refused() {
    let ca = test_ca();
    let other = test_ca();
    let url = https_server(&ca, "never");
    let roots = TlsRoots::from_pem(&other.pem).unwrap();
    let body = fetch_p2(url, AllowAll, Some(roots));
    assert!(
        body.starts_with("ERROR:"),
        "expected a TLS error, got: {body}"
    );
}

// ── WASI 0.3: the `macro-async-fetcher` fixture.

#[cfg(feature = "wasi-p3")]
#[allow(dead_code)] // the included trait is used only through its macro output
mod p3 {
    use super::*;
    use std::process::Command;
    use std::sync::OnceLock;

    include!("../../../tests/wasm-fixtures/macro-async-fetcher/src/interface.rs");

    fn fetcher_p3() -> &'static [u8] {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        BYTES.get_or_init(|| {
            let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/wasm-fixtures/macro-async-fetcher");
            let status = Command::new("cargo")
                .args(["build", "--target", "wasm32-wasip3", "--release"])
                .current_dir(&fixture)
                .status()
                .expect("run `cargo build --target wasm32-wasip3`");
            assert!(status.success(), "macro-async-fetcher build failed");
            std::fs::read(fixture.join("target/wasm32-wasip3/release/macro_async_fetcher.wasm"))
                .unwrap()
        })
    }

    fn fetch_p3(url: String, roots: Option<TlsRoots>) -> String {
        let tmp = tempfile::TempDir::new().unwrap();
        stage_pkg(tmp.path(), "async-fetcher", fetcher_p3());
        let handle = host(tmp.path(), AllowAll, roots)
            .load_wasm(
                "async-fetcher",
                &__fidius_AsyncFetcher::AsyncFetcher_WASM_DESCRIPTOR,
            )
            .expect("load the WASI 0.3 fetcher");
        handle
            .call_method(__fidius_AsyncFetcher::METHOD_FETCH, &(url,))
            .expect("call fetch")
    }

    #[test]
    fn p3_a_host_with_the_ca_reaches_a_server_of_that_ca() {
        let ca = test_ca();
        let url = https_server(&ca, "hello from p3 over a private ca");
        let roots = TlsRoots::from_pem(&ca.pem).unwrap();
        assert_eq!(
            fetch_p3(url, Some(roots)),
            "hello from p3 over a private ca"
        );
    }

    #[test]
    fn p3_without_roots_a_private_ca_is_refused() {
        let ca = test_ca();
        let url = https_server(&ca, "never");
        let body = fetch_p3(url, None);
        assert!(
            body.starts_with("ERROR:"),
            "expected a TLS error, got: {body}"
        );
    }
}
