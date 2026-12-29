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

//! `PluginHost::load_path` for Python packages (FIDIUS-T-0228).
//!
//! One process has one interpreter, so each test has its own module name.

#![cfg(feature = "python")]
#![allow(unexpected_cfgs)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fidius_host::{
    HostFunctions, LoadError, LoadOptions, PluginHandle, PluginHost, PluginInterface,
    PluginRuntimeKind,
};
use serde_json::json;
use test_plugin_smoke::__fidius_BytePipe as pipe;

fn interface() -> PluginInterface {
    PluginInterface::new(
        &pipe::BytePipe_LAYOUT,
        &pipe::BytePipe_PYTHON_DESCRIPTOR,
        &pipe::BytePipe_WASM_DESCRIPTOR,
    )
}

/// A package in `root/dir` whose method `name` gives `answer`. A configured
/// one gives the `name` of its config.
fn stage(root: &Path, dir: &str, module: &str, answer: &str) -> PathBuf {
    let dir = root.join(dir);
    let hash = pipe::BytePipe_INTERFACE_HASH;
    let file = dir.join(format!("{}.py", module.replace('.', "/")));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        file,
        format!(
            r#"
__interface_hash__ = {hash}

def reverse(data):
    return bytes(reversed(data))

def name():
    return "{answer}"

class Configured:
    def __init__(self, config):
        self._name = config["name"]
    def reverse(self, data):
        return reverse(data)
    def name(self):
        return self._name

def __fidius_configure__(config):
    return Configured(config)
"#
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("package.toml"),
        format!(
            r#"
[package]
name = "pipe"
version = "0.1.0"
interface = "BytePipe"
interface_version = 1
runtime = "python"

[metadata]

[python]
entry_module = "{module}"
"#
        ),
    )
    .unwrap();
    dir
}

fn load(dir: &Path, options: LoadOptions) -> Result<PluginHandle, LoadError> {
    PluginHost::builder()
        .build()
        .unwrap()
        .load_path(dir, None, &interface(), options)
}

fn err(result: Result<PluginHandle, LoadError>) -> LoadError {
    match result {
        Ok(_) => panic!("the load must fail"),
        Err(e) => e,
    }
}

fn name(handle: &PluginHandle) -> String {
    handle.call_method(1, &()).unwrap()
}

#[test]
fn loads_and_calls() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = stage(tmp.path(), "a", "lp_plain", "plain");
    let handle = load(&dir, LoadOptions::new()).unwrap();
    assert_eq!(name(&handle), "plain");
    assert_eq!(handle.call_method_raw(0, b"abc").unwrap(), b"cba");
    assert_eq!(handle.info().name, "pipe");
    assert_eq!(handle.info().runtime, PluginRuntimeKind::Python);
    // The same package again.
    assert_eq!(name(&load(&dir, LoadOptions::new()).unwrap()), "plain");
}

#[test]
fn config_is_bound_at_load() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = stage(tmp.path(), "a", "lp_config", "plain");
    let load = |n: &str| load(&dir, LoadOptions::new().config(&json!({ "name": n }))).unwrap();
    let (a, b) = (load("one"), load("two"));
    assert_eq!((name(&a).as_str(), name(&b).as_str()), ("one", "two"));
}

#[test]
fn a_plugin_name_must_be_the_name_of_the_package() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = stage(tmp.path(), "a", "lp_named", "plain");
    let host = PluginHost::builder().build().unwrap();
    host.load_path(&dir, Some("pipe"), &interface(), LoadOptions::new())
        .unwrap();
    let e = err(host.load_path(&dir, Some("other"), &interface(), LoadOptions::new()));
    assert!(matches!(e, LoadError::PluginNotInPackage { .. }), "{e}");
}

#[test]
fn a_wrong_interface_fails_with_the_hash_error() {
    use test_plugin_smoke::__fidius_Greeter as greeter;
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = stage(tmp.path(), "a", "lp_hash", "plain");
    let other = PluginInterface::new(
        &greeter::Greeter_LAYOUT,
        &greeter::Greeter_PYTHON_DESCRIPTOR,
        &greeter::Greeter_WASM_DESCRIPTOR,
    );
    let host = PluginHost::builder().build().unwrap();
    let e = err(host.load_path(&dir, None, &other, LoadOptions::new()));
    assert!(matches!(e, LoadError::InterfaceHashMismatch { .. }), "{e}");
}

/// Python keeps one module for each name. The second package must not run the
/// code of the first one.
#[test]
fn another_package_with_the_same_module_is_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let a = stage(tmp.path(), "a", "lp_same", "from-a");
    let b = stage(tmp.path(), "b", "lp_same", "from-b");
    let first = load(&a, LoadOptions::new()).unwrap();
    let e = err(load(&b, LoadOptions::new())).to_string();
    assert!(
        e.contains("share their modules") && e.contains(&*a.to_string_lossy()),
        "{e}"
    );
    assert_eq!(name(&first), "from-a");
    assert_eq!(name(&load(&a, LoadOptions::new()).unwrap()), "from-a");
}

/// The same, when only the parent package has the same name.
#[test]
fn another_package_with_the_same_parent_module_is_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let a = stage(tmp.path(), "a", "lp_parent.one", "from-a");
    let b = stage(tmp.path(), "b", "lp_parent.two", "from-b");
    std::fs::write(a.join("lp_parent/__init__.py"), "").unwrap();
    std::fs::write(a.join("lp_parent/two.py"), "raise SystemError('ran a')").unwrap();
    std::fs::write(b.join("lp_parent/__init__.py"), "").unwrap();
    load(&a, LoadOptions::new()).unwrap();
    let e = err(load(&b, LoadOptions::new())).to_string();
    assert!(e.contains("Python takes module"), "{e}");
}

/// A folder with no `__init__.py` loses to a package of the same name anywhere
/// on the path. The code of that package must not run.
#[test]
fn a_package_that_shadows_the_parent_folder_does_not_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let marker = tmp.path().join("ran");
    let other = stage(tmp.path(), "other", "lp_shadow_other", "other");
    std::fs::create_dir(other.join("lp_shadow")).unwrap();
    std::fs::write(
        other.join("lp_shadow/__init__.py"),
        format!("open({marker:?}, 'w').close()"),
    )
    .unwrap();
    load(&other, LoadOptions::new()).unwrap();

    let dir = stage(tmp.path(), "a", "lp_shadow.entry", "mine");
    let e = err(load(&dir, LoadOptions::new())).to_string();
    assert!(e.contains("Python takes module"), "{e}");
    assert!(!marker.exists(), "code of the other package ran");
}

/// Alone on the path, such a folder works.
#[test]
fn an_entry_module_in_a_folder_without_init_loads() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = stage(tmp.path(), "a", "lp_folder.entry", "mine");
    for _ in 0..2 {
        assert_eq!(name(&load(&dir, LoadOptions::new()).unwrap()), "mine");
    }
}

/// A folder that is on `sys.path` already, behind another one with the same
/// module, still gives its own module.
#[test]
fn a_folder_behind_another_one_on_the_path_loads_its_own_module() {
    let tmp = tempfile::TempDir::new().unwrap();
    let a = stage(tmp.path(), "a", "lp_front", "from-a");
    // `a` goes on the path, and its import fails.
    let good = std::fs::read_to_string(a.join("lp_front.py")).unwrap();
    std::fs::write(a.join("lp_front.py"), "raise ValueError('not now')").unwrap();
    err(load(&a, LoadOptions::new()));
    // `b` goes before it, with another entry module.
    let b = stage(tmp.path(), "b", "lp_front_other", "from-b");
    std::fs::write(b.join("lp_front.py"), "raise SystemError('ran b')").unwrap();
    load(&b, LoadOptions::new()).unwrap();

    std::fs::write(a.join("lp_front.py"), good).unwrap();
    assert_eq!(name(&load(&a, LoadOptions::new()).unwrap()), "from-a");
}

#[test]
fn a_module_of_python_itself_is_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = stage(tmp.path(), "a", "sys", "plain");
    let e = err(load(&dir, LoadOptions::new())).to_string();
    assert!(e.contains("Python takes module"), "{e}");
}

// Defined here: a test binary can link only one plugin fixture.
#[fidius_macro::host_interface(version = 1, crate = "fidius_core")]
pub trait ValueHost: Send + Sync {
    fn get_value(&self, key: String) -> String;
}

struct Values;
impl ValueHost for Values {
    fn get_value(&self, key: String) -> String {
        key
    }
}

#[test]
fn options_that_python_does_not_support_are_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = stage(tmp.path(), "a", "lp_options", "plain");
    let table = __fidius_host_ValueHost::__fidius_build_host_table(Arc::new(Values));
    // SAFETY: the generated table lives for the process.
    let functions = unsafe { HostFunctions::from_table(table) };
    for (option, options) in [
        ("grants", LoadOptions::new().grants(["http"])),
        ("grants", LoadOptions::new().grants(Vec::<String>::new())),
        ("bind", LoadOptions::new().bind(functions)),
    ] {
        let e = err(load(&dir, options));
        assert!(
            matches!(e, LoadError::UnsupportedOption { option: o, runtime: "Python" } if o == option),
            "{e}"
        );
    }
}
