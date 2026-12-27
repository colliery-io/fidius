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

    /// Python would take the entry module, or a parent of it, from somewhere
    /// else than this package, and so run other code. The process has loaded
    /// one with that name, or another folder on `sys.path` comes first.
    #[error(
        "Python takes module '{module}' from {loaded_from}, not from the package {package}; it \
         keeps one module for each name in a process, so restart the process to load this package"
    )]
    ModuleFromElsewhere {
        module: String,
        package: String,
        loaded_from: String,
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
    load(package_dir, descriptor, None, false)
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
    load(package_dir, descriptor, Some(config), false)
}

/// Load the Python plugin in `package_dir`, and no other one: the load fails
/// with [`PythonLoadError::ModuleFromElsewhere`] when Python gives the entry
/// module from a different folder. With `config`, the plugin is configured as
/// in [`load_python_plugin_configured`].
pub fn load_python_plugin_exact(
    package_dir: &Path,
    descriptor: &'static PythonInterfaceDescriptor,
    config: Option<&serde_json::Value>,
) -> Result<PythonPluginHandle, PythonLoadError> {
    load(package_dir, descriptor, config, true)
}

fn load(
    package_dir: &Path,
    descriptor: &'static PythonInterfaceDescriptor,
    config: Option<&serde_json::Value>,
    exact: bool,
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
    let entry_module = py_meta.entry_module.as_str();

    info!(
        package = %package_dir.display(),
        interface = descriptor.interface_name,
        entry_module,
        "loading python plugin"
    );

    Python::attach(|py| {
        if exact {
            // Before the import, so that no code of another package runs.
            let mut name = String::new();
            for part in entry_module.split('.') {
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(part);
                if let Some(module) = loaded_module(py, &name)? {
                    require_origin(&module, &name, package_dir)?;
                }
            }
        }
        prepend_sys_path(py, package_dir, exact)?;
        if exact {
            require_spec_inside(py, entry_module, package_dir)?;
        }
        let module = py
            .import(entry_module)
            .map_err(|e| PythonLoadError::ImportFailed {
                module: entry_module.to_string(),
                message: e.to_string(),
            })?;
        if exact {
            require_origin(module.as_any(), entry_module, package_dir)?;
        }
        validate_interface_hash(&module, descriptor)?;

        let Some(config) = config else {
            let module_name = module
                .name()
                .map(|n| n.to_string())
                .unwrap_or_else(|_| descriptor.interface_name.to_string());
            let method_callables = resolve_methods(module.as_any(), descriptor, &module_name)?;
            return Ok(PythonPluginHandle::new(
                descriptor,
                module.unbind().into(),
                method_callables,
            ));
        };

        let cfg_obj = crate::value_bridge::value_to_pyobject(py, config).map_err(|e| {
            PythonLoadError::ImportFailed {
                module: entry_module.to_string(),
                message: format!("config conversion failed: {e}"),
            }
        })?;
        let instance = module
            .getattr("__fidius_configure__")
            .and_then(|f| f.call1((cfg_obj,)))
            .map_err(|e| PythonLoadError::ImportFailed {
                module: entry_module.to_string(),
                message: format!("__fidius_configure__ failed: {e}"),
            })?;

        let ctx = format!("{entry_module} instance");
        let method_callables = resolve_methods(&instance, descriptor, &ctx)?;
        Ok(PythonPluginHandle::new(
            descriptor,
            instance.unbind(),
            method_callables,
        ))
    })
}

/// The module that the process has under `name`, if any.
fn loaded_module<'py>(
    py: Python<'py>,
    name: &str,
) -> Result<Option<Bound<'py, PyAny>>, PythonLoadError> {
    py.import("sys")
        .and_then(|sys| sys.getattr("modules"))
        .and_then(|modules| modules.call_method1("get", (name,)))
        .map(|module| (!module.is_none()).then_some(module))
        .map_err(|e| import_failure("sys.modules", e))
}

/// Refuse a module that does not come from `package_dir`.
fn require_origin(
    module: &Bound<'_, PyAny>,
    name: &str,
    package_dir: &Path,
) -> Result<(), PythonLoadError> {
    require_inside(module_origins(module), name, package_dir)
}

/// Refuse an entry module that Python would take from outside `package_dir`,
/// before its code runs. The top package decides where the rest comes from. A
/// folder with no `__init__.py` loses to a package of that name anywhere on
/// `sys.path`.
fn require_spec_inside(
    py: Python<'_>,
    entry_module: &str,
    package_dir: &Path,
) -> Result<(), PythonLoadError> {
    let top = entry_module.split('.').next().unwrap_or(entry_module);
    if loaded_module(py, top)?.is_some() {
        return Ok(()); // Checked already.
    }
    let spec = py
        .import("importlib.util")
        .and_then(|util| util.call_method1("find_spec", (top,)))
        .map_err(|e| import_failure(top, e))?;
    if spec.is_none() {
        return Ok(()); // The import reports it.
    }
    let origin = spec
        .getattr("origin")
        .and_then(|o| o.extract::<Option<PathBuf>>())
        .ok()
        .flatten();
    let origins = match origin {
        Some(file) => vec![file],
        None => paths(spec.getattr("submodule_search_locations")),
    };
    require_inside(origins, top, package_dir)
}

/// Refuse a module when one of its origins is not in `package_dir`.
fn require_inside(
    origins: Vec<PathBuf>,
    name: &str,
    package_dir: &Path,
) -> Result<(), PythonLoadError> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let dir = real(package_dir);
    if !origins.is_empty() && origins.iter().all(|o| real(o).starts_with(&dir)) {
        return Ok(());
    }
    let outside = origins.iter().find(|o| !real(o).starts_with(&dir));
    let loaded_from = match outside {
        Some(origin) => origin.display().to_string(),
        None => "Python itself or the host process".to_string(),
    };
    Err(PythonLoadError::ModuleFromElsewhere {
        module: name.to_string(),
        package: package_dir.display().to_string(),
        loaded_from,
    })
}

/// Where a module comes from: its file, or the folders of a package that has
/// no `__init__.py`. Empty for a module that Python or the host made.
fn module_origins(module: &Bound<'_, PyAny>) -> Vec<PathBuf> {
    if let Ok(file) = module
        .getattr("__file__")
        .and_then(|f| f.extract::<PathBuf>())
    {
        return vec![file];
    }
    paths(module.getattr("__path__"))
}

/// The paths of a Python list of paths. Empty when it is not one.
fn paths(list: PyResult<Bound<'_, PyAny>>) -> Vec<PathBuf> {
    let Ok(list) = list.and_then(|l| l.try_iter()) else {
        return Vec::new();
    };
    list.filter_map(|p| p.and_then(|p| p.extract::<PathBuf>()).ok())
        .collect()
}

/// Prepend `<dir>/vendor` and `<dir>` to `sys.path` if not already present.
/// Both are pushed at index 0 so they shadow anything else with the same
/// module name — important for the vendored-deps story. With `to_front`, one
/// that is present moves to the front, so that no other package shadows it.
fn prepend_sys_path(py: Python<'_>, dir: &Path, to_front: bool) -> Result<(), PythonLoadError> {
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

    let candidates: Vec<PathBuf> = vec![dir.join("vendor"), dir.to_path_buf()];

    for candidate in candidates.into_iter().rev() {
        let s = candidate.to_string_lossy().into_owned();
        if to_front {
            while path.contains(&s).unwrap_or(false) {
                path.call_method1("remove", (&s,))
                    .map_err(|e| import_failure("sys.path.remove", e))?;
            }
        }
        let already_present = path.iter().any(|item| {
            item.extract::<String>()
                .map(|existing| existing == s)
                .unwrap_or(false)
        });
        if !already_present {
            debug!(path = %s, "prepending to sys.path");
            path.insert(0, &s)
                .map_err(|e| import_failure("sys.path.insert", e))?;
        }
    }
    Ok(())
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
