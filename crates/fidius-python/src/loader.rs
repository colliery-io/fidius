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

//! Load a Python plugin package and produce a `PythonPluginHandle` whose
//! method-index map lets the host dispatch by index just like the cdylib
//! path.
//!
//! Loading steps:
//!
//! 1. Read the package's `package.toml` and assert `runtime = "python"`.
//! 2. Prepend `<dir>/vendor` and `<dir>` to `sys.path` (idempotent — repeated
//!    loads of the same package don't insert twice).
//! 3. Import the entry module declared in `[python].entry_module`.
//! 4. Validate the module's `__interface_hash__` constant against the
//!    descriptor passed by the host. Mismatch = clean load error.
//! 5. Look up each method by name (in the descriptor's order) so vtable
//!    indices resolve to Python callables at call time.
//! 6. Refuse a method declared `async def` (FIDIUS-A-0012 section 6).
//!
//! What we don't do here: subprocess spawning, venv creation, or cancellation.
//! All Python work happens in the host's embedded interpreter (T-0085).

use std::path::{Path, PathBuf};

use fidius_core::package::{load_manifest_untyped, PackageRuntime};
use fidius_core::python_descriptor::PythonInterfaceDescriptor;
use pyo3::exceptions::PyAttributeError;
use pyo3::prelude::*;
use pyo3::types::{PyAnyMethods, PyList};
use tracing::{debug, info};

use crate::error::pyerr_to_plugin_error;
use crate::handle::PythonPluginHandle;
use crate::interpreter::ensure_initialized;

/// Errors that can happen during Python plugin load.
#[derive(Debug, thiserror::Error)]
pub enum PythonLoadError {
    #[error("manifest error: {0}")]
    Manifest(#[from] fidius_core::package::PackageError),

    #[error(
        "package at {path} is not a Python plugin (manifest runtime is \"{got}\", not \"python\")"
    )]
    NotPythonRuntime { path: String, got: String },

    #[error("package at {path} is missing the [python] section")]
    MissingPythonSection { path: String },

    /// The interpreter already has a module of this name, from another place
    /// (FIDIUS-T-0254). The plugin would run that code.
    #[error(
        "entry module '{module}' of the package at {package} is already loaded from {loaded}. \
         The Python plugins of a process share their modules: give each entry module its own \
         name, or load one version of a package in a process"
    )]
    ModuleFromElsewhere {
        module: String,
        package: String,
        loaded: String,
    },

    #[error("entry module '{module}' import failed: {message}")]
    ImportFailed { module: String, message: String },

    #[error(
        "interface hash mismatch for trait '{interface}': package declares {got:#018x}, host expects {expected:#018x}"
    )]
    InterfaceHashMismatch {
        interface: &'static str,
        got: u64,
        expected: u64,
    },

    #[error("entry module '{module}' is missing required attribute '{attr}'")]
    MissingAttr { module: String, attr: &'static str },

    #[error(
        "method '{method}' on trait '{interface}' is not registered in the entry module: {message}"
    )]
    MethodNotRegistered {
        interface: &'static str,
        method: &'static str,
        message: String,
    },

    /// A method is declared `async def` (FIDIUS-A-0012 section 6): Python
    /// methods stay sync, so the plugin is refused at load.
    #[error(
        "method '{method}' on trait '{interface}' is declared `async def`; Python plugin \
         methods must be sync (`def`). A host calls them with `call_method_async` \
         on a blocking thread"
    )]
    AsyncMethod {
        interface: &'static str,
        method: &'static str,
    },
}

/// Load a Python plugin package against a static interface descriptor.
///
/// `package_dir` must point at an unpacked Python plugin directory (the
/// thing `unpack_package` returns or that lives next to a `package.toml`
/// during local dev).
pub fn load_python_plugin(
    package_dir: &Path,
    descriptor: &'static PythonInterfaceDescriptor,
) -> Result<PythonPluginHandle, PythonLoadError> {
    ensure_initialized();

    let manifest = load_manifest_untyped(package_dir)?;
    if !matches!(manifest.package.runtime(), PackageRuntime::Python) {
        return Err(PythonLoadError::NotPythonRuntime {
            path: package_dir.display().to_string(),
            got: manifest
                .package
                .runtime
                .clone()
                .unwrap_or_else(|| "rust".to_string()),
        });
    }
    let py_meta =
        manifest
            .python
            .as_ref()
            .ok_or_else(|| PythonLoadError::MissingPythonSection {
                path: package_dir.display().to_string(),
            })?;

    info!(
        package = %package_dir.display(),
        interface = descriptor.interface_name,
        entry_module = py_meta.entry_module,
        "loading python plugin"
    );

    Python::attach(|py| {
        let module = import_entry_module(py, &py_meta.entry_module, package_dir)?;

        validate_interface_hash(&module, descriptor)?;
        let module_name = module
            .name()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| descriptor.interface_name.to_string());
        let method_callables = resolve_methods(module.as_any(), descriptor, &module_name)?;

        Ok(PythonPluginHandle::new(
            descriptor,
            module.unbind().into(),
            method_callables,
        ))
    })
}

/// Load a **configured** Python plugin instance (FIDIUS-A-0006 / CI.4): import the
/// module, call its module-level `__fidius_configure__(config) -> instance` with
/// the deserialized config, and bind methods on the returned instance — so the
/// config is bound once and N differently-configured instances coexist (each is a
/// distinct object). The module must export `__fidius_configure__`.
pub fn load_python_plugin_configured(
    package_dir: &Path,
    descriptor: &'static PythonInterfaceDescriptor,
    config: &serde_json::Value,
) -> Result<PythonPluginHandle, PythonLoadError> {
    ensure_initialized();

    let manifest = load_manifest_untyped(package_dir)?;
    if !matches!(manifest.package.runtime(), PackageRuntime::Python) {
        return Err(PythonLoadError::NotPythonRuntime {
            path: package_dir.display().to_string(),
            got: manifest
                .package
                .runtime
                .clone()
                .unwrap_or_else(|| "rust".to_string()),
        });
    }
    let py_meta =
        manifest
            .python
            .as_ref()
            .ok_or_else(|| PythonLoadError::MissingPythonSection {
                path: package_dir.display().to_string(),
            })?;

    Python::attach(|py| {
        let module = import_entry_module(py, &py_meta.entry_module, package_dir)?;
        validate_interface_hash(&module, descriptor)?;

        let cfg_obj = crate::value_bridge::value_to_pyobject(py, config).map_err(|e| {
            PythonLoadError::ImportFailed {
                module: py_meta.entry_module.clone(),
                message: format!("config conversion failed: {e}"),
            }
        })?;
        let instance = module
            .getattr("__fidius_configure__")
            .and_then(|f| f.call1((cfg_obj,)))
            .map_err(|e| PythonLoadError::ImportFailed {
                module: py_meta.entry_module.clone(),
                message: format!("__fidius_configure__ failed: {e}"),
            })?;

        let ctx = format!("{} instance", py_meta.entry_module);
        let method_callables = resolve_methods(&instance, descriptor, &ctx)?;
        Ok(PythonPluginHandle::new(
            descriptor,
            instance.unbind(),
            method_callables,
        ))
    })
}

/// Import the entry module of the package. When that fails, the package leaves
/// `sys.path` again: a plugin that is loaded must not find a module there.
fn import_entry_module<'py>(
    py: Python<'py>,
    name: &str,
    package_dir: &Path,
) -> Result<Bound<'py, PyModule>, PythonLoadError> {
    let added = prepend_sys_path(py, package_dir)?;
    let module = import_from(py, name, package_dir);
    if module.is_err() {
        if let Ok(path) = py.import("sys").and_then(|sys| sys.getattr("path")) {
            for entry in added {
                let _ = path.call_method1("remove", (entry,));
            }
        }
    }
    module
}

/// Import a module, and make sure that it is the one of this package.
/// `sys.modules` gives a module that is loaded already by its name alone.
fn import_from<'py>(
    py: Python<'py>,
    name: &str,
    package_dir: &Path,
) -> Result<Bound<'py, PyModule>, PythonLoadError> {
    let module = py.import(name).map_err(|e| PythonLoadError::ImportFailed {
        module: name.to_string(),
        message: e.to_string(),
    })?;

    // A folder with no `__init__.py` has no file, and a built-in module has
    // neither of the two.
    let file = module
        .getattr("__file__")
        .and_then(|f| f.extract::<PathBuf>());
    let loaded = file.ok().or_else(|| {
        let paths = module.getattr("__path__").ok()?;
        paths.try_iter().ok()?.next()?.ok()?.extract().ok()
    });
    // The two can name the same folder through a link, and a file of the package
    // can be a link to another place.
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let of_this_package = |loaded: &Path| {
        loaded.starts_with(package_dir) || real(loaded).starts_with(real(package_dir))
    };
    match loaded {
        Some(loaded) if of_this_package(&loaded) => Ok(module),
        loaded => Err(PythonLoadError::ModuleFromElsewhere {
            module: name.to_string(),
            package: package_dir.display().to_string(),
            loaded: loaded.map_or("Python itself".to_string(), |l| l.display().to_string()),
        }),
    }
}

/// Prepend `<dir>/vendor` and `<dir>` to `sys.path` if not already present.
/// Both are pushed at index 0 so they shadow anything else with the same
/// module name — important for the vendored-deps story. Gives the entries that it
/// added.
fn prepend_sys_path(py: Python<'_>, dir: &Path) -> Result<Vec<String>, PythonLoadError> {
    let sys = py.import("sys").map_err(|e| import_failure("sys", e))?;
    let path_attr = sys
        .getattr("path")
        .map_err(|e| import_failure("sys.path", e))?;
    let path: Bound<'_, PyList> = path_attr
        .cast::<PyList>()
        .map_err(|e| PythonLoadError::ImportFailed {
            module: "sys".into(),
            message: format!("sys.path is not a list: {e}"),
        })?
        .clone();

    let mut added = Vec::new();
    let candidates: Vec<PathBuf> = vec![dir.join("vendor"), dir.to_path_buf()];

    for candidate in candidates.into_iter().rev() {
        let s = candidate.to_string_lossy().into_owned();
        let already_present = path.iter().any(|item| {
            item.extract::<String>()
                .map(|existing| existing == s)
                .unwrap_or(false)
        });
        if !already_present {
            debug!(path = %s, "prepending to sys.path");
            path.insert(0, &s)
                .map_err(|e| import_failure("sys.path.insert", e))?;
            added.push(s);
        }
    }
    Ok(added)
}

fn validate_interface_hash(
    module: &Bound<'_, PyModule>,
    descriptor: &'static PythonInterfaceDescriptor,
) -> Result<(), PythonLoadError> {
    let attr = module
        .getattr("__interface_hash__")
        .map_err(|_| PythonLoadError::MissingAttr {
            module: module.name().map(|n| n.to_string()).unwrap_or_default(),
            attr: "__interface_hash__",
        })?;
    let got: u64 = attr.extract().map_err(|e| PythonLoadError::ImportFailed {
        module: module.name().map(|n| n.to_string()).unwrap_or_default(),
        message: format!("__interface_hash__ is not a u64: {e}"),
    })?;
    if got != descriptor.interface_hash {
        return Err(PythonLoadError::InterfaceHashMismatch {
            interface: descriptor.interface_name,
            got,
            expected: descriptor.interface_hash,
        });
    }
    Ok(())
}

fn resolve_methods(
    obj: &Bound<'_, PyAny>,
    descriptor: &'static PythonInterfaceDescriptor,
    ctx_name: &str,
) -> Result<Vec<Option<Py<PyAny>>>, PythonLoadError> {
    // Resolve callables by direct attribute lookup on `obj` — the loaded module
    // (zero-config: the SDK's @method decorator returns the function unchanged,
    // so module-attribute lookup is canonical) OR a configured instance returned
    // by `__fidius_configure__` (FIDIUS-A-0006 / CI.4: bound methods on the
    // instance, which closes over the bound config).
    let module_name = ctx_name.to_string();

    let mut callables = Vec::with_capacity(descriptor.methods.len());
    for method in descriptor.methods {
        let callable = match obj.getattr(method.name) {
            Ok(callable) => callable,
            // The plugin does not have this optional method (FIDIUS-T-0227).
            Err(e) if method.optional && e.is_instance_of::<PyAttributeError>(obj.py()) => {
                callables.push(None);
                continue;
            }
            Err(e) => {
                return Err(PythonLoadError::MethodNotRegistered {
                    interface: descriptor.interface_name,
                    method: method.name,
                    message: format!("module '{module_name}': {e}"),
                })
            }
        };
        if is_declared_async(&callable).map_err(|e| PythonLoadError::ImportFailed {
            module: module_name.clone(),
            message: format!("cannot inspect method '{}': {e}", method.name),
        })? {
            return Err(PythonLoadError::AsyncMethod {
                interface: descriptor.interface_name,
                method: method.name,
            });
        }
        callables.push(Some(callable.unbind()));
    }
    Ok(callables)
}

/// Whether `callable` is declared `async def` (a coroutine function or an
/// async generator function), by its declaration: `inspect` reads the code
/// flags, and the function is not called. A sync `def` that happens to
/// return an awaitable is not refused.
fn is_declared_async(callable: &Bound<'_, PyAny>) -> PyResult<bool> {
    let inspect = callable.py().import("inspect")?;
    for check in ["iscoroutinefunction", "isasyncgenfunction"] {
        if inspect.getattr(check)?.call1((callable,))?.is_truthy()? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn import_failure(what: &str, err: PyErr) -> PythonLoadError {
    let pe = pyerr_to_plugin_error(err);
    PythonLoadError::ImportFailed {
        module: what.to_string(),
        message: pe.message,
    }
}
