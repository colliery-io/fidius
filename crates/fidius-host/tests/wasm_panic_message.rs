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

//! The message of a panic in a WASM plugin reaches the host (FIDIUS-T-0251), for
//! each kind of call, and needs no grant.

#![cfg(all(feature = "wasm", feature = "streaming", feature = "async"))]
#![allow(unexpected_cfgs)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use fidius_host::{CallError, LoadError, PluginHandle, PluginHost};
use futures::StreamExt;

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Panics: Send + Sync {
    fn call(&self, message: String) -> String;
    #[wire(raw)]
    fn raw(&self, message: Vec<u8>) -> Vec<u8>;
    fn stream(&self, message: String) -> fidius_core::Stream<u64>;
    fn write(&self, text: String) -> String;
}

const CALL: usize = 0;
const RAW: usize = 1;
const STREAM: usize = 2;
const WRITE: usize = 3;

fn component() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/wasm-fixtures/macro-panics");
        let status = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--release"])
            .current_dir(&fixture)
            .status()
            .expect("cargo build --target wasm32-wasip2");
        assert!(status.success(), "macro-panics wasm build failed");
        std::fs::read(fixture.join("target/wasm32-wasip2/release/macro_panics.wasm")).unwrap()
    })
}

fn load_with(root: &Path, grants: &str, config: &str) -> Result<PluginHandle, LoadError> {
    let dir = root.join("panics");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.wasm"), component()).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        format!(
            "[package]\nname = \"panics\"\nversion = \"0.1.0\"\ninterface = \"panics\"\n\
             interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\n\n\
             [wasm]\ncomponent = \"plugin.wasm\"\ncapabilities = [{grants}]\n"
        ),
    )
    .unwrap();
    PluginHost::builder()
        .search_path(root)
        .build()
        .unwrap()
        .load_wasm_configured("panics", &__fidius_Panics::Panics_WASM_DESCRIPTOR, &config)
}

fn load(root: &Path) -> PluginHandle {
    load_with(root, "", "").unwrap()
}

fn assert_has(error: &CallError, message: &str) {
    assert!(matches!(error, CallError::Backend { .. }), "{error:?}");
    assert!(error.to_string().contains(message), "{error}");
}

#[test]
fn a_call_and_a_raw_call() {
    let tmp = tempfile::TempDir::new().unwrap();
    let handle = load(tmp.path());
    let error = handle
        .call_method::<_, String>(CALL, &("typed text",))
        .unwrap_err();
    assert_has(&error, "typed text");

    let handle = load(tmp.path());
    let error = handle.call_method_raw(RAW, b"raw text").unwrap_err();
    assert_has(&error, "raw text");
}

#[tokio::test]
async fn an_async_call() {
    let tmp = tempfile::TempDir::new().unwrap();
    let error = load(tmp.path())
        .call_method_async::<_, String>(CALL, &("async text",))
        .await
        .unwrap_err();
    assert_has(&error, "async text");
}

#[tokio::test]
async fn a_stream() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut stream = load(tmp.path())
        .call_streaming::<_, u64>(STREAM, &("stream text",))
        .await
        .unwrap();
    assert!(stream.next().await.unwrap().is_ok());
    let error = stream.next().await.unwrap().unwrap_err();
    assert_has(&error, "stream text");
    assert!(stream.next().await.is_none());
}

#[test]
fn a_configure() {
    let tmp = tempfile::TempDir::new().unwrap();
    let error = load_with(tmp.path(), "", "config text").err().unwrap();
    assert!(error.to_string().contains("config text"), "{error}");
}

/// The instance of a configured plugin stays for the next call.
#[test]
fn the_error_has_no_text_of_an_earlier_call() {
    let tmp = tempfile::TempDir::new().unwrap();
    let handle = load(tmp.path());
    let written: String = handle.call_method(WRITE, &("earlier text",)).unwrap();
    assert_eq!(written, "written");
    let error = handle
        .call_method::<_, String>(CALL, &("later text",))
        .unwrap_err();
    assert_has(&error, "later text");
    assert!(!error.to_string().contains("earlier text"), "{error}");
}

/// More than the host keeps, and more than one permit of the stream.
#[test]
fn a_plugin_can_write_much_text() {
    let tmp = tempfile::TempDir::new().unwrap();
    let text = "x".repeat(300_000);
    let written: String = load(tmp.path()).call_method(WRITE, &(text,)).unwrap();
    assert_eq!(written, "written");
}

const GRANTS: &str = "FIDIUS_TEST_GRANTS";

/// Runs in the process that `only_a_grant_...` starts. Alone, it does nothing.
#[test]
fn child_that_writes() {
    let Ok(grants) = std::env::var(GRANTS) else {
        return;
    };
    let tmp = tempfile::TempDir::new().unwrap();
    let handle = load_with(tmp.path(), &grants, "").unwrap();
    let _: String = handle.call_method(WRITE, &("text of the guest",)).unwrap();
    let _ = handle.call_method::<_, String>(CALL, &("panic of the guest",));
}

#[test]
fn only_a_grant_writes_to_the_stderr_of_the_host() {
    for (grants, writes) in [("", false), ("\"stderr\"", true)] {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_that_writes", "--nocapture"])
            .env(GRANTS, grants)
            .output()
            .unwrap();
        assert!(child.status.success());
        let stderr = String::from_utf8_lossy(&child.stderr);
        for text in ["text of the guest", "panic of the guest"] {
            assert_eq!(stderr.contains(text), writes, "{grants}: {stderr}");
        }
    }
}
