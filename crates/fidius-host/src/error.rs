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

//! Error types for fidius-host plugin loading and calling.

use fidius_core::PluginError;

/// Errors that can occur when loading a plugin.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("library not found: {path}")]
    LibraryNotFound { path: String },

    #[error("symbol 'fidius_get_registry' not found in {path}")]
    SymbolNotFound { path: String },

    #[error("invalid magic bytes (expected FIDIUS\\0\\0)")]
    InvalidMagic,

    #[error("incompatible registry version: got {got}, expected {expected}")]
    IncompatibleRegistryVersion { got: u32, expected: u32 },

    #[error("incompatible ABI version: got {got}, expected {expected}")]
    IncompatibleAbiVersion { got: u32, expected: u32 },

    #[error("interface hash mismatch: got {got:#x}, expected {expected:#x}")]
    InterfaceHashMismatch { got: u64, expected: u64 },

    /// The plugin is of another interface (FIDIUS-T-0243).
    #[error("plugin '{plugin}' is of the interface '{got}', and the host expects '{expected}'")]
    InterfaceNameMismatch {
        plugin: String,
        got: String,
        expected: String,
    },

    /// The plugin has the required methods, but not in the same vtable slots: a
    /// call would run another method (FIDIUS-T-0243).
    #[error(
        "plugin '{plugin}' does not have '{method}' as method {index} of its interface: \
         the methods moved, or an optional one changed, after it was built. \
         Build the plugin again"
    )]
    MethodMoved {
        plugin: String,
        method: String,
        index: usize,
    },

    #[error("buffer strategy mismatch: plugin uses {got}, host expects {expected}")]
    BufferStrategyMismatch {
        got: fidius_core::descriptor::BufferStrategyKind,
        expected: fidius_core::descriptor::BufferStrategyKind,
    },

    #[error("architecture mismatch: expected {expected}, got {got}")]
    ArchitectureMismatch { expected: String, got: String },

    #[error("unknown buffer strategy discriminant: {value}")]
    UnknownBufferStrategy { value: u8 },

    #[error("signature verification failed for {path}")]
    SignatureInvalid { path: String },

    #[error("signature required but no .sig file found for {path}")]
    SignatureRequired { path: String },

    #[error("plugin '{name}' not found")]
    PluginNotFound { name: String },

    /// No verified library has the plugin, and the search skipped libraries
    /// whose signature did not verify (FIDIUS-T-0224). One of them can have it:
    /// the host does not open them, so it cannot know.
    #[error("plugin '{name}' not found in a verified library; skipped: {}", join_errors(.skipped))]
    PluginNotVerified {
        name: String,
        /// Why each library was skipped. Each one names its path.
        skipped: Vec<LoadError>,
    },

    /// The library has several plugins, and the load names none of them.
    #[error("{path} has several plugins; name one of: {}", .available.join(", "))]
    PluginNameRequired {
        path: String,
        available: Vec<String>,
    },

    /// The library or package at an exact path does not have the plugin.
    #[error("{path} has no plugin '{name}'; it has: {}", .available.join(", "))]
    PluginNotInPackage {
        path: String,
        name: String,
        available: Vec<String>,
    },

    /// The path is not a library or a package that a host can load.
    #[error("cannot load {path}: {reason}")]
    NotLoadable { path: String, reason: String },

    /// The runtime of the plugin does not support an option of the load.
    #[error("the load option '{option}' does not work for a {runtime} plugin")]
    UnsupportedOption {
        option: &'static str,
        runtime: &'static str,
    },

    /// The host is built without the runtime of the plugin.
    #[error("cannot load a {runtime} plugin: this host is built without the feature '{feature}'")]
    RuntimeNotEnabled {
        runtime: &'static str,
        feature: &'static str,
    },

    /// A native plugin made no instance (FIDIUS-T-0242).
    #[error(
        "plugin '{name}' made no instance: it needs a config, the config has the wrong type, \
         or its `configure` panicked"
    )]
    ConfigRefused { name: String },

    #[error("libloading error: {0}")]
    LibLoading(#[from] libloading::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// Python loader failed (only produced with the `python` feature on).
    /// Wraps `fidius_python::PythonLoadError` as a string to keep the
    /// fidius-host public error enum type-clean across feature gates.
    #[error("python load failed: {0}")]
    PythonLoad(String),

    /// Python would take the entry module of the package from another place
    /// (FIDIUS-T-0254). Only `load_path` gives this; the other calls give
    /// `PythonLoad`.
    #[error(
        "Python takes module '{module}' of the package at {package} from {loaded}. \
         The Python plugins of a process share their modules: restart the process to load this \
         package"
    )]
    PythonModuleTaken {
        /// The entry module, or a parent of it.
        module: String,
        /// The package that does not load.
        package: String,
        /// Where Python has the module from.
        loaded: String,
    },

    /// WASM component loader failed (only produced with the `wasm` feature on).
    /// Wraps wasmtime/instantiation errors as a string to keep the public enum
    /// type-clean across feature gates.
    #[error("wasm load failed: {0}")]
    WasmLoad(String),

    /// Failed to serialize a plugin's config for construction (FIDIUS-A-0006 /
    /// CI.2). Practically never happens for a well-formed config type.
    #[error("config serialization failed: {0}")]
    ConfigSerialization(String),

    /// The plugin was built against a different **version** of a host
    /// interface than the host provides (plugin → host callback channel).
    /// Raised at bind (load) time; the host-function table is never
    /// installed, so a mismatched surface cannot mis-dispatch.
    #[error("host interface '{interface}' version mismatch: plugin was built against v{plugin_expects}, host provides v{host_provides}")]
    HostInterfaceVersionMismatch {
        interface: String,
        plugin_expects: u32,
        host_provides: u32,
    },

    /// The plugin was built against a different **signature set** of a host
    /// interface than the host provides (same declared version, drifted
    /// methods). Raised at bind (load) time; nothing is installed.
    #[error("host interface '{interface}' signature hash mismatch: plugin was built against {plugin_expects:#x}, host provides {host_provides:#x}")]
    HostInterfaceHashMismatch {
        interface: String,
        plugin_expects: u64,
        host_provides: u64,
    },

    /// The plugin's `fidius_get_host_imports` registry was malformed (bad
    /// magic, unsupported layout version, or invalid pointers).
    #[error("host import registry invalid: {reason}")]
    HostImportRegistryInvalid { reason: String },

    /// The plugin refused the host's async worker count (FIDIUS-T-0209).
    #[error("plugin refused async worker count {requested}: {reason}")]
    AsyncWorkersRefused { requested: u32, reason: String },

    /// The plugin's bind shim rejected an offered host-function table (e.g.
    /// the interface was already bound for this library).
    #[error("binding host interface '{interface}' failed: {message} (status {code})")]
    HostBindFailed {
        interface: String,
        code: i32,
        message: String,
    },
}

fn join_errors(errors: &[LoadError]) -> String {
    let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
    texts.join("; ")
}

/// Errors that can occur when calling a plugin method.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("deserialization error: {0}")]
    Deserialization(String),

    #[error("plugin error: {0}")]
    Plugin(PluginError),

    #[error("plugin panicked: {0}")]
    Panic(String),

    #[error("buffer too small")]
    BufferTooSmall,

    /// Optional method is not implemented by this plugin — its capability bit is unset.
    /// Returned when a method marked `#[optional]` is called on a plugin that chose not
    /// to implement it. Not returned for out-of-range method indices; see `InvalidMethodIndex`.
    #[error("method not implemented (capability bit {bit} not set)")]
    NotImplemented { bit: u32 },

    #[error("invalid method index {index} (plugin has {count} method(s))")]
    InvalidMethodIndex { index: usize, count: u32 },

    #[error("unknown FFI status code: {code}")]
    UnknownStatus { code: i32 },

    /// A method was dispatched through the wrong wire path — a `#[wire(raw)]`
    /// method called via the typed path, or vice versa. Backend-agnostic: the
    /// Python and (future) WASM executors both enforce the raw/typed split.
    #[error(
        "wire-mode mismatch on method '{method}': declared wire_raw={declared}, dispatcher used wire_raw={attempted}"
    )]
    WireModeMismatch {
        method: String,
        declared: bool,
        attempted: bool,
    },

    /// A runtime-level fault originating inside an execution backend that is
    /// *not* a plugin-raised [`PluginError`] — e.g. a future WASM trap
    /// (unreachable, out-of-bounds) or an interpreter-level failure. Carries
    /// the backend's runtime name and a message. Plugin-raised errors (Python
    /// exceptions included) stay in [`CallError::Plugin`] so their structured
    /// `code`/`message`/`details` (including tracebacks) round-trip.
    #[error("{runtime} backend error: {message}")]
    Backend { runtime: String, message: String },

    /// A streaming backend produced bytes that did not decode as a valid
    /// [`fidius_core::frame::Frame`] (bad tag, truncated, malformed payload).
    /// Distinct from [`CallError::Deserialization`], which is about an item's
    /// *contents*; this is about the framing around items. (FIDIUS-I-0026.)
    #[error("malformed stream frame: {0}")]
    MalformedFrame(String),

    /// A stream ended without a terminal `END`/`ERROR` frame — the producer
    /// went away mid-stream (e.g. a dropped backend task, a crashed
    /// interpreter, a closed channel). (FIDIUS-I-0026.)
    #[error("stream aborted before end-of-stream")]
    StreamAborted,
}

/// Fold the Python backend's call error into the unified [`CallError`].
///
/// `fidius-python` deliberately does not depend on `fidius-host` (that would
/// cycle — the host optionally depends on it), so the conversion lives here,
/// behind the `python` feature, where both types are visible. Plugin-raised
/// Python exceptions map to [`CallError::Plugin`] with the traceback preserved
/// in `PluginError.details` (built by `fidius_python::pyerr_to_plugin_error`).
#[cfg(feature = "python")]
impl From<fidius_python::PythonCallError> for CallError {
    fn from(e: fidius_python::PythonCallError) -> Self {
        use fidius_python::PythonCallError as P;
        match e {
            P::InvalidMethodIndex { index, count } => CallError::InvalidMethodIndex {
                index,
                count: count as u32,
            },
            P::NotImplemented { bit, .. } => CallError::NotImplemented { bit },
            P::WireModeMismatch {
                method,
                declared,
                attempted,
            } => CallError::WireModeMismatch {
                method: method.to_string(),
                declared,
                attempted,
            },
            P::InputDecode(msg) => CallError::Deserialization(msg),
            P::OutputEncode(msg) => CallError::Serialization(msg),
            P::Plugin(err) => CallError::Plugin(err),
        }
    }
}
