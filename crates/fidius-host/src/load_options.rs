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

//! What [`PluginHost::load_path`](crate::PluginHost::load_path) takes: the
//! interface to load, and the options of one load (FIDIUS-T-0228).

#[cfg(feature = "wasm")]
use std::sync::Arc;

use fidius_core::descriptor::InterfaceLayout;
use fidius_core::python_descriptor::PythonInterfaceDescriptor;
use fidius_core::wasm_descriptor::WasmInterfaceDescriptor;
use serde::Serialize;

use crate::error::LoadError;
use crate::host_import::HostFunctions;

/// The interface that a host expects a plugin to have, for each runtime.
#[derive(Clone, Copy)]
pub struct PluginInterface {
    layout: &'static InterfaceLayout,
    python: &'static PythonInterfaceDescriptor,
    wasm: &'static WasmInterfaceDescriptor,
}

impl PluginInterface {
    /// The interface of a trait, from what `#[plugin_interface]` generates in
    /// the module `__fidius_<Trait>`: `<Trait>_LAYOUT`,
    /// `<Trait>_PYTHON_DESCRIPTOR` and `<Trait>_WASM_DESCRIPTOR`.
    ///
    /// # Panics
    /// When they are not of the same interface.
    pub const fn new(
        layout: &'static InterfaceLayout,
        python: &'static PythonInterfaceDescriptor,
        wasm: &'static WasmInterfaceDescriptor,
    ) -> Self {
        assert!(
            layout.hash == python.interface_hash && layout.hash == wasm.interface_hash,
            "the parts are of different interfaces"
        );
        Self {
            layout,
            python,
            wasm,
        }
    }

    /// The trait name.
    pub fn name(&self) -> &'static str {
        self.layout.name
    }

    /// The interface hash. A plugin with a different one does not load.
    pub fn hash(&self) -> u64 {
        self.layout.hash
    }

    /// Where the methods of a native plugin are. A plugin that has them in
    /// other places does not load.
    pub fn layout(&self) -> &'static InterfaceLayout {
        self.layout
    }

    /// For a Python package.
    pub fn python(&self) -> &'static PythonInterfaceDescriptor {
        self.python
    }

    /// For a WASM package.
    pub fn wasm(&self) -> &'static WasmInterfaceDescriptor {
        self.wasm
    }
}

impl std::fmt::Debug for PluginInterface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginInterface")
            .field("name", &self.name())
            .field("hash", &format_args!("{:#x}", self.hash()))
            .finish()
    }
}

/// The options of one load with
/// [`PluginHost::load_path`](crate::PluginHost::load_path).
///
/// Not each runtime supports each option. An option that the runtime of the
/// plugin does not support fails the load with
/// [`LoadError::UnsupportedOption`]:
///
/// | Option | Native | Python | WASM |
/// |---|---|---|---|
/// | [`config`](Self::config) | yes | yes | yes |
/// | [`grants`](Self::grants) | no | no | yes |
/// | `egress` | no | no | yes |
/// | [`bind`](Self::bind) | yes | no | yes |
/// | [`sealed`](Self::sealed) | yes | yes | yes |
#[derive(Default)]
pub struct LoadOptions {
    pub(crate) config: Option<Config>,
    pub(crate) grants: Option<Vec<String>>,
    #[cfg(feature = "wasm")]
    pub(crate) egress: Option<Arc<dyn crate::executor::wasm::EgressPolicy>>,
    pub(crate) host_functions: Vec<HostFunctions>,
    pub(crate) sealed: bool,
}

/// A config in the form of each runtime. The runtime is not known when the
/// options are made, so a failure is kept until the load uses that form.
pub(crate) struct Config {
    /// For native and WASM plugins.
    wire: Result<Vec<u8>, String>,
    /// For Python plugins.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    json: Result<serde_json::Value, String>,
}

impl Config {
    pub(crate) fn wire(&self) -> Result<&[u8], LoadError> {
        self.wire
            .as_deref()
            .map_err(|e| LoadError::ConfigSerialization(e.clone()))
    }

    #[cfg(feature = "python")]
    pub(crate) fn json(&self) -> Result<&serde_json::Value, LoadError> {
        self.json
            .as_ref()
            .map_err(|e| LoadError::ConfigSerialization(e.clone()))
    }
}

impl LoadOptions {
    /// No options: no config, the capabilities of the package's manifest, the
    /// egress policy of the host, and no host functions.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind `config` to the plugin once, when it loads (FIDIUS-A-0006).
    ///
    /// A native or WASM plugin that takes no config ignores it.
    pub fn config<C: Serialize>(mut self, config: &C) -> Self {
        self.config = Some(Config {
            wire: fidius_core::wire::serialize(config).map_err(|e| e.to_string()),
            json: serde_json::to_value(config).map_err(|e| e.to_string()),
        });
        self
    }

    /// The capabilities of a WASM plugin. They **replace** the ones that its
    /// author asked for in `[wasm].capabilities`; an empty list grants
    /// nothing. Without this call, the manifest's list applies.
    ///
    /// The forms and the refused ones are those of the manifest
    /// (FIDIUS-A-0008, FIDIUS-A-0009). A grant of `http`, `tcp` or `udp` also
    /// needs an egress policy.
    pub fn grants<S: Into<String>>(mut self, grants: impl IntoIterator<Item = S>) -> Self {
        self.grants = Some(grants.into_iter().map(Into::into).collect());
        self
    }

    /// The egress policy of a WASM plugin, in place of the policy of the host.
    #[cfg(feature = "wasm")]
    pub fn egress(self, policy: impl crate::executor::wasm::EgressPolicy) -> Self {
        self.egress_policy(Arc::new(policy))
    }

    /// Like [`Self::egress`], for a policy that is already shared.
    #[cfg(feature = "wasm")]
    pub fn egress_policy(mut self, policy: Arc<dyn crate::executor::wasm::EgressPolicy>) -> Self {
        self.egress = Some(policy);
        self
    }

    /// Give the plugin a host interface that it can call (FIDIUS-A-0011).
    /// Call it once for each interface. Make the functions with
    /// `<Trait>Binding::functions(host)`.
    ///
    /// They are bound before the plugin is configured, so a plugin can call
    /// them from its `configure`. A plugin that does not use the interface
    /// loads as before.
    ///
    /// A native library keeps the functions that it was first given for as
    /// long as it is loaded, also for a later load without this option. To
    /// load it more than once, use the same [`HostFunctions`] value each time:
    /// different ones fail the load.
    pub fn bind(mut self, functions: HostFunctions) -> Self {
        self.host_functions.push(functions);
        self
    }

    /// Load a package that must stay as its author signed it, for a caller that
    /// checks its files again at the next load. The plugin catalog uses it.
    ///
    /// - Python: the interpreter writes no bytecode (`__pycache__`) from now
    ///   on, for the whole process.
    /// - WASM: the host compiles the component, and keeps the result in memory for
    ///   later loads. It does not
    ///   use a precompiled `.cwasm`, which is native code that the sandbox does not hold.
    /// - Native: no effect.
    pub fn sealed(mut self) -> Self {
        self.sealed = true;
        self
    }

    /// Refuse the options of the sandbox: `runtime` has none.
    pub(crate) fn refuse_sandbox(&self, runtime: &'static str) -> Result<(), LoadError> {
        let refuse = |option| Err(LoadError::UnsupportedOption { option, runtime });
        if self.grants.is_some() {
            return refuse("grants");
        }
        #[cfg(feature = "wasm")]
        if self.egress.is_some() {
            return refuse("egress");
        }
        Ok(())
    }

    /// Refuse host functions: `runtime` cannot call them.
    #[cfg(feature = "python")]
    pub(crate) fn refuse_host_functions(&self, runtime: &'static str) -> Result<(), LoadError> {
        if self.host_functions.is_empty() {
            return Ok(());
        }
        Err(LoadError::UnsupportedOption {
            option: "bind",
            runtime,
        })
    }
}
