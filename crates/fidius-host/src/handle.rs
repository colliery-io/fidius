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

//! `PluginHandle` — the unified, caller-facing proxy over a loaded plugin.
//!
//! A `PluginHandle` is backend-agnostic: callers use the same
//! `call_method` / `call_method_raw` API whether the plugin is a cdylib, a
//! Python package, or (Phase 2) a WASM component. The backend lives in the
//! private `Backend` enum.
//!
//! ## Why an enum backend (FIDIUS-I-0021)
//!
//! The backends don't share a typed wire: cdylib decodes concrete-type
//! **bincode** (not reconstructable from an erased value) while Python/WASM
//! consume a self-describing [`fidius_core::Value`]. An enum (rather than
//! `Box<dyn PluginExecutor>`) lets the generic `call_method<I, O>` branch with
//! the concrete `I`/`O` in scope and serialise with each backend's native
//! currency — so the **cdylib path stays byte-identical** to before this
//! refactor (`bincode(input)` straight to the FFI; `Value` is never involved).

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;

use fidius_core::descriptor::PluginDescriptor;

use crate::error::{CallError, LoadError};
use crate::executor::cdylib::CdylibExecutor;
#[cfg(feature = "python")]
use crate::executor::python::Pyo3Executor;
#[cfg(feature = "wasm")]
use crate::executor::wasm::WasmComponentExecutor;
#[cfg(any(feature = "python", feature = "wasm"))]
use crate::executor::{PluginExecutor, ValueExecutor};
use crate::types::PluginInfo;

/// The execution backend behind a [`PluginHandle`].
///
/// One variant per runtime. Each executor is shared (`Arc`), so that
/// [`PluginHandle::call_method_async`] can give a `'static` future that owns
/// its executor (FIDIUS-T-0215).
enum Backend {
    Cdylib(Arc<CdylibExecutor>),
    /// `.py` package via `fidius-python`'s embedded interpreter. Only present
    /// when the `python` feature is enabled.
    #[cfg(feature = "python")]
    Python(Arc<Pyo3Executor>),
    /// `.wasm` component via wasmtime. Only present when the `wasm` feature is
    /// enabled.
    #[cfg(feature = "wasm")]
    Wasm(Arc<WasmComponentExecutor>),
}

/// A handle to a loaded plugin, ready for calling methods.
///
/// Holds the active execution backend. `call_method()` handles serialization,
/// dispatch, and cleanup; concurrent calls from multiple threads are safe as
/// long as the underlying plugin is thread-safe (the cdylib macro enforces
/// `&self`-only methods; the Python backend serialises through the GIL).
pub struct PluginHandle {
    backend: Backend,
}

impl PluginHandle {
    /// Create a `PluginHandle` from a freshly loaded cdylib plugin.
    pub fn from_loaded(plugin: crate::loader::LoadedPlugin) -> Self {
        Self {
            backend: Backend::Cdylib(Arc::new(CdylibExecutor::from_loaded(plugin))),
        }
    }

    /// Create a `PluginHandle` from a descriptor already registered in the
    /// current process's inventory (a `#[plugin_impl]` linked as a normal
    /// rlib). No dylib is loaded. Used by `Client::in_process(plugin_name)`.
    pub fn from_descriptor(desc: &'static PluginDescriptor) -> Result<Self, LoadError> {
        Ok(Self {
            backend: Backend::Cdylib(Arc::new(CdylibExecutor::from_descriptor(desc)?)),
        })
    }

    /// Construct a **configured** in-process plugin instance (FIDIUS-A-0006 /
    /// CI.2): serialize `config` and bind it once at construction. The plugin's
    /// `#[plugin_impl(Trait, config = C)]` `configure` constructor receives it;
    /// methods then close over it without re-passing. The config crosses the
    /// boundary exactly once, and N differently-configured instances can coexist.
    pub fn configure_in_process<C: Serialize>(
        desc: &'static PluginDescriptor,
        config: &C,
    ) -> Result<Self, LoadError> {
        let cfg = fidius_core::wire::serialize(config)
            .map_err(|e| LoadError::ConfigSerialization(e.to_string()))?;
        Ok(Self {
            backend: Backend::Cdylib(Arc::new(CdylibExecutor::from_descriptor_with_config(
                desc, &cfg,
            )?)),
        })
    }

    /// Construct a **configured** plugin instance from a DYNAMICALLY loaded
    /// cdylib — the dynamic-load analogue of [`Self::configure_in_process`]. A
    /// [`LoadedPlugin`](crate::loader::LoadedPlugin) from
    /// [`load_library`](crate::loader::load_library) / [`PluginHost::load`] is
    /// constructed with `config` bound once (the plugin's `#[plugin_impl(Trait,
    /// config = C)]` `configure` constructor receives it) instead of the
    /// singleton [`Self::from_loaded`] builds. This lets a host load a
    /// configured provider cdylib at runtime and bind N differently-configured
    /// instances from the same library. The config crosses the boundary exactly
    /// once, at construction.
    ///
    /// [`PluginHost::load`]: crate::PluginHost::load
    pub fn configure_from_loaded<C: Serialize>(
        plugin: crate::loader::LoadedPlugin,
        config: &C,
    ) -> Result<Self, LoadError> {
        let cfg = fidius_core::wire::serialize(config)
            .map_err(|e| LoadError::ConfigSerialization(e.to_string()))?;
        Ok(Self {
            backend: Backend::Cdylib(Arc::new(CdylibExecutor::from_loaded_with_config(
                plugin, &cfg,
            ))),
        })
    }

    /// Construct an instance with config bytes, and fail when the plugin gives
    /// none. A method call on a null instance would crash.
    pub(crate) fn construct_from_loaded(
        plugin: crate::loader::LoadedPlugin,
        cfg: &[u8],
    ) -> Result<Self, LoadError> {
        let executor = CdylibExecutor::from_loaded_with_config(plugin, cfg);
        if !executor.has_instance() {
            return Err(LoadError::ConfigRefused {
                name: executor.info().name.clone(),
            });
        }
        Ok(Self {
            backend: Backend::Cdylib(Arc::new(executor)),
        })
    }

    /// Look up a descriptor in the current process's inventory registry by
    /// `plugin_name` (the Rust struct name passed to `#[plugin_impl]`).
    pub fn find_in_process_descriptor(
        plugin_name: &str,
    ) -> Result<&'static PluginDescriptor, LoadError> {
        CdylibExecutor::find_in_process_descriptor(plugin_name)
    }

    /// Create a `PluginHandle` backed by a loaded Python plugin. `info` is
    /// built by the loader from the package manifest + interface descriptor.
    /// Only available with the `python` feature.
    #[cfg(feature = "python")]
    pub fn from_python(py: fidius_python::PythonPluginHandle, info: PluginInfo) -> Self {
        Self {
            backend: Backend::Python(Arc::new(Pyo3Executor::new(py, info))),
        }
    }

    /// Create a `PluginHandle` backed by a loaded WASM component. Only
    /// available with the `wasm` feature.
    #[cfg(feature = "wasm")]
    pub fn from_wasm(executor: WasmComponentExecutor) -> Self {
        Self {
            backend: Backend::Wasm(Arc::new(executor)),
        }
    }

    /// Check that the plugin has the interface `expected`, with each method where
    /// the host calls it (FIDIUS-T-0243). The typed client does this. Do it
    /// yourself before a call by index:
    ///
    /// ```ignore
    /// handle.check_interface(&my_api::__fidius_MyTrait::MyTrait_LAYOUT)?;
    /// ```
    ///
    /// It compares the name of the interface and its hash, and for a native
    /// plugin the place of each method. Python and WASM plugins find methods by
    /// name. One side can have more optional methods at the end. A native plugin
    /// from fidius 0.6.1 or earlier does not say where its methods are: this
    /// checks its name and hash only.
    ///
    /// # Errors
    ///
    /// [`LoadError::InterfaceNameMismatch`], [`LoadError::InterfaceHashMismatch`]
    /// or [`LoadError::MethodMoved`].
    pub fn check_interface(
        &self,
        expected: &fidius_core::descriptor::InterfaceLayout,
    ) -> Result<(), LoadError> {
        let ids = match &self.backend {
            Backend::Cdylib(e) => e.method_ids(),
            #[cfg(feature = "python")]
            Backend::Python(_) => None,
            #[cfg(feature = "wasm")]
            Backend::Wasm(_) => None,
        };
        check_layout(self.info(), ids, expected)
    }

    /// Call a plugin method by vtable index.
    ///
    /// Serializes the input with the backend's native wire (cdylib → bincode;
    /// Python/WASM → [`fidius_core::Value`]), dispatches, and decodes the
    /// result into `O`. No built-in timeout — see the `fidius` crate docs.
    pub fn call_method<I: Serialize, O: DeserializeOwned>(
        &self,
        index: usize,
        input: &I,
    ) -> Result<O, CallError> {
        match &self.backend {
            // cdylib: serialise the concrete type with bincode directly — byte
            // for byte what the plugin's shim decodes (no `Value` hop).
            Backend::Cdylib(e) => e.call_method(index, input),
            // python: cross via the self-describing `Value` currency.
            #[cfg(feature = "python")]
            Backend::Python(e) => {
                let args = fidius_core::to_value(input)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                let out = ValueExecutor::call(&**e, index, args)?;
                fidius_core::from_value(out)
                    .map_err(|err| CallError::Deserialization(err.to_string()))
            }
            // wasm: same self-describing `Value` currency as python.
            #[cfg(feature = "wasm")]
            Backend::Wasm(e) => {
                let args = fidius_core::to_value(input)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                let out = ValueExecutor::call(&**e, index, args)?;
                fidius_core::from_value(out)
                    .map_err(|err| CallError::Deserialization(err.to_string()))
            }
        }
    }

    /// Call a plugin method as a future the host awaits on its own tokio
    /// runtime (FIDIUS-A-0012 sections 1 and 7). Works on every backend; the
    /// sync [`Self::call_method`] does not change.
    ///
    /// The future is `Send` and owns what it needs (`'static`): a host can
    /// spawn it. Fidius has no timeout of its own: wrap the future in
    /// `tokio::time::timeout`; dropping it is the cancel. What a cancel does
    /// depends on the backend:
    ///
    /// | Backend | Path | Cancel on drop |
    /// |---|---|---|
    /// | Native, method with an async entry point | the plugin's own runtime; no host thread held while it awaits | yes, at the plugin's next await point |
    /// | Native, sync method | the sync call on a blocking thread | no: the call runs to its end |
    /// | WASM, WASI 0.3 `async func` export | wasmtime's concurrent call; no host thread held while the guest awaits | yes: the call's store is dropped |
    /// | WASM, WASI 0.2 (sync) export | wasmtime's async call; host I/O is async, guest code yields at each epoch tick | yes: the call's store is dropped |
    /// | Python | the sync call on a blocking thread | no: the call runs to its end |
    ///
    /// On a configured WASM instance, one call runs at a time, and a dropped
    /// call drops the instance's store: the next call builds it again from
    /// its saved config, so in-memory state is lost (FIDIUS-A-0012 section
    /// 4). See [`WasmComponentExecutor::call_async`] and
    /// [`CdylibExecutor::call_method_async`].
    #[cfg(feature = "async")]
    pub fn call_method_async<I, O>(
        &self,
        index: usize,
        input: &I,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<O, CallError>> + Send + 'static>>
    where
        I: Serialize,
        O: DeserializeOwned + Send + 'static,
    {
        match &self.backend {
            Backend::Cdylib(e) => Box::pin(e.call_method_async(index, input)),
            // WASM: the async guest call; the future owns the executor.
            #[cfg(feature = "wasm")]
            Backend::Wasm(e) => {
                let args = fidius_core::to_value(input)
                    .map_err(|err| CallError::Serialization(err.to_string()));
                let e = Arc::clone(e);
                Box::pin(async move {
                    let out = e.call_async(index, args?).await?;
                    fidius_core::from_value(out)
                        .map_err(|err| CallError::Deserialization(err.to_string()))
                })
            }
            // Python: methods stay sync (FIDIUS-A-0012 section 6). The sync
            // call runs on a blocking thread; no real cancel.
            #[cfg(feature = "python")]
            Backend::Python(e) => {
                let args = fidius_core::to_value(input)
                    .map_err(|err| CallError::Serialization(err.to_string()));
                let e = Arc::clone(e);
                Box::pin(async move {
                    let args = args?;
                    let out =
                        tokio::task::spawn_blocking(move || ValueExecutor::call(&*e, index, args))
                            .await
                            .unwrap_or_else(|err| {
                                Err(CallError::Panic(format!("blocking call failed: {err}")))
                            })?;
                    fidius_core::from_value(out)
                        .map_err(|err| CallError::Deserialization(err.to_string()))
                })
            }
        }
    }

    /// Start a server-streaming method call by vtable index (FIDIUS-I-0026).
    ///
    /// Returns a [`crate::stream::ChunkStream`] — a `futures::Stream` of
    /// `Result<Value, _>` the caller pulls with `.next().await`. Backpressure and
    /// cancellation are structural: a slow consumer parks the producer, and
    /// dropping the stream tears the producer down. All three backends stream:
    /// Python and WASM cross via the self-describing [`Value`] currency; cdylib
    /// crosses items as concrete bincode of the item type `O` and decodes them
    /// here (FIDIUS-T-0137).
    ///
    /// `O` is the stream's item type. Python/WASM ignore it (they're already
    /// `Value`-native); cdylib uses it to `bincode::<O>`-decode each item.
    #[cfg(feature = "streaming")]
    pub async fn call_streaming<I: Serialize, O: DeserializeOwned + Serialize>(
        &self,
        index: usize,
        input: &I,
    ) -> Result<crate::stream::ChunkStream, CallError> {
        match &self.backend {
            // cdylib: concrete bincode of the args (no `Value` hop), then the
            // iterator-handle streaming path (FIDIUS-I-0026 CS.1). Items also cross
            // as concrete bincode, decoded by `cdylib_stream_decode::<O>`.
            Backend::Cdylib(e) => {
                let input_bytes = fidius_core::wire::serialize(input)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                e.call_streaming_raw(index, &input_bytes, cdylib_stream_decode::<O>)
            }
            #[cfg(feature = "python")]
            Backend::Python(e) => {
                let args = fidius_core::to_value(input)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                crate::stream::StreamExecutor::call_streaming(&**e, index, args).await
            }
            #[cfg(feature = "wasm")]
            Backend::Wasm(e) => {
                let args = fidius_core::to_value(input)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                crate::stream::StreamExecutor::call_streaming(&**e, index, args).await
            }
        }
    }

    /// Start a **bidirectional** streaming call (FIDIUS-I-0032 / ADR-0010): the host
    /// produces `items` (the plugin's `Stream<In>` argument) and consumes the plugin's
    /// `Stream<Out>` return as the returned [`crate::stream::ChunkStream`]. Pulling the
    /// output drives the plugin, which pulls the input on demand — the synchronous
    /// lazy-pull composition. `args` are the non-stream arguments. `O` is the output
    /// item type. Wired for cdylib; WASM/Python are BD.3/BD.4.
    #[cfg(feature = "streaming")]
    pub async fn call_bidi_streaming<I, A, O>(
        &self,
        index: usize,
        items: impl IntoIterator<Item = I, IntoIter: Send + 'static>,
        args: &A,
    ) -> Result<crate::stream::ChunkStream, CallError>
    where
        I: Serialize + 'static,
        A: Serialize,
        O: DeserializeOwned + Serialize,
    {
        match &self.backend {
            // Lazy producer — items are encoded only as the plugin pulls them (T-0172).
            Backend::Cdylib(e) => {
                let handle = crate::client_stream::host_producer_handle_typed(items.into_iter());
                let arg_bytes = fidius_core::wire::serialize(args)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                // SAFETY: `handle` is a freshly-built, exclusively-owned producer.
                unsafe {
                    e.call_bidi_streaming_raw(index, handle, &arg_bytes, cdylib_stream_decode::<O>)
                }
            }
            #[cfg(feature = "python")]
            Backend::Python(e) => {
                // Python crosses via the self-describing `Value` currency, streamed lazily.
                let producer = lazy_json_producer(items);
                let arg_value = fidius_core::to_value(args)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                e.call_bidi_streaming(index, producer, arg_value)
            }
            #[cfg(feature = "wasm")]
            Backend::Wasm(e) => {
                let producer = lazy_bincode_producer(items);
                let arg_value = fidius_core::to_value(args)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                e.call_bidi_streaming(index, producer, arg_value).await
            }
        }
    }

    /// Call a `#[wire(raw)]` method: raw bytes in, raw bytes out, no bincode.
    pub fn call_method_raw(&self, index: usize, input: &[u8]) -> Result<Vec<u8>, CallError> {
        match &self.backend {
            Backend::Cdylib(e) => e.call_method_raw(index, input),
            #[cfg(feature = "python")]
            Backend::Python(e) => PluginExecutor::call_raw(&**e, index, input),
            #[cfg(feature = "wasm")]
            Backend::Wasm(e) => PluginExecutor::call_raw(&**e, index, input),
        }
    }

    /// Client-streaming raw call (FIDIUS-I-0030 CS2.2): pass the host's producer
    /// `handle` (built via [`crate::client_stream::host_producer_handle`]) and the
    /// bincode of the non-stream args; returns the bincode of the method's result.
    /// Wired for the cdylib backend; WASM/Python land in CS2.3/CS2.4. The typed
    /// `call_client_streaming` wrapper is CS2.5.
    ///
    /// # Safety
    /// `handle` must be a valid, exclusively-owned producer handle (e.g. from
    /// [`crate::client_stream::host_producer_handle`]); it is consumed by the call.
    #[cfg(feature = "streaming")]
    pub unsafe fn call_client_streaming_raw(
        &self,
        index: usize,
        handle: *mut fidius_core::stream_ffi::FidiusStreamHandle,
        input: &[u8],
    ) -> Result<Vec<u8>, CallError> {
        match &self.backend {
            // SAFETY: forwarded per this fn's contract.
            Backend::Cdylib(e) => unsafe { e.call_client_streaming_raw(index, handle, input) },
            #[cfg(feature = "python")]
            Backend::Python(_) => Err(CallError::Backend {
                runtime: "python".into(),
                message: "client-streaming is not yet wired for Python (FIDIUS-I-0030 CS2.4)"
                    .into(),
            }),
            #[cfg(feature = "wasm")]
            Backend::Wasm(_) => Err(CallError::Backend {
                runtime: "wasm".into(),
                message: "use the typed `call_client_streaming` for the WASM backend".into(),
            }),
        }
    }

    /// Typed client-streaming (FIDIUS-I-0030): the host produces `items` (the
    /// `Stream<T>` argument); the plugin pulls + consumes them and returns `O`.
    /// `args` are the method's non-stream arguments (a tuple). Wired for cdylib
    /// (in-process producer handle) and WASM (the `fidius:stream-pull` import);
    /// Python is CS2.4. The safe wrapper over the per-backend mechanisms.
    #[cfg(feature = "streaming")]
    pub fn call_client_streaming<I, A, O>(
        &self,
        method: usize,
        items: impl IntoIterator<Item = I, IntoIter: Send + 'static>,
        args: &A,
    ) -> Result<O, CallError>
    where
        I: Serialize + 'static,
        A: Serialize,
        O: DeserializeOwned,
    {
        match &self.backend {
            // cdylib: a lazy producer handle — each item is bincode-encoded only as the
            // plugin pulls it, so an unbounded input stays bounded in memory (T-0172).
            Backend::Cdylib(e) => {
                let handle = crate::client_stream::host_producer_handle_typed(items.into_iter());
                let arg_bytes = fidius_core::wire::serialize(args)
                    .map_err(|e| CallError::Serialization(e.to_string()))?;
                // SAFETY: `handle` is a freshly-built, exclusively-owned producer.
                let out = unsafe { e.call_client_streaming_raw(method, handle, &arg_bytes) }?;
                fidius_core::wire::deserialize(&out)
                    .map_err(|e| CallError::Deserialization(e.to_string()))
            }
            // WASM: same laziness — the boxed producer encodes on pull from the import.
            #[cfg(feature = "wasm")]
            Backend::Wasm(e) => {
                let producer = lazy_bincode_producer(items);
                let arg_value = fidius_core::to_value(args)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                let out = e.call_client_streaming(method, producer, arg_value)?;
                fidius_core::from_value(out)
                    .map_err(|err| CallError::Deserialization(err.to_string()))
            }
            // Python crosses via the self-describing `Value` currency, streamed lazily
            // (FIDIUS-T-0174) — each item is converted only as the Python iterator pulls it.
            #[cfg(feature = "python")]
            Backend::Python(e) => {
                let producer = lazy_json_producer(items);
                let arg_value = fidius_core::to_value(args)
                    .map_err(|err| CallError::Serialization(err.to_string()))?;
                let out = e.call_client_streaming(method, producer, arg_value)?;
                fidius_core::from_value(out)
                    .map_err(|err| CallError::Deserialization(err.to_string()))
            }
        }
    }

    /// Bind a host-function table (plugin → host callback channel) to a
    /// **WASM-backed** handle. The generated `<Trait>Binding::bind_wasm`
    /// resolves through this: `table` must be a process-lifetime table built
    /// by a `#[host_interface]`-generated binding (`<Trait>Binding::table`).
    /// The guest's `fidius:host-call` import gates every dispatch against
    /// the table's version + signature hash, so a mismatched surface fails
    /// with a typed error and can never mis-dispatch.
    ///
    /// Returns `LoadError::HostBindFailed` with
    /// [`fidius_core::host_ffi::BIND_ERR_WRONG_BACKEND`] for non-WASM
    /// backends — cdylib handles bind through `<Trait>Binding::bind` /
    /// `bind_plugin` (the dylib import registry) instead.
    ///
    /// # Safety
    /// `table` must be null or a valid, **process-lifetime**
    /// [`fidius_core::host_ffi::HostFunctionTable`] (e.g. the leaked table a
    /// generated `<Trait>Binding::table` builds); the backend retains it and
    /// dispatches through it for its remaining lifetime.
    #[cfg(feature = "wasm")]
    pub unsafe fn bind_wasm_host_table(
        &self,
        table: *const fidius_core::host_ffi::HostFunctionTable,
    ) -> Result<(), LoadError> {
        match &self.backend {
            // SAFETY: forwarded per this fn's contract.
            Backend::Wasm(e) => unsafe { e.bind_host_table(table) },
            _ => {
                use fidius_core::host_ffi::{bind_status_message, BIND_ERR_WRONG_BACKEND};
                let interface = if table.is_null() {
                    "<null>".to_string()
                } else {
                    // SAFETY: non-null table per the bind contract.
                    unsafe { std::ffi::CStr::from_ptr((*table).interface_name) }
                        .to_str()
                        .unwrap_or("<invalid>")
                        .to_string()
                };
                Err(LoadError::HostBindFailed {
                    interface,
                    code: BIND_ERR_WRONG_BACKEND,
                    message: bind_status_message(BIND_ERR_WRONG_BACKEND).to_string(),
                })
            }
        }
    }

    /// Check if an optional method is supported (capability bit set).
    /// Returns `false` for `bit >= 64`.
    pub fn has_capability(&self, bit: u32) -> bool {
        if bit >= 64 {
            return false;
        }
        self.info().capabilities & (1u64 << bit) != 0
    }

    /// Access the plugin's owned metadata.
    pub fn info(&self) -> &PluginInfo {
        match &self.backend {
            Backend::Cdylib(e) => e.info(),
            #[cfg(feature = "python")]
            Backend::Python(e) => PluginExecutor::info(&**e),
            #[cfg(feature = "wasm")]
            Backend::Wasm(e) => PluginExecutor::info(&**e),
        }
    }

    /// Static `#[method_meta(...)]` key/value metadata for the given method,
    /// in declaration order. Empty for out-of-range ids, for interfaces that
    /// declared none, and for backends without descriptor metadata.
    pub fn method_metadata(&self, method_id: u32) -> Vec<(&str, &str)> {
        match &self.backend {
            Backend::Cdylib(e) => e.method_metadata(method_id),
            // Python/WASM plugins carry no descriptor-level method metadata.
            #[cfg(feature = "python")]
            Backend::Python(_) => Vec::new(),
            #[cfg(feature = "wasm")]
            Backend::Wasm(_) => Vec::new(),
        }
    }

    /// Static `#[trait_meta(...)]` key/value metadata declared on the trait.
    /// Empty when none was declared or for backends without descriptor metadata.
    pub fn trait_metadata(&self) -> Vec<(&str, &str)> {
        match &self.backend {
            Backend::Cdylib(e) => e.trait_metadata(),
            #[cfg(feature = "python")]
            Backend::Python(_) => Vec::new(),
            #[cfg(feature = "wasm")]
            Backend::Wasm(_) => Vec::new(),
        }
    }
}

/// The check of [`PluginHandle::check_interface`]. `ids`: the methods of a
/// native plugin, by their place.
pub(crate) fn check_layout(
    info: &PluginInfo,
    ids: Option<&[u64]>,
    expected: &fidius_core::descriptor::InterfaceLayout,
) -> Result<(), LoadError> {
    if info.interface_name != expected.name {
        return Err(LoadError::InterfaceNameMismatch {
            plugin: info.name.clone(),
            got: info.interface_name.clone(),
            expected: expected.name.to_string(),
        });
    }
    if info.interface_hash != expected.hash {
        return Err(LoadError::InterfaceHashMismatch {
            got: info.interface_hash,
            expected: expected.hash,
        });
    }
    match ids.and_then(|ids| expected.first_moved(ids)) {
        Some((index, method)) => Err(LoadError::MethodMoved {
            plugin: info.name.clone(),
            method: method.to_string(),
            index,
        }),
        None => Ok(()),
    }
}

/// Per-item decoder for the cdylib streaming fast path (FIDIUS-T-0137): each item
/// crosses as concrete `bincode(O)` (byte-identical to the unary cdylib wire), so
/// we `wire::deserialize::<O>` then lift to a `Value`. This is the `decode_item`
/// fn pointer the typed caller hands to [`CdylibExecutor::call_streaming_raw`] —
/// `O` is monomorphised in by `call_streaming::<_, O>`.
#[cfg(feature = "streaming")]
fn cdylib_stream_decode<O: DeserializeOwned + Serialize>(
    bytes: &[u8],
) -> Result<fidius_core::Value, CallError> {
    let item: O = fidius_core::wire::deserialize(bytes)
        .map_err(|e| CallError::Deserialization(e.to_string()))?;
    fidius_core::to_value(&item).map_err(|e| CallError::Serialization(e.to_string()))
}

/// A lazy, boxed bincode producer for the WASM client/bidi streaming input path: each
/// item is bincode-encoded only when the guest's `fidius:stream-pull` import pulls it
/// (FIDIUS-T-0172), so an unbounded input stays bounded in host memory. An item that fails
/// to encode is skipped (bincode of a `Serialize` type is effectively infallible, and a
/// panic must not cross the host→guest call).
#[cfg(all(feature = "streaming", feature = "wasm"))]
fn lazy_bincode_producer<I: Serialize + 'static>(
    items: impl IntoIterator<Item = I, IntoIter: Send + 'static>,
) -> Box<dyn Iterator<Item = Vec<u8>> + Send> {
    Box::new(
        items
            .into_iter()
            .filter_map(|i| fidius_core::wire::serialize(&i).ok()),
    )
}

/// A lazy, boxed producer of `Value`-shaped JSON for the Python client/bidi streaming
/// input path (FIDIUS-T-0174): each item is converted (`I` → `Value` → `serde_json`) only
/// as the Python iterator pulls it, so an unbounded input stays bounded in host memory. An
/// item that fails to convert is skipped (effectively infallible for real types; a panic
/// must not cross into the interpreter).
#[cfg(all(feature = "streaming", feature = "python"))]
fn lazy_json_producer<I: Serialize + 'static>(
    items: impl IntoIterator<Item = I, IntoIter: Send + 'static>,
) -> Box<dyn Iterator<Item = serde_json::Value> + Send> {
    Box::new(items.into_iter().filter_map(|i| {
        fidius_core::to_value(&i)
            .ok()
            .and_then(|v| serde_json::to_value(v).ok())
    }))
}
