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

//! Builds a plugin of `tests/bdd` for a runtime and loads it, as a host does.
//! The steps get a handle, and do not know the runtime.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};

use fidius_bdd::Runtime;
use fidius_host::{PluginHandle, PluginHost};

/// One plugin, for each runtime.
pub struct Plugin {
    /// The crate in `tests/bdd`. The Python plugin is in `<krate>-py`.
    pub krate: &'static str,
    /// The type with the `#[plugin_impl]`.
    pub native: &'static str,
    pub python: &'static fidius_core::python_descriptor::PythonInterfaceDescriptor,
    pub wasm: &'static fidius_core::wasm_descriptor::WasmInterfaceDescriptor,
}

/// Load the plugin. A signature is not required, and nothing is granted.
pub fn load(plugin: &Plugin, runtime: Runtime) -> PluginHandle {
    let krate = plugin.krate;
    match runtime {
        Runtime::Native => {
            let library = build(krate, None);
            let host = host(library.parent().unwrap());
            let loaded = host.load(plugin.native).expect("load the native plugin");
            PluginHandle::from_loaded(loaded).expect("make the native plugin")
        }
        Runtime::Python => {
            let packages = tempfile::tempdir().unwrap();
            python_package(plugin, packages.path());
            host(packages.path())
                .load_python(krate, plugin.python)
                .expect("load the Python plugin")
        }
        Runtime::Wasm => {
            let packages = tempfile::tempdir().unwrap();
            let package = package(
                packages.path(),
                krate,
                "wasm",
                "[wasm]\ncomponent = \"plugin.wasm\"\n",
            );
            std::fs::copy(
                build(krate, Some("wasm32-wasip2")),
                package.join("plugin.wasm"),
            )
            .unwrap();
            host(packages.path())
                .load_wasm(krate, plugin.wasm)
                .expect("load the WASM plugin")
        }
    }
}

fn host(plugins: &Path) -> PluginHost {
    PluginHost::builder().search_path(plugins).build().unwrap()
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Build the crate once in a run, and give its library or its component.
fn build(krate: &'static str, target: Option<&'static str>) -> PathBuf {
    static BUILT: Mutex<Vec<(&str, Option<&str>)>> = Mutex::new(Vec::new());

    let source = repository().join("tests/bdd").join(krate);
    let out = repository().join("target/bdd").join(krate);
    let mut built = BUILT.lock().unwrap_or_else(PoisonError::into_inner);
    if !built.contains(&(krate, target)) {
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args(["build", "--manifest-path"])
            .arg(source.join("Cargo.toml"));
        cargo.arg("--target-dir").arg(&out);
        if let Some(target) = target {
            cargo.args(["--target", target]);
        }
        let status = cargo.status().expect("run cargo");
        assert!(status.success(), "the build of {krate} failed ({target:?})");
        built.push((krate, target));
    }
    match target {
        Some(target) => out.join(target).join(format!("debug/{krate}.wasm")),
        None => out.join("debug").join(format!(
            "{}{krate}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )),
    }
}

/// Make the folder of a package, with its manifest.
fn package(packages: &Path, name: &str, runtime: &str, section: &str) -> PathBuf {
    let package = packages.join(name);
    std::fs::create_dir(&package).unwrap();
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ninterface = \"{name}\"\n\
         interface_version = 1\nruntime = \"{runtime}\"\n\n[metadata]\n\n{section}"
    );
    std::fs::write(package.join("package.toml"), manifest).unwrap();
    package
}

/// The Python package: the module with the hash of the interface, and the SDK.
fn python_package(plugin: &Plugin, packages: &Path) {
    let name = plugin.krate;
    let section = format!("[python]\nentry_module = \"{name}\"\n");
    let package = package(packages, name, "python", &section);

    let module = format!("{name}.py");
    let source = repository()
        .join(format!("tests/bdd/{name}-py"))
        .join(&module);
    let mut code = std::fs::read_to_string(source).unwrap();
    code.push_str(&format!(
        "\n__interface_hash__ = {}\n",
        plugin.python.interface_hash
    ));
    std::fs::write(package.join(module), code).unwrap();

    let sdk = package.join("vendor/fidius");
    std::fs::create_dir_all(&sdk).unwrap();
    for file in std::fs::read_dir(repository().join("python/fidius")).unwrap() {
        let file = file.unwrap();
        if file.path().extension().is_some_and(|e| e == "py") {
            std::fs::copy(file.path(), sdk.join(file.file_name())).unwrap();
        }
    }
}
