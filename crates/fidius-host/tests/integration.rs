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

//! Integration test: load the test-plugin-smoke cdylib via fidius-host API.
//!
//! Exercises the generated `CalculatorClient` typed proxy for method-call
//! tests and the raw `PluginHandle::call_method` path for out-of-bounds /
//! capability / info assertions where the Client abstracts them away.

use std::path::{Path, PathBuf};

use fidius_host::{LoadError, PluginHandle, PluginHost, PluginInfo};
use fidius_test::dylib_fixture;
use test_plugin_smoke::{
    AddInput, AddOutput, ArenaEchoClient, BytePipeClient, CalculatorClient, MulInput, MulOutput,
};

fn plugin_source_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-smoke")
}

/// Directory containing the cached-built test plugin cdylib.
fn plugin_dir() -> &'static Path {
    // Process-wide cache: first call builds, subsequent calls return the
    // same path without re-invoking cargo. We leak a PathBuf to get a
    // &'static borrow for tests that want one.
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        dylib_fixture(plugin_source_dir())
            .build()
            .dir()
            .to_path_buf()
    })
}

/// Build a client from the built+loaded plugin. Used by most method-call tests.
fn client() -> CalculatorClient {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("BasicCalculator").unwrap();
    let handle = PluginHandle::from_loaded(loaded).unwrap();
    CalculatorClient::from_handle(handle).unwrap()
}

#[test]
fn discover_finds_plugin() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let plugins: Vec<PluginInfo> = host.discover().unwrap();
    let names: Vec<&str> = plugins.iter().map(|p| p.name.as_str()).collect();
    assert!(
        names.contains(&"BasicCalculator"),
        "expected BasicCalculator in {:?}",
        names
    );
}

#[test]
fn load_plugin_by_name() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("BasicCalculator").unwrap();
    assert_eq!(loaded.info.name, "BasicCalculator");
    assert_eq!(loaded.info.interface_name, "Calculator");
}

#[test]
fn call_add_method_via_client() {
    let client = client();
    let output = client.add(&AddInput { a: 3, b: 7 }).unwrap();
    assert_eq!(output, AddOutput { result: 10 });
}

#[test]
fn call_multiply_method_via_client() {
    let client = client();
    // multiply is the optional method — Client checks capability internally
    let output = client.multiply(&MulInput { a: 4, b: 5 }).unwrap();
    assert_eq!(output, MulOutput { result: 20 });
}

#[test]
fn call_multi_arg_add_direct_via_client() {
    let client = client();
    let output = client.add_direct(&100i64, &200i64).unwrap();
    assert_eq!(output, 300);
}

#[test]
fn call_zero_arg_version_via_client() {
    let client = client();
    let output = client.version().unwrap();
    assert_eq!(output, "1.0.0");
}

#[test]
fn plugin_info_is_correct() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("BasicCalculator").unwrap();
    let handle = PluginHandle::from_loaded(loaded).unwrap();

    assert_eq!(handle.info().interface_name, "Calculator");
    assert_eq!(handle.info().name, "BasicCalculator");
    assert_eq!(handle.info().interface_version, 1);
    assert_eq!(
        handle.info().buffer_strategy,
        fidius_core::descriptor::BufferStrategyKind::PluginAllocated
    );
}

#[test]
fn load_nonexistent_plugin_returns_not_found() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let result = host.load("DoesNotExist");
    assert!(matches!(result, Err(LoadError::PluginNotFound { .. })));
}

#[test]
fn out_of_bounds_vtable_index_returns_error() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("BasicCalculator").unwrap();
    let handle = PluginHandle::from_loaded(loaded).unwrap();

    #[derive(serde::Serialize)]
    struct Dummy;

    // Index 99 is way past the vtable — should return InvalidMethodIndex
    let result = handle.call_method::<Dummy, String>(99, &Dummy);
    assert!(
        matches!(
            result,
            Err(fidius_host::CallError::InvalidMethodIndex { index: 99, .. })
        ),
        "expected InvalidMethodIndex for OOB index, got {:?}",
        result
    );
}

#[test]
fn raw_wire_method_round_trips() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("ReverseBytes").unwrap();
    assert_eq!(loaded.info.interface_name, "BytePipe");

    let handle = PluginHandle::from_loaded(loaded).unwrap();
    let client = BytePipeClient::from_handle(handle).unwrap();

    // Raw method: the Vec<u8> argument and Vec<u8> return both bypass bincode.
    let payload = b"abcdef".to_vec();
    let reversed = client.reverse(&payload).unwrap();
    assert_eq!(reversed, b"fedcba".to_vec());

    // Sibling typed method on the same trait still works (mixed mode).
    let name = client.name().unwrap();
    assert_eq!(name, "reverse-bytes");
}

#[test]
fn raw_wire_method_handles_large_payload() {
    // Confirm raw mode happily moves multi-megabyte payloads end-to-end.
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();
    let loaded = host.load("ReverseBytes").unwrap();
    let handle = PluginHandle::from_loaded(loaded).unwrap();
    let client = BytePipeClient::from_handle(handle).unwrap();

    let payload: Vec<u8> = (0..(2 * 1024 * 1024u32))
        .map(|i| (i & 0xFF) as u8)
        .collect();
    let result = client.reverse(&payload).unwrap();
    assert_eq!(result.len(), payload.len());
    assert_eq!(result.first(), payload.last());
    assert_eq!(result.last(), payload.first());
}

#[test]
fn arena_plugin_loads_and_round_trips() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("ArenaEchoer").unwrap();
    assert_eq!(loaded.info.interface_name, "ArenaEcho");
    // Arena strategy has no free_buffer (host writes into its own arena).
    assert!(loaded.free_buffer.is_none());

    let handle = PluginHandle::from_loaded(loaded).unwrap();
    let client = ArenaEchoClient::from_handle(handle).unwrap();

    let out = client.echo(&"hello".to_string()).unwrap();
    assert_eq!(out, "arena-echo: hello");
}

#[test]
fn arena_plugin_grows_buffer_on_too_small_retry() {
    // Force the retry path by invoking the Arena plugin with an input that
    // produces an output larger than the initial arena. We can't directly
    // shrink the initial arena here (DEFAULT_ARENA_CAPACITY is 4KB and the
    // pool reuses previous buffers), so we construct an input that forces
    // the output past any reasonable initial size.
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("ArenaEchoer").unwrap();
    let handle = PluginHandle::from_loaded(loaded).unwrap();
    let client = ArenaEchoClient::from_handle(handle).unwrap();

    // 10 KB of 'a' — wraps to "arena-echo: aaaa..." which exceeds the
    // 4KB default. The host should grow the arena and retry, returning
    // the full output.
    let big_input = "a".repeat(10_000);
    let out = client.echo(&big_input).unwrap();
    assert_eq!(out.len(), "arena-echo: ".len() + big_input.len());
    assert!(out.starts_with("arena-echo: aaa"));
}

#[test]
fn trait_and_method_metadata_readable_through_handle() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("BasicCalculator").unwrap();
    let method_count = loaded.method_count;
    // The same without an instance (FIDIUS-T-0242).
    assert_eq!(
        loaded.trait_metadata(),
        vec![("kind", "calculator"), ("stability", "stable")],
    );
    assert_eq!(loaded.method_metadata(0), vec![("effect", "pure")]);
    assert!(loaded.method_metadata(method_count).is_empty());
    let handle = PluginHandle::from_loaded(loaded).unwrap();

    let trait_meta = handle.trait_metadata();
    assert_eq!(
        trait_meta,
        vec![("kind", "calculator"), ("stability", "stable")],
    );

    // add (index 0), add_direct (index 1), multiply (index 3) have effect=pure;
    // version (index 2) has no metadata.
    assert_eq!(handle.method_metadata(0), vec![("effect", "pure")]);
    assert_eq!(handle.method_metadata(1), vec![("effect", "pure")]);
    assert_eq!(handle.method_metadata(2), Vec::<(&str, &str)>::new());
    assert_eq!(handle.method_metadata(3), vec![("effect", "pure")]);

    // Out-of-range index returns empty vec, not panic.
    assert!(handle.method_metadata(method_count).is_empty());
    assert!(handle.method_metadata(999).is_empty());
}

#[test]
fn has_capability_returns_false_for_high_bits() {
    let host = PluginHost::builder()
        .search_path(plugin_dir())
        .build()
        .unwrap();

    let loaded = host.load("BasicCalculator").unwrap();
    let handle = PluginHandle::from_loaded(loaded).unwrap();

    // Bit 63 should return false, not panic
    assert!(!handle.has_capability(63));
    // Bit 64+ should also return false (was a panic before)
    assert!(!handle.has_capability(64));
    assert!(!handle.has_capability(100));
}

/// Routing reserves the WASM seat (FIDIUS-I-0021 Phase 1): a `runtime = "wasm"`
/// package is surfaced by discovery with `PluginRuntimeKind::Wasm`, not silently
/// mistaken for a Rust package. The loader lands in Phase 2.
#[test]
fn discover_surfaces_wasm_package_with_wasm_runtime() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().join("wasm-thing");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        r#"
[package]
name = "wasm-thing"
version = "0.1.0"
interface = "thinger"
interface_version = 2
runtime = "wasm"

[metadata]
category = "test"

[wasm]
component = "thing.wasm"
"#,
    )
    .unwrap();
    // Minimal wasm preamble bytes — discovery only reads the manifest.
    std::fs::write(dir.join("thing.wasm"), b"\0asm\x01\0\0\0").unwrap();

    let host = PluginHost::builder()
        .search_path(tmp.path())
        .build()
        .unwrap();
    let infos = host.discover().unwrap();

    let w = infos
        .iter()
        .find(|i| i.name == "wasm-thing")
        .expect("wasm package should be surfaced by discovery");
    assert!(matches!(w.runtime, fidius_host::PluginRuntimeKind::Wasm));
    assert!(w.is_wasm());
    assert_eq!(w.interface_name, "thinger");
    assert_eq!(w.interface_version, 2);
}
