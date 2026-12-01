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
//! FIDIUS-T-0212, tested in `wasm_p3_e2e.rs`; this test proves the guest side
//! only:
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

/// The guest built with `fidius-guest` and `fidius-macro`.
fn component_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    fixture_bytes(&BYTES, "macro-async-fetcher", "macro_async_fetcher.wasm")
}

/// The same guest built against the `fidius` facade only (FIDIUS-T-0219).
fn facade_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    fixture_bytes(&BYTES, "facade-async-fetcher", "facade_async_fetcher.wasm")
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
    component_from(engine, component_bytes())
}

fn component_from(engine: &Engine, bytes: &[u8]) -> Component {
    Component::new(engine, bytes).expect("the fixture is a component")
}

/// Instantiate on a linker with WASI 0.3 and wasi:http 0.3 (and 0.2, which a
/// std guest may still import).
async fn instantiate(engine: &Engine) -> (Store<Host>, Instance) {
    instantiate_bytes(engine, component_bytes()).await
}

async fn instantiate_bytes(engine: &Engine, bytes: &[u8]) -> (Store<Host>, Instance) {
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
        .instantiate_async(&mut store, &component_from(engine, bytes))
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

/// The export names of the interface, with whether each is `async func`.
fn interface_funcs(engine: &Engine, c: &Component) -> Vec<(String, bool)> {
    let mut funcs = Vec::new();
    for (name, item) in c.component_type().exports(engine) {
        if let (IFACE, ComponentItem::ComponentInstance(i)) = (name, item.ty) {
            for (f, item) in i.exports(engine) {
                if let ComponentItem::ComponentFunc(ty) = item.ty {
                    funcs.push((f.to_string(), ty.async_()));
                }
            }
        }
    }
    funcs.sort();
    funcs
}

#[test]
fn a_guest_built_against_the_facade_exports_the_same_async_interface() {
    let engine = engine();
    let facade = interface_funcs(&engine, &component_from(&engine, facade_bytes()));
    let direct = interface_funcs(&engine, &component(&engine));
    assert_eq!(facade, direct);
    assert!(facade.contains(&("fetch".to_string(), true)));
}

/// The facade fixture's interface, as a host declares it with the same
/// spelling. The interface hash covers type paths as written, so
/// `fidius::PluginError` and `fidius_guest::PluginError` hash differently;
/// a host must spell types as its guests do.
mod facade_shape {
    #![allow(async_fn_in_trait, dead_code)]
    use fidius_core as fidius;

    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait AsyncFetcher: Send + Sync {
        async fn fetch(&self, url: String) -> String;
        async fn status(&self, url: String) -> Result<u16, fidius::PluginError>;
        fn name(&self) -> String;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_built_against_the_facade_has_its_interface_hash_and_awaits_wasi_http_p3() {
    let engine = engine();
    let (mut store, facade) = instantiate_bytes(&engine, facade_bytes()).await;
    let h = func(&mut store, &facade, "fidius-interface-hash");
    let got = call(&mut store, h, vec![]).await;
    assert_eq!(
        got,
        Val::U64(facade_shape::__fidius_AsyncFetcher::AsyncFetcher_INTERFACE_HASH)
    );

    let url = mock_http(1, "hello through the facade");
    let fetch = func(&mut store, &facade, "fetch");
    let got = call(&mut store, fetch, vec![Val::String(url)]).await;
    assert_eq!(got, Val::String("hello through the facade".into()));
}
