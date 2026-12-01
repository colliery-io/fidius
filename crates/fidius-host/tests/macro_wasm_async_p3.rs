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

//! An `async fn` in a WASM guest is a WASI 0.3 async export (FIDIUS-T-0211,
//! FIDIUS-A-0012 section 3).
//!
//! Builds the `macro-async-fetcher` fixture for `wasm32-wasip3` and runs it on a
//! small wasmtime 51 host (WASI 0.3 and wasi:http 0.3 linkers, concurrent calls),
//! as the spike FIDIUS-T-0205 did. fidius-host's own async call path is
//! FIDIUS-T-0212; this test proves the guest side only:
//!
//! - the async methods are `async func` exports, the sync method is a `func`;
//! - an async method awaits a wasi:http 0.3 request through
//!   `fidius_guest::http::p3`;
//! - the exported interface hash equals the native hash of the same trait
//!   source (async is not in the hash).

#![cfg(feature = "wasm")]
#![allow(unexpected_cfgs, async_fn_in_trait)]

extern crate fidius_core as fidius_guest;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, Func, Instance, Linker, ResourceTable, Val};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

// The fixture's trait, from the same file the fixture builds (one trait source).
include!("../../../tests/wasm-fixtures/macro-async-fetcher/src/interface.rs");

const IFACE: &str = "fidius:async-fetcher/async-fetcher@0.1.0";

/// Build the fixture for `wasm32-wasip3` once.
fn component_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/wasm-fixtures/macro-async-fetcher");
        let status = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip3", "--release"])
            .current_dir(&fixture)
            .status()
            .expect("run `cargo build --target wasm32-wasip3`");
        assert!(
            status.success(),
            "macro-async-fetcher wasm32-wasip3 build failed"
        );
        let art = fixture.join("target/wasm32-wasip3/release/macro_async_fetcher.wasm");
        std::fs::read(&art).unwrap_or_else(|e| panic!("read {}: {e}", art.display()))
    })
}

struct Host {
    wasi: WasiCtx,
    table: ResourceTable,
    http: WasiHttpCtx,
}

impl WasiView for Host {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for Host {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: Default::default(),
        }
    }
}

fn engine() -> Engine {
    Engine::new(&Config::new()).unwrap()
}

fn component(engine: &Engine) -> Component {
    Component::new(engine, component_bytes()).expect("the fixture is a component")
}

/// Instantiate on a linker with WASI 0.3 and wasi:http 0.3 (and 0.2, which a
/// std guest may still import).
async fn instantiate(engine: &Engine) -> (Store<Host>, Instance) {
    let mut linker = Linker::<Host>::new(engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker).unwrap();
    wasmtime_wasi::p3::add_to_linker(&mut linker).unwrap();
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker).unwrap();
    wasmtime_wasi_http::p3::add_to_linker(&mut linker).unwrap();
    let mut store = Store::new(
        engine,
        Host {
            wasi: WasiCtxBuilder::new().build(),
            table: ResourceTable::new(),
            http: WasiHttpCtx::new(),
        },
    );
    let inst = linker
        .instantiate_async(&mut store, &component(engine))
        .await
        .expect("instantiate the WASI 0.3 guest");
    (store, inst)
}

fn func(store: &mut Store<Host>, inst: &Instance, name: &str) -> Func {
    let iface = inst.get_export_index(&mut *store, None, IFACE).unwrap();
    let idx = inst
        .get_export_index(&mut *store, Some(&iface), name)
        .unwrap_or_else(|| panic!("export `{name}`"));
    inst.get_func(&mut *store, idx).unwrap()
}

/// Call one export concurrently (the WASI 0.3 call API) and return its result.
async fn call(store: &mut Store<Host>, f: Func, params: Vec<Val>) -> Val {
    store
        .run_concurrent(async move |acc| {
            let mut out = [Val::Bool(false)];
            f.call_concurrent(acc, &params, &mut out)
                .await
                .map(|()| out)
        })
        .await
        .unwrap()
        .unwrap()[0]
        .clone()
}

/// A loopback HTTP server that answers `n` requests with `body`.
fn mock_http(n: usize, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for _ in 0..n {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    url
}

#[test]
fn async_methods_are_async_func_exports() {
    let engine = engine();
    let c = component(&engine);
    let mut funcs = Vec::new();
    for (name, item) in c.component_type().exports(&engine) {
        if let (IFACE, ComponentItem::ComponentInstance(i)) = (name, item.ty) {
            for (f, item) in i.exports(&engine) {
                if let ComponentItem::ComponentFunc(ty) = item.ty {
                    funcs.push((f.to_string(), ty.async_()));
                }
            }
        }
    }
    funcs.sort();
    assert_eq!(
        funcs,
        vec![
            ("fetch".to_string(), true),
            ("fidius-configure".to_string(), false),
            ("fidius-interface-hash".to_string(), false),
            ("name".to_string(), false),
            ("status".to_string(), true),
        ],
        "async fn -> async func; sync fn and the carriers stay func"
    );
}

#[test]
fn guest_imports_wasi_http_0_3_0() {
    // The runtime side of the WASI 0.3 pin (fidius-guest `wasip3 = "=0.9.0"`):
    // the guest imports wasi:http 0.3.0, what wasmtime 51 provides.
    let engine = engine();
    let c = component(&engine);
    let imports: Vec<String> = c
        .component_type()
        .imports(&engine)
        .map(|(name, _)| name.to_string())
        .collect();
    assert!(
        imports.iter().any(|i| i == "wasi:http/client@0.3.0"),
        "expected wasi:http/client@0.3.0 in {imports:?}"
    );
    for i in imports.iter().filter(|i| i.contains("@0.3")) {
        assert!(i.ends_with("@0.3.0"), "WASI 0.3 import drifted: {i}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn async_method_awaits_wasi_http_p3() {
    let url = mock_http(2, "hello from p3");
    let engine = engine();
    let (mut store, inst) = instantiate(&engine).await;

    let fetch = func(&mut store, &inst, "fetch");
    let got = call(&mut store, fetch, vec![Val::String(url.clone())]).await;
    assert_eq!(got, Val::String("hello from p3".into()));

    let status = func(&mut store, &inst, "status");
    let got = call(&mut store, status, vec![Val::String(url)]).await;
    assert_eq!(got, Val::Result(Ok(Some(Box::new(Val::U16(200))))));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_request_is_an_error_value() {
    // A port with no listener: the request fails inside the guest, which
    // returns its error text instead of trapping.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let engine = engine();
    let (mut store, inst) = instantiate(&engine).await;
    let fetch = func(&mut store, &inst, "fetch");
    let got = call(
        &mut store,
        fetch,
        vec![Val::String(format!("http://127.0.0.1:{port}/"))],
    )
    .await;
    match got {
        Val::String(s) => assert!(s.starts_with("ERROR: "), "got {s:?}"),
        other => panic!("expected a string, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_method_and_interface_hash_in_a_mixed_guest() {
    let engine = engine();
    let (mut store, inst) = instantiate(&engine).await;

    let name = func(&mut store, &inst, "name");
    assert_eq!(
        call(&mut store, name, vec![]).await,
        Val::String("async-fetcher".into())
    );

    // The guest's hash is the native hash of the same trait source.
    let hash = func(&mut store, &inst, "fidius-interface-hash");
    assert_eq!(
        call(&mut store, hash, vec![]).await,
        Val::U64(__fidius_AsyncFetcher::AsyncFetcher_INTERFACE_HASH)
    );
}
