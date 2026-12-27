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
//! A WASM plugin with a user type leaves out an optional method (FIDIUS-T-0240).
//! Its WIT comes from `fidius_build::emit_wit`, not from the macro.

#![cfg(feature = "wasm")]
#![allow(unexpected_cfgs)]

use std::path::PathBuf;
use std::process::Command;

use fidius_host::{CallError, PluginHost};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Size {
    width: u32,
    height: u32,
}

#[derive(Serialize, Deserialize)]
pub struct Factor {
    by: u32,
}

#[fidius_macro::plugin_interface(version = 2, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Painter: Send + Sync {
    fn area(&self, size: Size) -> u32;
    #[optional(since = 2)]
    fn scale(&self, size: Size, factor: Factor) -> Size;
    #[optional(since = 2)]
    fn label(&self, size: Size) -> String;
}

#[test]
fn a_component_with_a_record_can_leave_out_an_optional_method() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/wasm-fixtures/optional-records");
    let status = Command::new("cargo")
        .args(["build", "--target", "wasm32-wasip2", "--release"])
        .current_dir(&fixture)
        .status()
        .expect("run `cargo build --target wasm32-wasip2`");
    assert!(status.success(), "optional-records wasm build failed");

    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("painter");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        "[package]\nname = \"painter\"\nversion = \"0.1.0\"\ninterface = \"painter\"\n\
         interface_version = 2\nruntime = \"wasm\"\n\n[metadata]\n\n\
         [wasm]\ncomponent = \"painter.wasm\"\n",
    )
    .unwrap();
    let built = fixture.join("target/wasm32-wasip2/release/optional_records.wasm");
    std::fs::copy(built, dir.join("painter.wasm")).unwrap();
    let handle = PluginHost::builder()
        .search_path(tmp.path())
        .build()
        .unwrap()
        .load_wasm("painter", &__fidius_Painter::Painter_WASM_DESCRIPTOR)
        .unwrap();

    use __fidius_Painter::{METHOD_AREA, METHOD_LABEL, METHOD_SCALE};
    let size = || Size {
        width: 3,
        height: 4,
    };
    assert_eq!(handle.info().capabilities, 0b10);
    let area: u32 = handle.call_method(METHOD_AREA, &(size(),)).unwrap();
    assert_eq!(area, 12);
    let label: String = handle.call_method(METHOD_LABEL, &(size(),)).unwrap();
    assert_eq!(label, "3x4");
    let scaled: Result<Size, _> = handle.call_method(METHOD_SCALE, &(size(), Factor { by: 2 }));
    assert!(matches!(scaled, Err(CallError::NotImplemented { bit: 0 })));
}
