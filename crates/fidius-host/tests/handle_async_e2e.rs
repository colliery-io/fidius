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

//! `PluginHandle::call_method_async` on the WASI 0.2 and Python backends
//! (FIDIUS-T-0215, FIDIUS-A-0012 sections 1, 6 and 7). Native and WASI 0.3
//! are in `async_contract_e2e.rs` and `cdylib_async_e2e.rs`.

#![cfg(feature = "async")]
#![allow(unexpected_cfgs)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Run `fut` on a current-thread runtime beside a task that counts 1 ms
/// ticks: give the output, the time it took and the ticks seen. Many ticks
/// mean the one thread was not held while the call waited.
fn with_ticker<F: std::future::Future>(fut: F) -> (F::Output, Duration, u64) {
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
        let out = fut.await;
        let took = started.elapsed();
        counter.abort();
        (out, took, ticks.load(Ordering::Relaxed))
    })
}

/// WASI 0.2: the sync export runs through wasmtime's async call. Its
/// wasi:http 0.2 request is host I/O on the caller's runtime, so the one
/// thread of a current-thread runtime is not held while the server waits.
#[cfg(feature = "wasm")]
mod wasi_p2 {
    use super::*;

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::OnceLock;

    use fidius_host::executor::{EgressDenied, EgressPolicy};
    use fidius_host::PluginHost;

    // The interface of the `macro-fetcher` fixture (WASI 0.2), as
    // `macro_egress_e2e.rs` declares it.
    #[allow(dead_code)]
    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait Fetcher: Send + Sync {
        fn fetch(&self, url: String) -> String;
        fn fetch_timeout(&self, url: String) -> String;
    }

    fn component() -> &'static [u8] {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        BYTES.get_or_init(|| {
            let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/wasm-fixtures/macro-fetcher");
            let status = Command::new("cargo")
                .args(["build", "--target", "wasm32-wasip2", "--release"])
                .current_dir(&fixture)
                .status()
                .expect("run `cargo build --target wasm32-wasip2`");
            assert!(status.success(), "macro-fetcher build failed");
            std::fs::read(fixture.join("target/wasm32-wasip2/release/macro_fetcher.wasm")).unwrap()
        })
    }

    struct AllowAll;
    impl EgressPolicy for AllowAll {
        fn authorize(&self, _parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
            Ok(())
        }
    }

    /// A loopback server that answers one request after `delay`.
    fn slow_server(delay: Duration, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                std::thread::sleep(delay);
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
    fn a_wasi_p2_call_holds_no_host_thread_in_io() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("fetcher");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.toml"),
            "[package]\nname = \"fetcher\"\nversion = \"0.1.0\"\ninterface = \"fetcher\"\n\
             interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\ncategory = \"test\"\n\n\
             [wasm]\ncomponent = \"guest.wasm\"\ncapabilities = [\"http\"]\n",
        )
        .unwrap();
        std::fs::write(dir.join("guest.wasm"), component()).unwrap();
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .egress(AllowAll)
            .build()
            .unwrap();
        let handle = host
            .load_wasm("fetcher", &__fidius_Fetcher::Fetcher_WASM_DESCRIPTOR)
            .expect("load the WASI 0.2 fetcher");

        let url = slow_server(Duration::from_millis(300), "from p2");
        let (out, took, ticks) = with_ticker(
            handle.call_method_async::<_, String>(__fidius_Fetcher::METHOD_FETCH, &(url,)),
        );
        assert_eq!(out.unwrap(), "from p2");
        assert!(took >= Duration::from_millis(300), "{took:?}");
        println!("WASI 0.2 call: {took:?}, {ticks} ticks on the same thread");
        assert!(
            ticks >= 20,
            "the thread was held during the request: {ticks} ticks"
        );
    }
}

/// Python: methods stay sync (FIDIUS-A-0012 section 6). `call_method_async`
/// runs the call on a blocking thread, and an `async def` method is refused
/// at load.
#[cfg(feature = "python")]
mod python {
    use super::*;

    use fidius_host::{LoadError, PluginHost};

    #[allow(dead_code)]
    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait Sleeper: Send + Sync {
        fn nap(&self, ms: u64) -> u64;
        fn name(&self) -> String;
    }

    /// Stage a Python package `name` whose entry module (also `name`) has
    /// the interface hash and then `body`. Module names are unique per test:
    /// the interpreter is shared by the process.
    fn stage(root: &std::path::Path, name: &str, body: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ninterface = \"Sleeper\"\n\
                 interface_version = 1\nruntime = \"python\"\n\n[metadata]\ncategory = \"test\"\n\n\
                 [python]\nentry_module = \"{name}\"\n"
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join(format!("{name}.py")),
            format!(
                "__interface_hash__ = {:#x}\n\n{body}",
                __fidius_Sleeper::Sleeper_INTERFACE_HASH
            ),
        )
        .unwrap();
    }

    fn load(
        name: &str,
        body: &str,
    ) -> (
        Result<fidius_host::PluginHandle, LoadError>,
        tempfile::TempDir,
    ) {
        let tmp = tempfile::TempDir::new().unwrap();
        stage(tmp.path(), name, body);
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .build()
            .unwrap();
        let handle = host.load_python(name, &__fidius_Sleeper::Sleeper_PYTHON_DESCRIPTOR);
        (handle, tmp)
    }

    #[test]
    fn call_method_async_runs_a_python_call_on_a_blocking_thread() {
        let (handle, _tmp) = load(
            "sleeper_sync_t0215",
            "import time\n\ndef nap(ms):\n    time.sleep(ms / 1000)\n    return ms\n\n\
             def name():\n    return 'sleeper'\n",
        );
        let handle = handle.expect("a sync Python plugin loads");
        let (out, took, ticks) = with_ticker(
            handle.call_method_async::<_, u64>(__fidius_Sleeper::METHOD_NAP, &(300u64,)),
        );
        assert_eq!(out.unwrap(), 300);
        assert!(took >= Duration::from_millis(300), "{took:?}");
        println!("Python call: {took:?}, {ticks} ticks on the runtime thread");
        assert!(
            ticks >= 20,
            "the runtime thread ran the call: {ticks} ticks"
        );
        let name: String = handle
            .call_method(__fidius_Sleeper::METHOD_NAME, &())
            .unwrap();
        assert_eq!(name, "sleeper");
    }

    #[test]
    fn an_async_def_method_is_refused_at_load() {
        let (handle, _tmp) = load(
            "sleeper_async_t0215",
            "import asyncio\n\nasync def nap(ms):\n    await asyncio.sleep(ms / 1000)\n    \
             return ms\n\ndef name():\n    return 'sleeper'\n",
        );
        let msg = match handle {
            Err(e) => e.to_string(),
            Ok(_) => panic!("an async def method must be refused"),
        };
        assert!(msg.contains("'nap'") && msg.contains("async def"), "{msg}");
    }

    #[test]
    fn a_sync_def_that_returns_an_awaitable_is_not_refused() {
        // `name` is declared `def`: the check reads the declaration and never
        // calls the method.
        let (handle, _tmp) = load(
            "sleeper_awaitable_t0215",
            "import asyncio\n\ndef nap(ms):\n    return ms\n\n\
             def name():\n    return asyncio.sleep(0)\n",
        );
        handle.expect("a sync def that returns an awaitable loads");
    }
}
