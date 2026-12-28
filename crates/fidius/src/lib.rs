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

//! Fidius — a Rust plugin framework for trait-to-dylib plugin systems.
//!
//! This is the facade crate. Interface crates should depend on `fidius` only.
//! It re-exports everything needed to define interfaces and implement plugins.
//!
//! # For interface crate authors
//!
//! ```ignore
//! pub use fidius::{plugin_impl, PluginError};
//!
//! #[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
//! pub trait MyPlugin: Send + Sync {
//!     fn process(&self, input: String) -> String;
//! }
//! ```
//!
//! # For plugin crate authors
//!
//! ```ignore
//! use my_interface::{plugin_impl, MyPlugin, PluginError, __fidius_MyPlugin};
//!
//! pub struct MyImpl;
//!
//! #[plugin_impl(MyPlugin)]
//! impl MyPlugin for MyImpl {
//!     fn process(&self, input: String) -> String {
//!         format!("processed: {input}")
//!     }
//! }
//!
//! fidius::fidius_plugin_registry!();
//! ```
//!
//! # What fidius does *not* provide: timeouts and cancellation
//!
//! Fidius has **no built-in timeout, deadline, or cancellation mechanism**
//! for plugin method calls. A call to `PluginHandle::call_method` (or
//! `call_method_raw`) runs to completion, panics, or — in the case of a
//! truly stuck plugin — never returns. There is no `PluginError::Timeout`
//! variant and the framework will not interrupt a misbehaving plugin.
//!
//! This is a deliberate consequence of the cdylib + in-process architecture:
//! plugin code runs synchronously on the host's calling thread, and Rust
//! cannot safely interrupt a thread mid-FFI-call. Any honest timeout
//! implementation requires running the plugin in a separate, killable
//! process — out of scope for the current framework.
//!
//! **If your threat model includes runaway plugins, you must add a
//! watchdog yourself.** The usual pattern is to run the host process
//! itself with a supervisor that can SIGKILL it on deadline; per-call
//! timeouts inside a single host process are not safely achievable for
//! arbitrary plugin code.
//!
//! Future work: the `fidius-python` initiative is the natural carrier for
//! a real subprocess-isolated execution tier, which would be the only path
//! by which fidius could grow first-class timeout semantics.

// Re-export macros.
//
// # Wire mode
//
// By default every method argument and return value is bincode-encoded
// across the FFI boundary. For methods whose argument and return are
// already byte buffers (image data, ML tensors, pre-encoded Arrow IPC,
// protobuf payloads, etc.) bincode is wasted overhead — it just adds
// length-prefixing and an extra alloc+memcpy on each side.
//
// Annotate such methods with `#[wire(raw)]` on both the trait declaration
// (in the interface crate) and the impl method (in the plugin crate). The
// signature must be exactly:
//
// ```ignore
// #[wire(raw)]
// fn process(&self, data: Vec<u8>) -> Vec<u8>;
// // or
// #[wire(raw)]
// fn process(&self, data: Vec<u8>) -> Result<Vec<u8>, MyError>;
// ```
//
// Errors and panic messages still go through bincode (small typed payloads).
// Host/plugin disagreement on wire mode for a given method surfaces as an
// interface-hash mismatch at load time — never as silent data corruption.
//
// Mix freely: one trait can have raw methods alongside normal typed methods.
pub use fidius_macro::{host_interface, plugin_impl, plugin_interface, WitType};

// Re-export modules so generated code can use fidius::descriptor::, fidius::status::, etc.
pub use fidius_core::descriptor;
pub use fidius_core::error;
pub use fidius_core::hash;
pub use fidius_core::host_ffi;
pub use fidius_core::host_registry;
pub use fidius_core::python_descriptor;
pub use fidius_core::status;
pub use fidius_core::stream_ffi;
pub use fidius_core::stream_marker;
pub use fidius_core::wasm_descriptor;
pub use fidius_core::wire;

/// Brokered outbound HTTP (`get`/`post`/`send`) for sandboxed WASM connectors
/// (FIDIUS-I-0028). Present only in `wasm32-wasip2` builds; a connector's
/// `read()` calls it and the host's `EgressPolicy` brokers the request.
#[cfg(target_family = "wasm")]
pub use fidius_core::http;

/// Guest-side host-function calls over the `fidius:host-call` import — the
/// wasm variant of the plugin → host callback channel. Present only in
/// `wasm32-wasip2` builds; generated `<Trait>Client` wasm methods call it.
#[cfg(target_family = "wasm")]
pub use fidius_core::host_call;

/// The input stream of a WASM plugin method with a `Stream<T>` argument, over the
/// `fidius:stream-pull` import. Generated code names it. WASM builds only.
#[cfg(target_family = "wasm")]
pub use fidius_core::client_stream;

/// Capability-gated outbound TCP (`sockets::tcp::connect`) for sandboxed WASM
/// connectors (FIDIUS-I-0033) — the raw-wire seam for DB/warehouse drivers. The
/// host's `EgressPolicy::authorize_tcp` gates each connect by `host:port`.
/// Portable (backed by `std::net` → `wasi:sockets`), so present in host builds too.
pub use fidius_core::sockets;

// Also re-export key types at the crate root for convenience
pub use fidius_core::descriptor::{
    BufferStrategyKind, InterfaceLayout, PluginDescriptor, PluginRegistry, ABI_VERSION,
    FIDIUS_MAGIC, REGISTRY_VERSION,
};
pub use fidius_core::error::PluginError;
pub use fidius_core::hash::{fnv1a, interface_hash};

/// Errors of the plugin → host callback channel, at the crate root for
/// convenience: `HostCallError` is what plugin code sees when a host-function
/// call fails; `HostBindError` is the in-process bind failure.
pub use fidius_core::host_ffi::{HostBindError, HostCallError};

/// The `fidius::Stream<T>` server-streaming return marker — write it as a
/// method's return type in a `#[plugin_interface]` trait to declare a
/// server-streaming method. See [`fidius_core::stream_marker::Stream`].
pub use fidius_core::stream_marker::Stream;

/// The neutral value model + (de)serialization helpers host consumers use to
/// decode `ChunkStream` items and dynamic `Value`s.
pub use fidius_core::value::{from_value, to_value, Value, ValueError};

#[cfg(feature = "async")]
pub use fidius_core::async_runtime;

// Host-side API surface — only present when the `host` feature is enabled.
// Plugin crates (cdylibs) do not enable this feature and therefore do not
// pull libloading or other host-only dependencies.
// Mirror `fidius_host`'s full host-app public surface so a host application never has to
// reach into `fidius-host` directly (FIDIUS-T-0176 facade-completeness audit).
#[cfg(feature = "host")]
pub use fidius_host::{
    CallError, HostFunctions, HostImportInfo, LoadError, LoadOptions, LoadedLibrary, LoadedPlugin,
    PluginExecutor, PluginHandle, PluginHost, PluginHostBuilder, PluginInfo, PluginInterface,
    PluginLibrary, PluginRuntimeKind, TypedClient,
};

/// Package functions for a host: unpack, verify, read the manifest, build.
#[cfg(feature = "host")]
pub use fidius_host::package;

/// Signature checks for a host: a library and a package.
#[cfg(feature = "host")]
pub use fidius_host::signing;

// Host-import discovery + the generic bind gate for the plugin → host
// callback channel. Generated `<Trait>Binding::bind` goes through this.
#[cfg(feature = "host")]
pub use fidius_host::host_import;

/// Expands its input when the facade has both `host` and `async`: the
/// `<method>_async` forms of a generated typed client (FIDIUS-T-0215). Not a
/// public API.
#[doc(hidden)]
#[cfg(all(feature = "host", feature = "async"))]
#[macro_export]
macro_rules! __fidius_if_host_async {
    ($($item:tt)*) => { $($item)* };
}

/// Without `host` and `async`, a generated typed client has no async forms.
#[doc(hidden)]
#[cfg(not(all(feature = "host", feature = "async")))]
#[macro_export]
macro_rules! __fidius_if_host_async {
    ($($item:tt)*) => {};
}

// Server-streaming host handle (FIDIUS-I-0026). The generated Client's streaming
// methods return this; consumers pull items with `.next().await`.
#[cfg(feature = "streaming")]
pub use fidius_host::{ChunkStream, StreamExecutor};

// WASM egress contract (FIDIUS-I-0027): name these to implement a per-request egress
// policy for `PluginHost::builder().egress(..)`. `http_types` is the `http` crate, so an
// `EgressPolicy::authorize` impl can name `http_types::request::Parts` without depending on
// `http` directly. Requires the `wasm` feature.
#[cfg(feature = "wasm")]
pub use fidius_host::{
    http_types, EgressDenied, EgressPolicy, ResponseDirective, TcpTarget, TlsRoots, TlsRootsError,
};

/// The plugin catalog: publish, store, verify and load plugins from authors.
/// See the how-to page "Publish and Load Plugins with the Catalog".
///
/// The features `catalog-postgres` and `catalog-object-store` add the modules
/// `postgres` and `object`. A plugin still needs the feature of its runtime:
/// `wasm`, or `python` of `fidius-host`.
#[cfg(feature = "catalog")]
pub use fidius_catalog as catalog;

// Re-export inventory so fidius_plugin_registry!() works via fidius_core
pub use fidius_core::inventory;

// Re-export the registry module for fidius_plugin_registry!() macro
pub use fidius_core::registry;

// Re-export the fidius_plugin_registry!() macro.
// Because it uses $crate:: paths, it resolves to fidius_core:: when called
// as fidius_core::fidius_plugin_registry!(), which works because fidius
// re-exports the necessary modules. Plugin authors call it as:
//   fidius::fidius_plugin_registry!();
pub use fidius_core::fidius_plugin_registry;

// Regression guard (FIDIUS-T-0176): the full host-app surface must be nameable through the
// facade so white-label downstreams never reach into `fidius-host` directly. Each fn just
// names the re-exported types in its signature — it compiles iff every re-export resolves.
#[cfg(all(test, feature = "host"))]
#[allow(dead_code)]
mod facade_host_surface {
    fn names(
        _host: &crate::PluginHost,
        _builder: &crate::PluginHostBuilder,
        _handle: &crate::PluginHandle,
        _info: &crate::PluginInfo,
        _kind: crate::PluginRuntimeKind,
        _loaded: &crate::LoadedPlugin,
        _lib: &crate::LoadedLibrary,
        _library: &crate::PluginLibrary,
        _options: crate::LoadOptions,
        _interface: crate::PluginInterface,
        _functions: crate::HostFunctions,
        _package_err: &crate::package::PackageError,
        _manifest: &crate::package::PackageManifest<()>,
        _exec: &dyn crate::PluginExecutor,
        _call_err: &crate::CallError,
        _load_err: &crate::LoadError,
    ) {
        let _ = crate::package::verify_package;
        let _ = crate::signing::verify_signature;
    }
}

#[cfg(all(test, feature = "wasm"))]
#[allow(dead_code)]
mod facade_wasm_surface {
    fn names(
        _policy: &dyn crate::EgressPolicy,
        _denied: crate::EgressDenied,
        _response: crate::ResponseDirective,
        _tcp: &crate::TcpTarget<'_>,
        _roots: crate::TlsRoots,
        _roots_err: &crate::TlsRootsError,
        // the `http` crate, for `EgressPolicy::authorize`'s `&mut http::request::Parts`.
        _parts: &crate::http_types::request::Parts,
        _uri: &crate::http_types::Uri,
    ) {
    }
}
