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

//! `PluginHost::load_path` for WASM packages (FIDIUS-T-0228): config, grants,
//! egress and host functions.

#![cfg(feature = "wasm")]
#![allow(unexpected_cfgs)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use fidius_host::{
    EgressDenied, EgressPolicy, HostFunctions, LoadError, LoadOptions, PluginHandle, PluginHost,
    PluginInterface, PluginRuntimeKind,
};
use serde::Serialize;

// The same signatures as the fixtures.
#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait ConfiguredFs: Send + Sync {
    fn read_file(&self, path: String) -> String;
}

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Hooked: Send + Sync {
    fn from_configure(&self) -> String;
}

#[fidius_macro::host_interface(version = 1, crate = "fidius_core")]
pub trait ValueHost: Send + Sync {
    fn get_value(&self, key: String) -> String;
}

fn fs_interface() -> PluginInterface {
    PluginInterface::new(
        &__fidius_ConfiguredFs::ConfiguredFs_LAYOUT,
        &__fidius_ConfiguredFs::ConfiguredFs_PYTHON_DESCRIPTOR,
        &__fidius_ConfiguredFs::ConfiguredFs_WASM_DESCRIPTOR,
    )
}

fn hooked_interface() -> PluginInterface {
    PluginInterface::new(
        &__fidius_Hooked::Hooked_LAYOUT,
        &__fidius_Hooked::Hooked_PYTHON_DESCRIPTOR,
        &__fidius_Hooked::Hooked_WASM_DESCRIPTOR,
    )
}

fn build(fixture: &str) -> Vec<u8> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/wasm-fixtures")
        .join(fixture);
    let status = Command::new("cargo")
        .args(["build", "--target", "wasm32-wasip2", "--release"])
        .current_dir(&dir)
        .status()
        .expect("cargo build --target wasm32-wasip2");
    assert!(status.success(), "{fixture} wasm build failed");
    let name = fixture.replace('-', "_");
    std::fs::read(dir.join(format!("target/wasm32-wasip2/release/{name}.wasm"))).unwrap()
}

fn fs_component() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| build("macro-configured-fs"))
}

fn hooked_component() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| build("configured-hostcall"))
}

fn stage(component: &[u8], capabilities: &[String]) -> tempfile::TempDir {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("plugin.wasm"), component).unwrap();
    std::fs::write(
        tmp.path().join("package.toml"),
        format!(
            "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\ninterface = \"x\"\n\
             interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\n\n\
             [wasm]\ncomponent = \"plugin.wasm\"\ncapabilities = {capabilities:?}\n"
        ),
    )
    .unwrap();
    tmp
}

fn load(
    dir: &Path,
    interface: PluginInterface,
    options: LoadOptions,
) -> Result<PluginHandle, LoadError> {
    PluginHost::builder()
        .build()
        .unwrap()
        .load_path(dir, None, &interface, options)
}

fn err(result: Result<PluginHandle, LoadError>) -> LoadError {
    match result {
        Ok(_) => panic!("the load must fail"),
        Err(e) => e,
    }
}

#[derive(Serialize)]
struct Cfg {
    suffix: String,
}

fn fs_options() -> LoadOptions {
    LoadOptions::new().config(&Cfg { suffix: "!".into() })
}

/// A folder with a file, the grant that lets a plugin read it, and its path.
fn data() -> (tempfile::TempDir, String, String) {
    let dir = tempfile::TempDir::new().unwrap();
    let file = dir.path().join("seed.txt");
    std::fs::write(&file, "body").unwrap();
    let grant = format!("fs:ro:{}", dir.path().display());
    (dir, grant, file.display().to_string())
}

/// What the plugin reads: "body!" with the grant, "!" without.
fn read(handle: &PluginHandle, file: &str) -> String {
    handle.call_method(0, &(file.to_string(),)).unwrap()
}

#[test]
fn without_the_option_the_manifest_applies() {
    let (_data, grant, file) = data();
    let pkg = stage(fs_component(), &[grant]);
    let handle = load(pkg.path(), fs_interface(), fs_options()).unwrap();
    assert_eq!(handle.info().runtime, PluginRuntimeKind::Wasm);
    assert_eq!(read(&handle, &file), "body!");

    let pkg = stage(fs_component(), &[]);
    let handle = load(pkg.path(), fs_interface(), fs_options()).unwrap();
    assert_eq!(read(&handle, &file), "!");
}

#[test]
fn grants_replace_the_manifest() {
    let (_data, grant, file) = data();
    let (_other_data, other_grant, other_file) = data();
    let pkg = stage(fs_component(), &[other_grant]);
    let options = fs_options().grants([grant]);
    let handle = load(pkg.path(), fs_interface(), options).unwrap();
    assert_eq!(read(&handle, &file), "body!");
    assert_eq!(read(&handle, &other_file), "!", "not merged");
}

#[test]
fn an_empty_list_grants_nothing() {
    let (_data, grant, file) = data();
    let pkg = stage(fs_component(), &[grant]);
    let options = fs_options().grants(Vec::<String>::new());
    let handle = load(pkg.path(), fs_interface(), options).unwrap();
    assert_eq!(read(&handle, &file), "!");
}

/// The refused forms of FIDIUS-A-0008 and FIDIUS-A-0009, and an unknown one.
#[test]
fn coarse_and_empty_grants_are_refused() {
    let pkg = stage(fs_component(), &[]);
    for grant in [
        "fs",
        "filesystem",
        "fs:ro:",
        "fs:rw:",
        "env",
        "env:",
        "no-such-capability",
    ] {
        let e = err(load(
            pkg.path(),
            fs_interface(),
            fs_options().grants([grant]),
        ));
        assert!(matches!(e, LoadError::WasmLoad(_)), "{grant}: {e}");
    }
}

/// The files that load are in the package, whatever its manifest says.
#[test]
fn a_file_outside_the_package_is_refused() {
    let outside = tempfile::TempDir::new().unwrap();
    let file = outside.path().join("other.wasm");
    std::fs::write(&file, fs_component()).unwrap();
    let absolute = file.display().to_string();
    let refused = |pkg: &tempfile::TempDir| {
        let e = err(load(pkg.path(), fs_interface(), fs_options()));
        assert!(e.to_string().contains("outside the package"), "{e}");
    };
    let with_manifest = |from: &str, to: &str| {
        let pkg = stage(fs_component(), &[]);
        let manifest = pkg.path().join("package.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text.replace(from, to)).unwrap();
        pkg
    };
    refused(&with_manifest("plugin.wasm", &absolute));
    let component = "component = \"plugin.wasm\"";
    let precompiled = format!("{component}\nprecompiled = {absolute:?}");
    refused(&with_manifest(component, &precompiled));
    #[cfg(unix)]
    {
        // The `.cwasm` that the host finds on its own, as a link.
        let pkg = stage(fs_component(), &[]);
        std::os::unix::fs::symlink(&file, pkg.path().join("plugin.cwasm")).unwrap();
        refused(&pkg);
    }
}

#[test]
fn a_wrong_hash_fails_with_the_hash_error() {
    // The name of `ConfiguredFs`, with a different method.
    #[allow(dead_code)]
    mod changed {
        #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
        pub trait ConfiguredFs: Send + Sync {
            fn read_file(&self, path: String, limit: u32) -> String;
        }
    }
    use changed::__fidius_ConfiguredFs as c;
    let pkg = stage(fs_component(), &[]);
    let interface = PluginInterface::new(
        &c::ConfiguredFs_LAYOUT,
        &c::ConfiguredFs_PYTHON_DESCRIPTOR,
        &c::ConfiguredFs_WASM_DESCRIPTOR,
    );
    let e = err(load(pkg.path(), interface, fs_options()));
    assert!(matches!(e, LoadError::InterfaceHashMismatch { .. }), "{e}");
}

struct Values;
impl ValueHost for Values {
    fn get_value(&self, key: String) -> String {
        format!("value-of-{key}")
    }
}

fn functions() -> HostFunctions {
    let table = __fidius_host_ValueHost::__fidius_build_host_table(Arc::new(Values));
    // SAFETY: the generated table lives for the process.
    unsafe { HostFunctions::from_table(table) }
}

#[test]
fn host_functions_are_bound_before_configure() {
    let pkg = stage(hooked_component(), &[]);
    let options = LoadOptions::new().config(&"key").bind(functions());
    let handle = load(pkg.path(), hooked_interface(), options).unwrap();
    let seen: String = handle.call_method(0, &()).unwrap();
    assert_eq!(seen, "value-of-key");

    // Without them, `configure` runs and sees none.
    let options = LoadOptions::new().config(&"key");
    let handle = load(pkg.path(), hooked_interface(), options).unwrap();
    let seen: String = handle.call_method(0, &()).unwrap();
    assert!(seen.contains("NotBound"), "{seen}");
}

/// Records which policy a request reached.
struct Record(&'static str, Arc<Mutex<Vec<&'static str>>>);
impl EgressPolicy for Record {
    fn authorize(&self, _: &mut http::request::Parts) -> Result<(), EgressDenied> {
        self.1.lock().unwrap().push(self.0);
        Err(EgressDenied::new("test"))
    }
}

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Fetcher: Send + Sync {
    fn fetch(&self, url: String) -> String;
    fn fetch_timeout(&self, url: String) -> String;
}

#[test]
fn the_egress_option_replaces_the_policy_of_the_host() {
    let pkg = stage(&build("macro-fetcher"), &["http".to_string()]);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let host = PluginHost::builder()
        .egress(Record("host", seen.clone()))
        .build()
        .unwrap();
    let interface = PluginInterface::new(
        &__fidius_Fetcher::Fetcher_LAYOUT,
        &__fidius_Fetcher::Fetcher_PYTHON_DESCRIPTOR,
        &__fidius_Fetcher::Fetcher_WASM_DESCRIPTOR,
    );
    for options in [
        LoadOptions::new(),
        LoadOptions::new().egress(Record("option", seen.clone())),
    ] {
        let handle = host
            .load_path(pkg.path(), None, &interface, options)
            .unwrap();
        let _ = handle.call_method::<_, String>(0, &("http://192.0.2.1/".to_string(),));
    }
    assert_eq!(*seen.lock().unwrap(), ["host", "option"]);
}
