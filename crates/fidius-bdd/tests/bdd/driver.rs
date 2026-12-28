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
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use fidius_bdd::Runtime;
use fidius_core::python_descriptor::PythonInterfaceDescriptor;
use fidius_core::wasm_descriptor::WasmInterfaceDescriptor;
use fidius_host::{LoadError, PluginHandle, PluginHost, PluginHostBuilder};

/// One plugin, for each runtime.
#[derive(Clone, Copy)]
pub struct Plugin {
    /// The crate in `tests/bdd`. The Python plugin is in `<krate>-py`.
    pub krate: &'static str,
    /// The cargo feature that selects the plugin, for a crate with several. It is
    /// the name of the Python module then.
    pub feature: Option<&'static str>,
    /// The type with the `#[plugin_impl]`.
    pub native: &'static str,
    /// The hash of the interface that the plugin was built for.
    pub hash: u64,
}

/// The interface that the host has.
#[derive(Clone, Copy)]
pub struct Interface {
    pub python: &'static PythonInterfaceDescriptor,
    pub wasm: &'static WasmInterfaceDescriptor,
}

/// The [`Interface`] of a trait, from the module that its macro makes and the names
/// of its two descriptors.
macro_rules! interface {
    ($($module:ident)::+, $python:ident, $wasm:ident) => {
        $crate::driver::Interface {
            python: &$($module)::+::$python,
            wasm: &$($module)::+::$wasm,
        }
    };
}
pub(crate) use interface;

impl Plugin {
    /// WASI 0.3 for the plugin with async methods.
    fn wasm_target(&self) -> &'static str {
        match self.krate {
            "worker" => "wasm32-wasip3",
            _ => "wasm32-wasip2",
        }
    }

    /// The name of its package and of its Python module.
    pub fn name(&self) -> &'static str {
        self.feature.unwrap_or(self.krate)
    }
}

/// Load a plugin that must load. A signature is not required, and nothing is
/// granted.
pub fn load(plugin: &Plugin, interface: Interface, runtime: Runtime) -> PluginHandle {
    try_load(plugin, interface, runtime).expect("load the plugin")
}

pub fn try_load(
    plugin: &Plugin,
    interface: Interface,
    runtime: Runtime,
) -> Result<PluginHandle, LoadError> {
    let folder = tempfile::tempdir().unwrap();
    put(plugin, runtime, folder.path());
    let host = PluginHost::builder().search_path(folder.path());
    load_from(host, plugin, interface, runtime)
}

/// Load the plugin from the folders of the host.
pub fn load_from(
    host: PluginHostBuilder,
    plugin: &Plugin,
    interface: Interface,
    runtime: Runtime,
) -> Result<PluginHandle, LoadError> {
    let host = host.build()?;
    match runtime {
        Runtime::Native => PluginHandle::from_loaded(host.load(plugin.native)?),
        Runtime::Python => host.load_python(plugin.name(), interface.python),
        Runtime::Wasm => host.load_wasm(plugin.name(), interface.wasm),
    }
}

/// Load the plugin with a configuration.
pub fn load_configured<C: serde::Serialize>(
    plugin: &Plugin,
    interface: Interface,
    runtime: Runtime,
    config: &C,
) -> Result<PluginHandle, LoadError> {
    let folder = tempfile::tempdir().unwrap();
    put(plugin, runtime, folder.path());
    let host = PluginHost::builder().search_path(folder.path()).build()?;
    match runtime {
        Runtime::Native => PluginHandle::configure_from_loaded(host.load(plugin.native)?, config),
        Runtime::Python => host.load_python_configured(plugin.name(), interface.python, config),
        Runtime::Wasm => host.load_wasm_configured(plugin.name(), interface.wasm, config),
    }
}

/// Put the plugin in a folder of a host. Gives its library, or its package.
pub fn put(plugin: &Plugin, runtime: Runtime, folder: &Path) -> PathBuf {
    match runtime {
        Runtime::Native => {
            let library = build(plugin, None);
            let copy = folder.join(library.file_name().unwrap());
            std::fs::copy(library, &copy).unwrap();
            copy
        }
        Runtime::Python => python_package(plugin, folder),
        Runtime::Wasm => {
            let section = "[wasm]\ncomponent = \"plugin.wasm\"\n";
            let package = package(folder, plugin.name(), "wasm", section);
            let component = build(plugin, Some(plugin.wasm_target()));
            std::fs::copy(component, package.join("plugin.wasm")).unwrap();
            package
        }
    }
}

/// The module of a Python package.
pub fn python_module(package: &Path) -> PathBuf {
    let mut files = std::fs::read_dir(package)
        .unwrap()
        .map(|f| f.unwrap().path());
    files
        .find(|f| f.extension().is_some_and(|e| e == "py"))
        .expect("the package has a module")
}

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Build the command `fidius`, with precompile, once in a run.
pub fn cli() -> &'static Path {
    static CLI: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    CLI.get_or_init(|| {
        let status = Command::new(env!("CARGO"))
            .args(["build", "--quiet", "-p", "fidius-cli", "--features", "wasm"])
            .current_dir(repository())
            .status()
            .expect("run cargo");
        assert!(status.success(), "the build of fidius-cli failed");
        let name = format!("fidius{}", std::env::consts::EXE_SUFFIX);
        repository().join("target/debug").join(name)
    })
}

/// Build the plugin once in a run, and give its library or its component.
fn build(plugin: &Plugin, target: Option<&'static str>) -> PathBuf {
    try_build(plugin, target).unwrap_or_else(|error| panic!("{error}"))
}

/// As [`build`]. The error is the output of cargo.
pub fn try_build(plugin: &Plugin, target: Option<&'static str>) -> Result<PathBuf, String> {
    static BUILT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    let krate = plugin.krate;
    let (all, folder, file) = match target {
        Some(target) => (
            repository().join("target/bdd"),
            format!("{target}/debug"),
            format!("{krate}.wasm"),
        ),
        None => {
            let (prefix, suffix) = (std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
            let file = format!("{prefix}{krate}{suffix}");
            (repository().join("target/bdd"), "debug".to_string(), file)
        }
    };
    // The builds share a target folder, so each result gets its own place.
    let result = all
        .join("plugins")
        .join(format!("{krate}-{}", plugin.name()))
        .join(target.unwrap_or("native"))
        .join(&file);

    let mut built = BUILT.lock().unwrap_or_else(PoisonError::into_inner);
    if !built.contains(&result) {
        let source = repository().join("tests/bdd").join(krate);
        let mut cargo = Command::new(env!("CARGO"));
        cargo.args(["build", "--quiet", "--manifest-path"]);
        cargo.arg(source.join("Cargo.toml"));
        cargo.arg("--target-dir").arg(&all);
        if let Some(feature) = plugin.feature {
            cargo.args(["--features", feature]);
        }
        if let Some(target) = target {
            cargo.args(["--target", target]);
        }
        let output = cargo.output().expect("run cargo");
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        std::fs::create_dir_all(result.parent().unwrap()).unwrap();
        // A new file: macOS keeps the old image of a library that changes.
        let _ = std::fs::remove_file(&result);
        std::fs::copy(all.join(folder).join(&file), &result).unwrap();
        built.push(result.clone());
    }
    Ok(result)
}

/// Make the folder of a package, with its manifest.
pub fn package(packages: &Path, name: &str, runtime: &str, section: &str) -> PathBuf {
    let package = packages.join(name);
    std::fs::create_dir(&package).unwrap();
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\ninterface = \"{name}\"\n\
         interface_version = 1\nruntime = \"{runtime}\"\n\n[metadata]\n\n{section}"
    );
    std::fs::write(package.join("package.toml"), manifest).unwrap();
    package
}

/// The Python package: the module with the hash of the interface, and the SDK. The
/// plugins of a process share their modules, so each package gets its own name.
fn python_package(plugin: &Plugin, packages: &Path) -> PathBuf {
    static PACKAGES: AtomicU32 = AtomicU32::new(0);
    let module = format!(
        "{}_{}",
        plugin.name(),
        PACKAGES.fetch_add(1, Ordering::Relaxed)
    );
    python_package_with(plugin, packages, &module)
}

/// The Python package, with this name for its module.
pub fn python_package_with(plugin: &Plugin, packages: &Path, module: &str) -> PathBuf {
    let name = plugin.name();
    let section = format!("[python]\nentry_module = \"{module}\"\n");
    let package = package(packages, name, "python", &section);

    let source = repository()
        .join(format!("tests/bdd/{}-py", plugin.krate))
        .join(format!("{name}.py"));
    let mut code = std::fs::read_to_string(source).unwrap();
    code.push_str(&format!("\n__interface_hash__ = {}\n", plugin.hash));
    std::fs::write(package.join(format!("{module}.py")), code).unwrap();

    let sdk = package.join("vendor/fidius");
    std::fs::create_dir_all(&sdk).unwrap();
    for file in std::fs::read_dir(repository().join("python/fidius")).unwrap() {
        let file = file.unwrap();
        if file.path().extension().is_some_and(|e| e == "py") {
            std::fs::copy(file.path(), sdk.join(file.file_name())).unwrap();
        }
    }
    package
}
