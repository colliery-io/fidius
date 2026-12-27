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
//! Optional methods of WASM plugins through the generated typed client
//! (FIDIUS-T-0227): a component that has one can be called, and a component
//! from before it was added still loads and gives `NotImplemented`.
//!
//! Runs only with `--features wasm` and requires the `wasm32-wasip2` target.

#![cfg(feature = "wasm")]

use std::path::{Path, PathBuf};
use std::process::Command;

use fidius_host::{CallError, PluginHost};
use test_plugin_smoke::__fidius_Speaker::Speaker_WASM_DESCRIPTOR;
use test_plugin_smoke::SpeakerClient;

/// Build the fixture with `feature`, or with none for the older interface. Each
/// has its own target directory, so tests at the same time do not share an
/// output file.
fn component(feature: Option<&str>) -> Vec<u8> {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/wasm-fixtures/macro-optional");
    let target = fixture.join("target").join(feature.unwrap_or("v1"));
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--target", "wasm32-wasip2", "--release"])
        .arg("--target-dir")
        .arg(&target)
        .current_dir(&fixture);
    if let Some(feature) = feature {
        cmd.args(["--features", feature]);
    }
    let status = cmd
        .status()
        .expect("run `cargo build --target wasm32-wasip2`");
    assert!(status.success(), "macro-optional wasm build failed");
    std::fs::read(target.join("wasm32-wasip2/release/macro_optional.wasm")).unwrap()
}

fn load(root: &Path, feature: Option<&str>) -> SpeakerClient {
    let dir = root.join("speaker");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        "[package]\nname = \"speaker\"\nversion = \"0.1.0\"\ninterface = \"speaker\"\n\
         interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\n\n\
         [wasm]\ncomponent = \"speaker.wasm\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("speaker.wasm"), component(feature)).unwrap();
    let handle = PluginHost::builder()
        .search_path(root)
        .build()
        .unwrap()
        .load_wasm("speaker", &Speaker_WASM_DESCRIPTOR)
        .unwrap();
    SpeakerClient::from_handle(handle).unwrap()
}

fn text(s: &str) -> String {
    s.to_string()
}

#[test]
fn a_component_with_the_optional_methods_can_be_called() {
    let tmp = tempfile::TempDir::new().unwrap();
    let client = load(tmp.path(), Some("optional"));

    assert_eq!(client.handle().info().capabilities, 0b11);
    assert_eq!(client.whisper(&text("Hey")).unwrap(), "hey");
    assert_eq!(client.repeat(&text("ab"), &3).unwrap(), "ababab");
    assert_eq!(client.name().unwrap(), "wasm-speaker");
}

#[test]
fn a_component_without_the_optional_methods_loads() {
    let tmp = tempfile::TempDir::new().unwrap();
    let client = load(tmp.path(), None);

    assert_eq!(client.handle().info().capabilities, 0);
    assert_eq!(client.say(&text("Hey")).unwrap(), "Hey");
    assert_eq!(client.name().unwrap(), "wasm-speaker-v1");
    assert!(matches!(
        client.whisper(&text("Hey")),
        Err(CallError::NotImplemented { bit: 0 })
    ));
    assert!(matches!(
        client.repeat(&text("a"), &1),
        Err(CallError::NotImplemented { bit: 1 })
    ));
    // A call by index, with no check of the capability, is a clean error too.
    let raw: Result<String, _> = client.handle().call_method(3, &("a", 1));
    assert!(matches!(raw, Err(CallError::NotImplemented { bit: 1 })));
}

/// The plugin is built against the interface that has the method, and leaves it
/// out (FIDIUS-T-0240).
#[test]
fn a_component_can_leave_out_an_optional_method() {
    let tmp = tempfile::TempDir::new().unwrap();
    let client = load(tmp.path(), Some("partial"));

    assert_eq!(client.handle().info().capabilities, 0b10);
    assert_eq!(client.say(&text("Hey")).unwrap(), "Hey");
    assert_eq!(client.name().unwrap(), "wasm-speaker-partial");
    assert_eq!(client.repeat(&text("ab"), &2).unwrap(), "abab");
    assert!(matches!(
        client.whisper(&text("Hey")),
        Err(CallError::NotImplemented { bit: 0 })
    ));
}

#[cfg(feature = "async")]
#[tokio::test]
async fn the_async_client_calls_optional_methods() {
    let tmp = tempfile::TempDir::new().unwrap();
    let client = load(tmp.path(), Some("optional"));
    assert_eq!(client.whisper_async(&text("Hey")).await.unwrap(), "hey");
    assert_eq!(client.repeat_async(&text("a"), &2).await.unwrap(), "aa");

    let old = tempfile::TempDir::new().unwrap();
    let client = load(old.path(), None);
    assert!(matches!(
        client.repeat_async(&text("a"), &1).await,
        Err(CallError::NotImplemented { bit: 1 })
    ));
}
