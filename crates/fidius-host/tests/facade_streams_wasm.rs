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
//! A WASM plugin that depends on the `fidius` facade only can have a method with
//! a stream argument (FIDIUS-T-0241).

#![cfg(all(feature = "wasm", feature = "streaming"))]
#![allow(unexpected_cfgs)]

use std::path::PathBuf;
use std::process::Command;

use fidius_core::{from_value, Stream};
use fidius_host::PluginHost;
use futures::StreamExt;

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Numbers: Send + Sync {
    fn sum(&self, input: Stream<u64>) -> u64;
    fn double(&self, input: Stream<u64>) -> Stream<u64>;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_facade_plugin_takes_a_stream() {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/wasm-fixtures/facade-streams");
    let status = Command::new("cargo")
        .args(["build", "--target", "wasm32-wasip2", "--release"])
        .current_dir(&fixture)
        .status()
        .expect("run `cargo build --target wasm32-wasip2`");
    assert!(status.success(), "facade-streams wasm build failed");

    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("numbers");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        "[package]\nname = \"numbers\"\nversion = \"0.1.0\"\ninterface = \"numbers\"\n\
         interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\n\n\
         [wasm]\ncomponent = \"numbers.wasm\"\n",
    )
    .unwrap();
    let built = fixture.join("target/wasm32-wasip2/release/facade_streams.wasm");
    std::fs::copy(built, dir.join("numbers.wasm")).unwrap();
    let handle = PluginHost::builder()
        .search_path(tmp.path())
        .build()
        .unwrap()
        .load_wasm("numbers", &__fidius_Numbers::Numbers_WASM_DESCRIPTOR)
        .unwrap();

    use __fidius_Numbers::{METHOD_DOUBLE, METHOD_SUM};
    let sum: u64 = handle
        .call_client_streaming(METHOD_SUM, vec![1u64, 2, 3], &())
        .unwrap();
    assert_eq!(sum, 6);

    let mut doubled = handle
        .call_bidi_streaming::<u64, (), u64>(METHOD_DOUBLE, vec![1, 2, 3], &())
        .await
        .unwrap();
    let mut got = Vec::new();
    while let Some(item) = doubled.next().await {
        got.push(from_value::<u64>(item.unwrap()).unwrap());
    }
    assert_eq!(got, [2, 4, 6]);
}
