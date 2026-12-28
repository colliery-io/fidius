// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//! Host composition: load a plugin from a built library, and call it through
//! the typed client.
//!
//! The plugin is `BasicCalculator` in `tests/test-plugin-smoke`. That crate also
//! holds the interface; its `host` feature gives `CalculatorClient`. The example
//! builds the library with cargo, into `target/example-load-a-library`.
//!
//! Run: `cargo run -p fidius-examples --example 10_load_a_library`

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The code between the two markers is in the docs, in "How to: write a host
/// application". The test `docs_snippets` checks that they are the same.
fn load_and_call(plugins: &Path) -> Result<i64, Box<dyn Error>> {
    // docs: begin
    use fidius::{PluginHandle, PluginHost};
    use test_plugin_smoke::CalculatorClient; // the interface crate, feature `host`

    let host = PluginHost::builder()
        .search_path(plugins) // the folder of the built libraries
        .build()?;

    // The name is the type that has `#[plugin_impl]`, not the crate or the file.
    let plugin = host.load("BasicCalculator")?;
    let handle = PluginHandle::from_loaded(plugin)?;

    let client = CalculatorClient::from_handle(handle)?;
    let sum = client.add_direct(&3, &7)?;
    // docs: end
    Ok(sum)
}

/// Build the plugin library with the cargo that runs this example.
fn build_plugin() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let target = root.join("target/example-load-a-library");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "--manifest-path"])
        .arg(root.join("tests/test-plugin-smoke/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .expect("run cargo build for tests/test-plugin-smoke");
    assert!(status.success(), "the build of the plugin failed");
    target.join("debug")
}

fn main() -> Result<(), Box<dyn Error>> {
    let sum = load_and_call(&build_plugin())?;
    println!("3 + 7 = {sum}");
    assert_eq!(sum, 10);
    Ok(())
}
