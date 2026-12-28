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

//! PluginHost builder and plugin discovery.

use std::path::{Path, PathBuf};
#[cfg(feature = "wasm")]
use std::sync::Arc;

use ed25519_dalek::VerifyingKey;
use fidius_core::descriptor::BufferStrategyKind;

use crate::error::LoadError;
use crate::load_options::{LoadOptions, PluginInterface};
use crate::loader::{self, LoadedPlugin};
use crate::signing;
use crate::types::{PluginInfo, PluginRuntimeKind};

/// Host for loading and managing plugins.
pub struct PluginHost {
    search_paths: Vec<PathBuf>,
    require_signature: bool,
    trusted_keys: Vec<VerifyingKey>,
    expected_hash: Option<u64>,
    expected_strategy: Option<BufferStrategyKind>,
    /// Worker count for the async runtime of each native plugin it loads
    /// (FIDIUS-T-0209). `None`: the plugin's own default, or 1.
    async_workers: Option<u32>,
    /// Host-wide default `wasi:http` egress policy (FIDIUS-I-0027). Applied to
    /// every `load_wasm`; `load_wasm_with_egress` overrides it per plugin. `None`
    /// → no egress (a guest importing `wasi:http` fails closed at load).
    #[cfg(feature = "wasm")]
    egress: Option<Arc<dyn crate::executor::wasm::EgressPolicy>>,
    /// Extra CA roots for the `wasi:http` HTTPS of every WASM plugin it loads
    /// (FIDIUS-T-0221). `None`: the public roots only.
    #[cfg(feature = "wasm")]
    tls_roots: Option<crate::executor::wasm::TlsRoots>,
}

/// Builder for configuring a PluginHost.
pub struct PluginHostBuilder {
    search_paths: Vec<PathBuf>,
    require_signature: bool,
    trusted_keys: Vec<VerifyingKey>,
    expected_hash: Option<u64>,
    expected_strategy: Option<BufferStrategyKind>,
    async_workers: Option<u32>,
    #[cfg(feature = "wasm")]
    egress: Option<Arc<dyn crate::executor::wasm::EgressPolicy>>,
    #[cfg(feature = "wasm")]
    tls_roots: Option<crate::executor::wasm::TlsRoots>,
}

impl PluginHostBuilder {
    /// Set the worker count of the async runtime of each native plugin this
    /// host loads (FIDIUS-T-0209), from 1 to 256. It overrides the plugin
    /// author's default. Without it, a plugin's runtime has its author's
    /// default, or 1 worker.
    ///
    /// The count is sent at load, through the plugin's optional
    /// `fidius_set_async_workers` export; a plugin without that export (no
    /// `async` feature, or built before the export existed) loads as before. A plugin
    /// whose runtime already runs with a different count fails to load with
    /// [`LoadError::AsyncWorkersRefused`].
    pub fn async_workers(mut self, n: u32) -> Self {
        self.async_workers = Some(n);
        self
    }

    fn new() -> Self {
        Self {
            search_paths: Vec::new(),
            require_signature: false,
            trusted_keys: Vec::new(),
            expected_hash: None,
            expected_strategy: None,
            async_workers: None,
            #[cfg(feature = "wasm")]
            egress: None,
            #[cfg(feature = "wasm")]
            tls_roots: None,
        }
    }

    /// Set a host-wide default `wasi:http` egress policy (FIDIUS-I-0027). Every
    /// `load_wasm` then enables outbound HTTP for a guest that declares the
    /// `http` capability, routing each request through `policy`. Without this (and
    /// without a per-load policy), `wasi:http` is never linked and a guest that
    /// imports it fails closed. Available only with the `wasm` feature.
    #[cfg(feature = "wasm")]
    pub fn egress(mut self, policy: impl crate::executor::wasm::EgressPolicy) -> Self {
        self.egress = Some(Arc::new(policy));
        self
    }

    /// Like [`Self::egress`] but accepts an already-erased
    /// `Arc<dyn EgressPolicy>` — for a policy that is shared across hosts, or
    /// selected/constructed at runtime (where the concrete type isn't known at
    /// the call site). Threads through `load_wasm` exactly like `egress`.
    /// Available only with the `wasm` feature.
    #[cfg(feature = "wasm")]
    pub fn egress_policy(mut self, policy: Arc<dyn crate::executor::wasm::EgressPolicy>) -> Self {
        self.egress = Some(policy);
        self
    }

    /// Trust extra CA roots for the outbound HTTPS (`wasi:http`) of every WASM
    /// plugin this host loads, as well as the public roots (FIDIUS-T-0221). Use
    /// it when a plugin must reach an internal host whose certificate comes from
    /// a private CA:
    ///
    /// ```ignore
    /// let roots = TlsRoots::from_pem(std::fs::read("/etc/ssl/private-ca.pem")?)?;
    /// let host = PluginHost::builder().egress(policy).tls_roots(roots).build()?;
    /// ```
    ///
    /// The roots do not grant egress: a plugin still needs the `http` capability
    /// and the egress policy still decides each request. Without this call,
    /// plugins trust the public roots only. Available only with the `wasm`
    /// feature.
    #[cfg(feature = "wasm")]
    pub fn tls_roots(mut self, roots: crate::executor::wasm::TlsRoots) -> Self {
        self.tls_roots = Some(roots);
        self
    }

    /// Add a directory to search for plugin dylibs.
    pub fn search_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.search_paths.push(path.into());
        self
    }

    /// Require plugins to have valid signatures.
    pub fn require_signature(mut self, require: bool) -> Self {
        self.require_signature = require;
        self
    }

    /// Set trusted Ed25519 public keys for signature verification.
    pub fn trusted_keys(mut self, keys: &[VerifyingKey]) -> Self {
        self.trusted_keys = keys.to_vec();
        self
    }

    /// Set the expected interface hash for validation.
    pub fn interface_hash(mut self, hash: u64) -> Self {
        self.expected_hash = Some(hash);
        self
    }

    /// Set the expected buffer strategy for validation.
    pub fn buffer_strategy(mut self, strategy: BufferStrategyKind) -> Self {
        self.expected_strategy = Some(strategy);
        self
    }

    /// Build the PluginHost.
    pub fn build(self) -> Result<PluginHost, LoadError> {
        Ok(PluginHost {
            search_paths: self.search_paths,
            require_signature: self.require_signature,
            trusted_keys: self.trusted_keys,
            expected_hash: self.expected_hash,
            expected_strategy: self.expected_strategy,
            async_workers: self.async_workers,
            #[cfg(feature = "wasm")]
            egress: self.egress,
            #[cfg(feature = "wasm")]
            tls_roots: self.tls_roots,
        })
    }
}

impl PluginHost {
    /// Create a new builder.
    pub fn builder() -> PluginHostBuilder {
        PluginHostBuilder::new()
    }

    /// Discover all valid plugins in the configured search paths.
    ///
    /// Scans each path for both:
    /// - dylib files (cdylib plugins, the existing path), and
    /// - subdirectories containing a `package.toml` with `runtime = "python"`
    ///   (when the `python` feature is enabled).
    ///
    /// Returns owned `PluginInfo` for every valid plugin found, with
    /// `PluginInfo::runtime` distinguishing the two kinds.
    pub fn discover(&self) -> Result<Vec<PluginInfo>, LoadError> {
        #[cfg(feature = "tracing")]
        tracing::info!(search_paths = ?self.search_paths, "discovering plugins");

        let mut plugins = Vec::new();

        for search_path in &self.search_paths {
            if !search_path.is_dir() {
                continue;
            }

            let entries = std::fs::read_dir(search_path)?;
            for entry in entries {
                let entry = entry?;
                let path = entry.path();

                if is_dylib(&path) {
                    self.discover_cdylib(&path, &mut plugins);
                } else if path.is_dir() && path.join("package.toml").exists() {
                    self.discover_package(&path, &mut plugins);
                }
            }
        }

        Ok(plugins)
    }

    fn discover_cdylib(&self, path: &Path, plugins: &mut Vec<PluginInfo>) {
        // Verify signature before dlopen to prevent code execution from untrusted dylibs
        if self.require_signature && signing::verify_signature(path, &self.trusted_keys).is_err() {
            return;
        }

        let Ok(loaded) = loader::load_library(path) else {
            return; // Skip invalid dylibs during discovery
        };
        for plugin in &loaded.plugins {
            if loader::validate_against_interface(
                plugin,
                self.expected_hash,
                self.expected_strategy,
            )
            .is_ok()
            {
                plugins.push(plugin.info.clone());
            }
        }
    }

    /// Discover a directory-based package (`package.toml`) and surface it by
    /// runtime. Rust source packages are discovered via their built dylib (the
    /// loadable artifact), not here, so they're skipped.
    fn discover_package(&self, dir: &Path, plugins: &mut Vec<PluginInfo>) {
        let Ok(manifest) = fidius_core::package::load_manifest_untyped(dir) else {
            return;
        };
        use fidius_core::package::PackageRuntime;
        let runtime = match manifest.package.runtime() {
            PackageRuntime::Python => PluginRuntimeKind::Python,
            PackageRuntime::Wasm => PluginRuntimeKind::Wasm,
            // The cdylib is the loadable artifact for a Rust package; the
            // source directory isn't discovered.
            PackageRuntime::Rust => return,
        };
        plugins.push(PluginInfo {
            name: manifest.package.name.clone(),
            interface_name: manifest.package.interface.clone(),
            // Hash is unknown until load (the host validates against the
            // descriptor at load time, not discovery). Surface 0 so callers
            // know discovery alone hasn't validated the package.
            interface_hash: 0,
            interface_version: manifest.package.interface_version,
            capabilities: 0,
            buffer_strategy: BufferStrategyKind::PluginAllocated,
            runtime,
        });
    }

    /// Load a specific plugin by name.
    ///
    /// Searches all configured paths for a dylib containing a plugin
    /// with the given name. Returns the loaded plugin ready for calling.
    ///
    /// With `require_signature`, a library whose signature does not verify is
    /// skipped and never opened. If no other library has the plugin, the error
    /// is [`LoadError::PluginNotVerified`], with the reason for each one.
    pub fn load(&self, name: &str) -> Result<LoadedPlugin, LoadError> {
        #[cfg(feature = "tracing")]
        tracing::info!(plugin_name = name, "loading plugin");

        let mut skipped = Vec::new();
        for search_path in &self.search_paths {
            if !search_path.is_dir() {
                continue;
            }

            let entries = std::fs::read_dir(search_path)?;
            for entry in entries {
                let entry = entry?;
                let path = entry.path();

                if !is_dylib(&path) {
                    continue;
                }

                // Verify signature if required, before the library is opened. The
                // plugin can be in another library, so the search goes on
                // (FIDIUS-T-0224).
                if self.require_signature {
                    if let Err(e) = signing::verify_signature(&path, &self.trusted_keys) {
                        skipped.push(match e {
                            // The other reasons have the path already.
                            LoadError::Io(io) => LoadError::Io(std::io::Error::new(
                                io.kind(),
                                format!("{}: {io}", path.display()),
                            )),
                            e => e,
                        });
                        continue;
                    }
                }

                match loader::load_library(&path) {
                    Ok(loaded) => {
                        for plugin in loaded.plugins {
                            if plugin.info.name == name {
                                self.admit_native(&plugin, self.expected_hash)?;
                                return Ok(plugin);
                            }
                        }
                    }
                    Err(_) => continue,
                }
            }
        }

        if !skipped.is_empty() {
            return Err(LoadError::PluginNotVerified {
                name: name.to_string(),
                skipped,
            });
        }
        Err(LoadError::PluginNotFound {
            name: name.to_string(),
        })
    }

    /// Check a native plugin that the load chose, and send its library the
    /// worker count of the host.
    fn admit_native(&self, plugin: &LoadedPlugin, hash: Option<u64>) -> Result<(), LoadError> {
        loader::validate_against_interface(plugin, hash, self.expected_strategy)?;
        if let Some(n) = self.async_workers {
            set_async_workers(&plugin.library, n)?;
        }
        Ok(())
    }

    /// Load one plugin from an exact path, on any runtime.
    ///
    /// `path` is one of:
    /// - a native library file,
    /// - the folder of a Python or WASM package, with its `package.toml`.
    ///
    /// The host does not use its search paths, and it loads no other library
    /// or package. `plugin` names the plugin in a native library. With `None`,
    /// the library must have exactly one. A Python or WASM package has one
    /// plugin, with the name of the package.
    ///
    /// The load fails when the plugin does not have `interface`, by its hash
    /// and, for a native plugin, by its name and the places of its methods.
    /// [`PluginHostBuilder::interface_hash`] has no effect here. The other
    /// settings of the host apply.
    ///
    /// # This call does not verify signatures
    ///
    /// [`PluginHostBuilder::require_signature`] and
    /// [`PluginHostBuilder::trusted_keys`] have **no effect** on this call.
    /// The caller verifies the file or the package first, with
    /// [`signing`](crate::signing) or by its own rules, and makes sure that
    /// it cannot change before the load. A native plugin runs with all the
    /// rights of the host. So does the precompiled `.cwasm` of a WASM package:
    /// it is native code, and the sandbox holds only if a compiler that you
    /// trust made it.
    ///
    /// # Python
    ///
    /// Python keeps one module for each name in a process, and does not read
    /// it again. The load fails when the entry module would come from outside
    /// `path`. It does not check the other modules that the plugin imports: a
    /// module with the same name in two packages is shared.
    ///
    /// ```ignore
    /// let handle = host.load_path(
    ///     &path,
    ///     Some("BoxBlur"),
    ///     &interface,
    ///     LoadOptions::new().config(&config),
    /// )?;
    /// ```
    pub fn load_path(
        &self,
        path: &Path,
        plugin: Option<&str>,
        interface: &PluginInterface,
        options: LoadOptions,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        // Absolute: the system loader searches its own folders for a path that
        // is only a file name.
        let path = std::path::absolute(path)?;
        #[cfg(feature = "tracing")]
        tracing::info!(path = %path.display(), plugin_name = plugin, "loading plugin from a path");

        if path.is_file() {
            return self.load_native_path(&path, plugin, interface, options);
        }
        if !path.exists() {
            return Err(LoadError::LibraryNotFound {
                path: path.display().to_string(),
            });
        }
        let not_loadable = |reason: String| LoadError::NotLoadable {
            path: path.display().to_string(),
            reason,
        };
        let manifest = fidius_core::package::load_manifest_untyped(&path)
            .map_err(|e| not_loadable(e.to_string()))?;
        use fidius_core::package::PackageRuntime;
        let runtime = manifest.package.runtime();
        if matches!(runtime, PackageRuntime::Rust) {
            return Err(not_loadable(
                "it is the source of a Rust plugin; give the path of its built library".into(),
            ));
        }
        if let Some(name) = plugin.filter(|name| *name != manifest.package.name) {
            return Err(LoadError::PluginNotInPackage {
                path: path.display().to_string(),
                name: name.to_string(),
                available: vec![manifest.package.name.clone()],
            });
        }
        match runtime {
            PackageRuntime::Python => self.load_python_path(&path, interface, options),
            _ => self.load_wasm_path(&path, interface, options),
        }
    }

    fn load_native_path(
        &self,
        path: &Path,
        name: Option<&str>,
        interface: &PluginInterface,
        options: LoadOptions,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        options.refuse_sandbox("native")?;
        let config = options.config.as_ref().map(|c| c.wire()).transpose()?;

        let mut plugins = loader::load_library(path)?.plugins;
        let available = || plugins.iter().map(|p| p.info.name.clone()).collect();
        let path = path.display().to_string();
        let index = match name {
            Some(name) => match plugins.iter().position(|p| p.info.name == name) {
                Some(index) => index,
                None => {
                    return Err(LoadError::PluginNotInPackage {
                        path,
                        name: name.to_string(),
                        available: available(),
                    })
                }
            },
            None => match plugins.len() {
                1 => 0,
                0 => {
                    return Err(LoadError::NotLoadable {
                        path,
                        reason: "the library has no plugins".into(),
                    })
                }
                _ => {
                    return Err(LoadError::PluginNameRequired {
                        path,
                        available: available(),
                    })
                }
            },
        };
        let plugin = plugins.swap_remove(index);
        self.admit_native(&plugin, Some(interface.hash()))?;
        // SAFETY: the descriptor is valid while `plugin` keeps its library.
        let ids = unsafe { (*plugin.descriptor).method_ids() };
        crate::handle::check_layout(&plugin.info, ids, interface.layout())?;
        // Before the construct: `configure` can call them.
        for functions in &options.host_functions {
            functions.bind_library(&plugin.library)?;
        }
        crate::handle::PluginHandle::from_loaded_with_config(plugin, config.unwrap_or_default())
    }

    #[cfg(feature = "python")]
    fn load_python_path(
        &self,
        dir: &Path,
        interface: &PluginInterface,
        options: LoadOptions,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        options.refuse_sandbox("Python")?;
        options.refuse_host_functions("Python")?;
        let config = options.config.as_ref().map(|c| c.json()).transpose()?;
        if options.sealed {
            fidius_python::disable_bytecode()
                .map_err(|e| LoadError::PythonLoad(e.to_string()))?;
        }
        let py = match config {
            Some(config) => {
                fidius_python::load_python_plugin_configured(dir, interface.python(), config)
            }
            None => fidius_python::load_python_plugin(dir, interface.python()),
        }
        .map_err(|e| match e {
            fidius_python::PythonLoadError::InterfaceHashMismatch { got, expected, .. } => {
                LoadError::InterfaceHashMismatch { got, expected }
            }
            fidius_python::PythonLoadError::ModuleFromElsewhere {
                module,
                package,
                loaded,
            } => LoadError::PythonModuleTaken {
                module,
                package,
                loaded,
            },
            e => LoadError::PythonLoad(e.to_string()),
        })?;
        python_handle(dir, interface.python(), py)
    }

    #[cfg(not(feature = "python"))]
    fn load_python_path(
        &self,
        _dir: &Path,
        _interface: &PluginInterface,
        _options: LoadOptions,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        Err(LoadError::RuntimeNotEnabled {
            runtime: "Python",
            feature: "python",
        })
    }

    #[cfg(feature = "wasm")]
    fn load_wasm_path(
        &self,
        dir: &Path,
        interface: &PluginInterface,
        options: LoadOptions,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        let config = options.config.as_ref().map(|c| c.wire()).transpose()?;
        require_wasm_files_inside(dir)?;
        self.load_wasm_dir(
            dir,
            interface.wasm(),
            options.egress.or_else(|| self.egress.clone()),
            config,
            options.grants,
            &options.host_functions,
            !options.sealed,
        )
    }

    #[cfg(not(feature = "wasm"))]
    fn load_wasm_path(
        &self,
        _dir: &Path,
        _interface: &PluginInterface,
        _options: LoadOptions,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        Err(LoadError::RuntimeNotEnabled {
            runtime: "WASM",
            feature: "wasm",
        })
    }

    /// Find a python plugin package directory by name across the configured
    /// search paths. The plugin name is matched against `package.toml`'s
    /// `[package].name`. Returns the directory path on success.
    pub fn find_python_package(&self, name: &str) -> Result<PathBuf, LoadError> {
        for search_path in &self.search_paths {
            if !search_path.is_dir() {
                continue;
            }
            let entries = std::fs::read_dir(search_path)?;
            for entry in entries {
                let entry = entry?;
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if !path.join("package.toml").exists() {
                    continue;
                }
                let Ok(manifest) = fidius_core::package::load_manifest_untyped(&path) else {
                    continue;
                };
                if matches!(
                    manifest.package.runtime(),
                    fidius_core::package::PackageRuntime::Python
                ) && manifest.package.name == name
                {
                    return Ok(path);
                }
            }
        }
        Err(LoadError::PluginNotFound {
            name: name.to_string(),
        })
    }

    /// Load a Python plugin package by name and validate it against the
    /// supplied interface descriptor.
    ///
    /// The caller passes the static `<TraitName>_PYTHON_DESCRIPTOR` emitted
    /// by the interface crate's `#[plugin_interface]` macro — that's the
    /// out-of-band hint the loader needs to map method names to vtable
    /// indices and to check the interface hash.
    ///
    /// Available only when fidius-host is built with the `python` feature.
    #[cfg(feature = "python")]
    pub fn load_python(
        &self,
        name: &str,
        descriptor: &'static fidius_core::python_descriptor::PythonInterfaceDescriptor,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        let dir = self.find_python_package(name)?;
        // Signature policy — enforced identically to cdylib/WASM loads.
        if self.require_signature {
            signing::verify_package_signature(&dir, &self.trusted_keys)?;
        }
        let py = fidius_python::load_python_plugin(&dir, descriptor)
            .map_err(|e| LoadError::PythonLoad(e.to_string()))?;
        python_handle(&dir, descriptor, py)
    }

    /// Load a **configured** Python plugin (FIDIUS-A-0006 / CI.4): serialize
    /// `config` and bind it once via the module's
    /// `__fidius_configure__(config) -> instance`; methods then run on the
    /// configured instance. N differently-configured instances coexist.
    /// Available only with the `python` feature.
    #[cfg(feature = "python")]
    pub fn load_python_configured<C: serde::Serialize>(
        &self,
        name: &str,
        descriptor: &'static fidius_core::python_descriptor::PythonInterfaceDescriptor,
        config: &C,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        let dir = self.find_python_package(name)?;
        if self.require_signature {
            signing::verify_package_signature(&dir, &self.trusted_keys)?;
        }
        let cfg = serde_json::to_value(config)
            .map_err(|e| LoadError::PythonLoad(format!("config serialize: {e}")))?;
        let py = fidius_python::load_python_plugin_configured(&dir, descriptor, &cfg)
            .map_err(|e| LoadError::PythonLoad(e.to_string()))?;
        python_handle(&dir, descriptor, py)
    }

    /// Find a WASM package directory by name across the search paths (matches
    /// `package.toml` `[package].name` with `runtime = "wasm"`).
    #[cfg(feature = "wasm")]
    pub fn find_wasm_package(&self, name: &str) -> Result<PathBuf, LoadError> {
        for search_path in &self.search_paths {
            if !search_path.is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(search_path)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_dir() || !path.join("package.toml").exists() {
                    continue;
                }
                let Ok(manifest) = fidius_core::package::load_manifest_untyped(&path) else {
                    continue;
                };
                if matches!(
                    manifest.package.runtime(),
                    fidius_core::package::PackageRuntime::Wasm
                ) && manifest.package.name == name
                {
                    return Ok(path);
                }
            }
        }
        Err(LoadError::PluginNotFound {
            name: name.to_string(),
        })
    }

    /// Load a WASM component plugin package by name and validate it against the
    /// supplied interface descriptor (the `<TraitName>_WASM_DESCRIPTOR` the
    /// interface crate emits). Returns a unified [`crate::handle::PluginHandle`].
    ///
    /// The component is sandboxed: WASI is wired into the `Linker` but the guest
    /// gets a zero-grant `WasiCtx` (no FS preopens, no env, no sockets). The
    /// capability allow-list in `[wasm].capabilities` is applied in T-0104.
    ///
    /// Outbound HTTP is governed by the host's egress policy: a guest that
    /// declares the `http` capability gets `wasi:http` only when the host was
    /// given a policy (via [`PluginHostBuilder::egress`] or
    /// [`Self::load_wasm_with_egress`]) — otherwise it fails closed.
    ///
    /// Available only with the `wasm` feature.
    #[cfg(feature = "wasm")]
    pub fn load_wasm(
        &self,
        name: &str,
        descriptor: &'static fidius_core::wasm_descriptor::WasmInterfaceDescriptor,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        self.load_wasm_impl(name, descriptor, self.egress.clone(), None, None)
    }

    /// Load a **configured** WASM plugin (FIDIUS-A-0006 / CI.3): serialize
    /// `config` and bind it once via the guest's `fidius-configure` export. The
    /// component then runs on a persistent store, so methods dispatch on the
    /// configured instance and config crosses the sandbox boundary exactly once.
    /// Available only with the `wasm` feature.
    #[cfg(feature = "wasm")]
    pub fn load_wasm_configured<C: serde::Serialize>(
        &self,
        name: &str,
        descriptor: &'static fidius_core::wasm_descriptor::WasmInterfaceDescriptor,
        config: &C,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        let cfg = fidius_core::wire::serialize(config)
            .map_err(|e| LoadError::WasmLoad(format!("config serialize: {e}")))?;
        self.load_wasm_impl(name, descriptor, self.egress.clone(), Some(&cfg), None)
    }

    /// Load a **configured** WASM plugin with a caller-supplied capability
    /// allow-list and egress policy, overriding the package manifest's
    /// `[wasm].capabilities` (FIDIUS-I-0033 / cloacina constructor grants).
    ///
    /// This is the entry point for embedders that authorize a plugin's host
    /// access *at load time* rather than trusting the (signed-but-author-chosen)
    /// manifest caps — e.g. cloacina's tenant-granted constructor capabilities,
    /// where the filesystem path / env key / http+tcp intent are decided by the
    /// deploying tenant, not the plugin author. `capabilities` fully **replaces**
    /// the manifest list (it is not merged): pass exactly what the tenant
    /// granted. Default-closed falls out naturally — an empty `capabilities`
    /// builds a zero-grant `WasiCtx`, and `egress: None` denies all brokered
    /// HTTP/TCP (the two-key gate's host key is absent).
    ///
    /// `capabilities` uses the same vocabulary as `[wasm].capabilities`
    /// (`http`, `tcp`, `udp`, `network`/`sockets`, `fs:ro:<path>`/`fs:rw:<path>`,
    /// `env:<NAME>`, …) and is validated identically; an unknown or coarse
    /// (`env` / `fs`) entry fails the load.
    ///
    /// Available only with the `wasm` feature.
    #[cfg(feature = "wasm")]
    pub fn load_wasm_configured_with_grants<C: serde::Serialize>(
        &self,
        name: &str,
        descriptor: &'static fidius_core::wasm_descriptor::WasmInterfaceDescriptor,
        config: &C,
        capabilities: Vec<String>,
        egress: Option<Arc<dyn crate::executor::wasm::EgressPolicy>>,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        let cfg = fidius_core::wire::serialize(config)
            .map_err(|e| LoadError::WasmLoad(format!("config serialize: {e}")))?;
        self.load_wasm_impl(name, descriptor, egress, Some(&cfg), Some(capabilities))
    }

    /// Like [`Self::load_wasm`] but with a **per-plugin** `wasi:http` egress
    /// policy that overrides any host-wide default (FIDIUS-I-0027). This is the
    /// right primitive for isolating connectors: a host-wide policy only sees the
    /// outbound *request*, not which plugin issued it, so per-plugin policies are
    /// how you bound connector A to one set of hosts and connector B to another.
    #[cfg(feature = "wasm")]
    pub fn load_wasm_with_egress(
        &self,
        name: &str,
        descriptor: &'static fidius_core::wasm_descriptor::WasmInterfaceDescriptor,
        egress: impl crate::executor::wasm::EgressPolicy,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        self.load_wasm_impl(name, descriptor, Some(Arc::new(egress)), None, None)
    }

    #[cfg(feature = "wasm")]
    fn load_wasm_impl(
        &self,
        name: &str,
        descriptor: &'static fidius_core::wasm_descriptor::WasmInterfaceDescriptor,
        egress: Option<Arc<dyn crate::executor::wasm::EgressPolicy>>,
        config: Option<&[u8]>,
        caps_override: Option<Vec<String>>,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        let dir = self.find_wasm_package(name)?;
        // Signature policy — enforced identically to cdylib/Python loads.
        if self.require_signature {
            signing::verify_package_signature(&dir, &self.trusted_keys)?;
        }
        self.load_wasm_dir(&dir, descriptor, egress, config, caps_override, &[], true)
    }

    /// Load the WASM package in `dir`. The caller found it and checked its
    /// signature. `precompiled`: use its `.cwasm`, if there is one.
    #[cfg(feature = "wasm")]
    #[allow(clippy::too_many_arguments)]
    fn load_wasm_dir(
        &self,
        dir: &Path,
        descriptor: &'static fidius_core::wasm_descriptor::WasmInterfaceDescriptor,
        egress: Option<Arc<dyn crate::executor::wasm::EgressPolicy>>,
        config: Option<&[u8]>,
        caps_override: Option<Vec<String>>,
        host_functions: &[crate::host_import::HostFunctions],
        precompiled: bool,
    ) -> Result<crate::handle::PluginHandle, LoadError> {
        use crate::executor::wasm::{WasmComponentExecutor, WasmMethod};

        let manifest = fidius_core::package::load_manifest_untyped(dir)
            .map_err(|e| LoadError::WasmLoad(e.to_string()))?;
        let wasm_meta = manifest
            .wasm
            .as_ref()
            .ok_or_else(|| LoadError::WasmLoad("manifest is missing the [wasm] section".into()))?;

        let methods: Vec<WasmMethod> = descriptor
            .methods
            .iter()
            .map(|m| WasmMethod {
                name: m.name.to_string(),
                wire_raw: m.wire_raw,
                streaming: m.streaming,
            })
            .collect();
        let info = crate::types::PluginInfo {
            name: manifest.package.name.clone(),
            interface_name: descriptor.interface_name.to_string(),
            interface_hash: descriptor.interface_hash,
            interface_version: manifest.package.interface_version,
            capabilities: 0,
            buffer_strategy: fidius_core::descriptor::BufferStrategyKind::PluginAllocated,
            runtime: crate::types::PluginRuntimeKind::Wasm,
        };
        let interface = descriptor.interface_export.to_string();
        // A caller-supplied allow-list (e.g. tenant-granted constructor caps)
        // fully replaces the manifest's author-chosen `[wasm].capabilities`;
        // absent an override we honor the manifest as before.
        let capabilities = caps_override.unwrap_or_else(|| wasm_meta.capabilities.clone());

        // Resolve a precompiled .cwasm: explicit `[wasm].precompiled`, or an
        // auto-detected sibling `<component-stem>.cwasm`. The AOT path is purely
        // a load-latency optimization, so a stale/mismatched .cwasm (built by a
        // different wasmtime) is non-fatal — we log and JIT-compile the
        // component instead (FIDIUS-T-0107).
        let cwasm_path = wasm_meta
            .precompiled
            .as_ref()
            .map(|p| dir.join(p))
            .or_else(|| {
                let sibling = dir.join(&wasm_meta.component).with_extension("cwasm");
                sibling.exists().then_some(sibling)
            })
            .filter(|_| precompiled);

        let jit = |interface: String, methods, capabilities, info| -> Result<_, LoadError> {
            let bytes = std::fs::read(dir.join(&wasm_meta.component))?;
            WasmComponentExecutor::from_component_bytes_with_egress(
                &bytes,
                interface,
                methods,
                capabilities,
                egress.clone(),
                info,
            )
            .map_err(|e| LoadError::WasmLoad(e.to_string()))
        };

        let mut executor = match cwasm_path {
            Some(cwasm) if cwasm.exists() => {
                let bytes = std::fs::read(&cwasm)?;
                // SAFETY: .cwasm is produced by `fidius pack`
                // (Engine::precompile_component); wasmtime validates the header
                // and refuses a mismatched engine/version (→ Err → JIT fallback).
                let aot = unsafe {
                    WasmComponentExecutor::from_cwasm_with_egress(
                        &bytes,
                        interface.clone(),
                        methods.clone(),
                        capabilities.clone(),
                        egress.clone(),
                        info.clone(),
                    )
                };
                match aot {
                    Ok(e) => e,
                    Err(_err) => {
                        #[cfg(feature = "tracing")]
                        tracing::warn!(
                            cwasm = %cwasm.display(),
                            error = %_err,
                            "precompiled .cwasm rejected (likely engine/version mismatch); falling back to JIT"
                        );
                        jit(interface, methods, capabilities, info)?
                    }
                }
            }
            _ => jit(interface, methods, capabilities, info)?,
        };

        // Which optional methods the component has (FIDIUS-T-0227).
        executor.resolve_optional_methods(descriptor.methods.iter().map(|m| m.optional));

        // Interface-hash integrity check (parity with cdylib/Python).
        let got = executor
            .interface_hash()
            .map_err(|e| LoadError::WasmLoad(e.to_string()))?;
        if got != descriptor.interface_hash {
            return Err(LoadError::InterfaceHashMismatch {
                got,
                expected: descriptor.interface_hash,
            });
        }

        // FIDIUS-A-0006 / CI.3: bind config once via the guest `fidius-configure`
        // export, retaining a persistent store for subsequent method calls.
        // Before `configure`: the configured store takes its TLS config at
        // instantiation (FIDIUS-T-0221).
        if let Some(roots) = &self.tls_roots {
            executor.set_tls_roots(roots.clone());
        }
        // Also before `configure`: the plugin can call them from it.
        for functions in host_functions {
            // SAFETY: the table of a `HostFunctions` lives for the process.
            unsafe { executor.bind_host_table(functions.table()) }?;
        }
        if let Some(cfg) = config {
            executor
                .configure(cfg)
                .map_err(|e| LoadError::WasmLoad(e.to_string()))?;
        }
        Ok(crate::handle::PluginHandle::from_wasm(executor))
    }
}

/// Refuse a WASM package whose manifest names a file outside its folder, also
/// through a link.
#[cfg(feature = "wasm")]
fn require_wasm_files_inside(dir: &Path) -> Result<(), LoadError> {
    let manifest = fidius_core::package::load_manifest_untyped(dir)
        .map_err(|e| LoadError::WasmLoad(e.to_string()))?;
    let Some(wasm) = manifest.wasm else {
        return Ok(()); // The load reports it.
    };
    let component = dir.join(&wasm.component);
    let sibling = component.with_extension("cwasm");
    let real_dir = dir.canonicalize()?;
    for file in [
        Some(component),
        Some(sibling),
        wasm.precompiled.map(|p| dir.join(p)),
    ]
    .into_iter()
    .flatten()
    {
        // A file that is not there is not loaded.
        if file
            .canonicalize()
            .is_ok_and(|real| !real.starts_with(&real_dir))
        {
            return Err(LoadError::NotLoadable {
                path: dir.display().to_string(),
                reason: format!("{} is outside the package", file.display()),
            });
        }
    }
    Ok(())
}

/// A handle for a loaded Python plugin. The metadata comes from the manifest
/// and the descriptor; `buffer_strategy` is only for native plugins.
#[cfg(feature = "python")]
fn python_handle(
    dir: &Path,
    descriptor: &'static fidius_core::python_descriptor::PythonInterfaceDescriptor,
    py: fidius_python::PythonPluginHandle,
) -> Result<crate::handle::PluginHandle, LoadError> {
    let manifest = fidius_core::package::load_manifest_untyped(dir)
        .map_err(|e| LoadError::PythonLoad(e.to_string()))?;
    let info = PluginInfo {
        name: manifest.package.name.clone(),
        interface_name: descriptor.interface_name.to_string(),
        interface_hash: descriptor.interface_hash,
        interface_version: manifest.package.interface_version,
        capabilities: py.capabilities(),
        buffer_strategy: BufferStrategyKind::PluginAllocated,
        runtime: PluginRuntimeKind::Python,
    };
    Ok(crate::handle::PluginHandle::from_python(py, info))
}

/// Check if a path has a platform-appropriate dylib extension.
fn is_dylib(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if cfg!(target_os = "macos") {
        ext == "dylib"
    } else if cfg!(target_os = "windows") {
        ext == "dll"
    } else {
        ext == "so"
    }
}

/// Send the host's async worker count to a loaded library (FIDIUS-T-0209),
/// through its optional `fidius_set_async_workers` export. A library without
/// the export is skipped.
pub(crate) fn set_async_workers(library: &libloading::Library, n: u32) -> Result<(), LoadError> {
    type SetWorkersFn = unsafe extern "C" fn(u32) -> i32;
    let set: libloading::Symbol<SetWorkersFn> =
        match unsafe { library.get(b"fidius_set_async_workers") } {
            Ok(sym) => sym,
            Err(_) => return Ok(()),
        };
    match unsafe { set(n) } {
        0 => Ok(()),
        -1 => Err(LoadError::AsyncWorkersRefused {
            requested: n,
            reason: "the count must be from 1 to 256".into(),
        }),
        -2 => Err(LoadError::AsyncWorkersRefused {
            requested: n,
            reason: "the plugin's async runtime already runs with a different count".into(),
        }),
        code => Err(LoadError::AsyncWorkersRefused {
            requested: n,
            reason: format!("unknown status {code}"),
        }),
    }
}
