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

//! `CdylibExecutor` — the cdylib execution backend: vtable/FFI dispatch with
//! the bincode wire format.
//!
//! This is the original `PluginHandle` dispatch logic, moved behind the
//! [`crate::executor::PluginExecutor`] seam (FIDIUS-I-0021). It keeps its own
//! generic `call_method<I, O>` so the cdylib typed path serializes the concrete
//! type with bincode **directly** — `Value` is never involved, so the bytes the
//! plugin decodes are byte-identical to pre-refactor. The public-facing
//! [`crate::handle::PluginHandle`] wraps this in an enum alongside the Python
//! (and future WASM) backends.

use std::ffi::c_void;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;

use fidius_core::descriptor::{BufferStrategyKind, PluginDescriptor};
use fidius_core::status::*;
use fidius_core::wire;
use fidius_core::PluginError;

use crate::arena::{acquire_arena, grow_arena, release_arena, DEFAULT_ARENA_CAPACITY};
use crate::error::{CallError, LoadError};
use crate::executor::PluginExecutor;
use crate::types::PluginInfo;

/// Type alias for the PluginAllocated FFI function pointer signature.
/// FIDIUS-A-0006: every method takes the instance pointer first.
type FfiFn = unsafe extern "C" fn(*mut c_void, *const u8, u32, *mut *mut u8, *mut u32) -> i32;

/// Type alias for the Arena FFI function pointer signature.
type ArenaFn =
    unsafe extern "C" fn(*mut c_void, *const u8, u32, *mut u8, u32, *mut u32, *mut u32) -> i32;

/// Construct the plugin instance via the descriptor's `construct` (FIDIUS-A-0006).
/// Empty config bytes = the zero-config / singleton case (CI.1; typed config is CI.2).
///
/// # Safety
/// `descriptor` must point to a valid `PluginDescriptor`.
unsafe fn construct_instance(descriptor: *const PluginDescriptor, cfg: &[u8]) -> *mut c_void {
    match (*descriptor).construct {
        Some(ctor) => ctor(cfg.as_ptr(), cfg.len() as u32),
        None => std::ptr::null_mut(),
    }
}

/// A handle to a loaded plugin, ready for calling methods.
///
/// Holds an `Arc<PluginLibrary>` to keep the dylib loaded as long as any
/// handle exists.
/// Call methods via `call_method()` which handles serialization, FFI, and cleanup.
///
/// `CdylibExecutor` is `Send + Sync`. Plugin methods take `&self` (enforced by
/// the macro), so concurrent calls from multiple threads are safe as long as
/// the plugin implementation is thread-safe internally.
pub struct CdylibExecutor {
    /// Keeps the library alive for dylib-loaded plugins. `None` for in-process
    /// handles built via [`CdylibExecutor::from_descriptor`] — in-process plugins
    /// live in the current binary's address space and don't need Arc-tracking.
    _library: Option<Arc<crate::loader::PluginLibrary>>,
    /// Pointer to the `#[repr(C)]` vtable struct in the loaded library.
    vtable: *const c_void,
    /// Pointer to the full descriptor in library memory. Used by metadata
    /// accessors to read `method_metadata` / `trait_metadata`. Valid for the
    /// handle's lifetime via `_library` Arc (or forever for in-process).
    descriptor: *const PluginDescriptor,
    /// Free function for plugin-allocated output buffers.
    free_buffer: Option<unsafe extern "C" fn(*mut u8, usize)>,
    /// Capability bitfield for optional method support.
    capabilities: u64,
    /// Total number of methods in the vtable.
    method_count: u32,
    /// Owned plugin metadata.
    info: PluginInfo,
    /// The plugin instance this handle owns (FIDIUS-A-0006), returned by the
    /// descriptor's `construct` and passed to every vtable method. Freed via
    /// `destroy` on drop. Null only for a malformed/legacy descriptor.
    instance: *mut c_void,
    /// Destructor for `instance` (from the descriptor).
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
}

// SAFETY: CdylibExecutor is Send + Sync because:
// - vtable and free_buffer are function pointers to static code in the loaded library
// - Arc<PluginLibrary> is Send + Sync and ensures the library stays loaded
// - All access through call_method is read-only (no mutation of handle state)
//
// Plugin implementations must be thread-safe (&self methods, no &mut self)
// if the CdylibExecutor is shared across threads. This is enforced at compile
// time by the #[plugin_interface] macro which rejects &mut self methods.
unsafe impl Send for CdylibExecutor {}
unsafe impl Sync for CdylibExecutor {}

impl Drop for CdylibExecutor {
    fn drop(&mut self) {
        // Release the plugin instance this handle owns (FIDIUS-A-0006).
        if let Some(destroy) = self.destroy {
            if !self.instance.is_null() {
                unsafe { destroy(self.instance) };
            }
        }
    }
}

impl CdylibExecutor {
    /// Create a new CdylibExecutor. Crate-private — use `from_loaded()` instead.
    #[allow(dead_code)]
    pub(crate) fn new(
        library: Arc<crate::loader::PluginLibrary>,
        vtable: *const c_void,
        descriptor: *const PluginDescriptor,
        free_buffer: Option<unsafe extern "C" fn(*mut u8, usize)>,
        capabilities: u64,
        method_count: u32,
        info: PluginInfo,
    ) -> Self {
        let instance = unsafe { construct_instance(descriptor, &[]) };
        let destroy = unsafe { (*descriptor).destroy };
        Self {
            _library: Some(library),
            vtable,
            descriptor,
            free_buffer,
            capabilities,
            method_count,
            info,
            instance,
            destroy,
        }
    }

    /// Create a CdylibExecutor from a LoadedPlugin.
    pub fn from_loaded(plugin: crate::loader::LoadedPlugin) -> Self {
        Self::from_loaded_with_config(plugin, &[])
    }

    /// Like [`Self::from_loaded`] but binds serialized `cfg` config bytes at
    /// construction — the DYNAMIC *configured* path (FIDIUS-A-0006 / CI.2). A
    /// `#[plugin_impl(Trait, config = C)]` loaded from a dylib whose `configure`
    /// constructor receives the bound config once; methods then close over it
    /// without re-passing. `cfg` is bincode of the plugin's config type; empty
    /// (`&[]`) reproduces [`Self::from_loaded`]'s singleton construction. This is
    /// the dynamic-load analogue of [`Self::from_descriptor_with_config`].
    pub fn from_loaded_with_config(plugin: crate::loader::LoadedPlugin, cfg: &[u8]) -> Self {
        let instance = unsafe { construct_instance(plugin.descriptor, cfg) };
        let destroy = unsafe { (*plugin.descriptor).destroy };
        Self {
            _library: Some(plugin.library),
            vtable: plugin.vtable,
            descriptor: plugin.descriptor,
            free_buffer: plugin.free_buffer,
            capabilities: plugin.info.capabilities,
            method_count: plugin.method_count,
            info: plugin.info,
            instance,
            destroy,
        }
    }

    /// Whether the plugin made an instance.
    pub(crate) fn has_instance(&self) -> bool {
        !self.instance.is_null()
    }

    /// Create a CdylibExecutor from a plugin descriptor already registered in
    /// the current process's inventory (via a `#[plugin_impl]` linked into
    /// the current binary as a normal rlib). No dylib is loaded — the
    /// descriptor's vtable points at code in the current binary.
    ///
    /// Used by the generated `Client::in_process(plugin_name)` constructor.
    /// Host applications normally use [`CdylibExecutor::from_loaded`] instead.
    pub fn from_descriptor(desc: &'static PluginDescriptor) -> Result<Self, LoadError> {
        Self::from_descriptor_with_config(desc, &[])
    }

    /// Like [`Self::from_descriptor`] but constructs the instance from serialized
    /// config bytes (FIDIUS-A-0006 / CI.2) — the in-process *configured* path.
    /// `cfg` is bincode of the plugin's config type (empty = the singleton).
    pub fn from_descriptor_with_config(
        desc: &'static PluginDescriptor,
        cfg: &[u8],
    ) -> Result<Self, LoadError> {
        let info = PluginInfo {
            name: unsafe { desc.plugin_name_str() }.to_string(),
            interface_name: unsafe { desc.interface_name_str() }.to_string(),
            interface_hash: desc.interface_hash,
            interface_version: desc.interface_version,
            capabilities: desc.capabilities,
            buffer_strategy: desc
                .buffer_strategy_kind()
                .map_err(|v| LoadError::UnknownBufferStrategy { value: v })?,
            runtime: crate::types::PluginRuntimeKind::Cdylib,
        };
        let descriptor = desc as *const PluginDescriptor;
        let instance = unsafe { construct_instance(descriptor, cfg) };
        Ok(Self {
            _library: None,
            vtable: desc.vtable,
            descriptor,
            free_buffer: desc.free_buffer,
            capabilities: desc.capabilities,
            method_count: desc.method_count,
            info,
            instance,
            destroy: desc.destroy,
        })
    }

    /// Look up a descriptor in the current process's inventory registry by
    /// `plugin_name` (the Rust struct name that was passed to `#[plugin_impl]`).
    /// Returns `LoadError::PluginNotFound` if no descriptor has that name.
    ///
    /// The returned reference has `'static` lifetime because descriptors
    /// emitted by `#[plugin_impl]` live in the binary's `.rodata`.
    pub fn find_in_process_descriptor(
        plugin_name: &str,
    ) -> Result<&'static PluginDescriptor, LoadError> {
        let reg = fidius_core::registry::get_registry();
        for i in 0..reg.plugin_count as usize {
            let desc_ptr = unsafe { *reg.descriptors.add(i) };
            let desc = unsafe { &*desc_ptr };
            if unsafe { desc.plugin_name_str() } == plugin_name {
                return Ok(desc);
            }
        }
        Err(LoadError::PluginNotFound {
            name: plugin_name.to_string(),
        })
    }

    /// The identifier of the method in each vtable slot. `None` for a plugin
    /// from fidius 0.6.1 or earlier.
    pub(crate) fn method_ids(&self) -> Option<&[u64]> {
        // SAFETY: the descriptor is valid while this handle keeps its library.
        unsafe { (*self.descriptor).method_ids() }
    }

    /// Call a plugin method by vtable index.
    ///
    /// Serializes the input, calls the FFI function pointer at the given index,
    /// checks the status code, deserializes the output, and frees the plugin-allocated buffer.
    ///
    /// # Arguments
    /// * `index` - The method index in the vtable (0-based, in declaration order)
    /// * `input` - The input argument to serialize and pass to the plugin
    ///
    /// # No timeout
    ///
    /// This call runs synchronously on the calling thread and has no built-in
    /// timeout or cancellation. A misbehaving plugin will block the caller
    /// indefinitely. See the `fidius` crate top-level docs ("What fidius
    /// does not provide") for the rationale and the recommended consumer-side
    /// mitigation.
    pub fn call_method<I: Serialize, O: DeserializeOwned>(
        &self,
        index: usize,
        input: &I,
    ) -> Result<O, CallError> {
        // Bounds check: ensure index is within the vtable
        if index >= self.method_count as usize {
            return Err(CallError::InvalidMethodIndex {
                index,
                count: self.method_count,
            });
        }

        let input_bytes =
            wire::serialize(input).map_err(|e| CallError::Serialization(e.to_string()))?;
        self.call_bytes(index, &input_bytes)
    }

    /// The sync call with input already encoded: by buffer strategy.
    fn call_bytes<O: DeserializeOwned>(
        &self,
        index: usize,
        input_bytes: &[u8],
    ) -> Result<O, CallError> {
        match self.info.buffer_strategy {
            BufferStrategyKind::PluginAllocated => self.call_plugin_allocated(index, input_bytes),
            BufferStrategyKind::Arena => self.call_arena(index, input_bytes),
        }
    }

    /// Call a plugin method whose argument and successful return value are
    /// raw bytes — bypassing bincode on both sides. Used by methods declared
    /// with `#[wire(raw)]` on the interface trait.
    ///
    /// Errors and panic messages still use bincode (small typed payloads).
    /// Returns the success bytes on `Ok`, or a `CallError::Plugin(_)` whose
    /// inner `PluginError` was bincode-decoded from the plugin's error payload.
    ///
    /// Same no-timeout caveat as [`Self::call_method`].
    pub fn call_method_raw(&self, index: usize, input: &[u8]) -> Result<Vec<u8>, CallError> {
        if index >= self.method_count as usize {
            return Err(CallError::InvalidMethodIndex {
                index,
                count: self.method_count,
            });
        }
        match self.info.buffer_strategy {
            BufferStrategyKind::PluginAllocated => self.call_plugin_allocated_raw(index, input),
            BufferStrategyKind::Arena => self.call_arena_raw(index, input),
        }
    }

    /// PluginAllocated path: plugin allocates an output buffer via
    /// `Box::into_raw(Box<[u8]>)`, host deserializes and calls free_buffer.
    fn call_plugin_allocated<O: DeserializeOwned>(
        &self,
        index: usize,
        input_bytes: &[u8],
    ) -> Result<O, CallError> {
        // Read the slot as `Option<fn>`: an optional method the plugin did not
        // implement has a NULL vtable slot — never call into it (would segfault).
        let fn_ptr = match unsafe { *(self.vtable as *const Option<FfiFn>).add(index) } {
            Some(f) => f,
            None => return Err(CallError::NotImplemented { bit: index as u32 }),
        };

        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: u32 = 0;

        let status = unsafe {
            fn_ptr(
                self.instance,
                input_bytes.as_ptr(),
                input_bytes.len() as u32,
                &mut out_ptr,
                &mut out_len,
            )
        };

        match status {
            STATUS_OK => {}
            STATUS_BUFFER_TOO_SMALL => return Err(CallError::BufferTooSmall),
            STATUS_SERIALIZATION_ERROR => {
                return Err(CallError::Serialization("FFI serialization failed".into()))
            }
            STATUS_PLUGIN_ERROR => {
                if !out_ptr.is_null() && out_len > 0 {
                    let output_slice =
                        unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
                    let plugin_err: PluginError = wire::deserialize(output_slice)
                        .map_err(|e| CallError::Deserialization(e.to_string()))?;

                    if let Some(free) = self.free_buffer {
                        unsafe { free(out_ptr, out_len as usize) };
                    }

                    return Err(CallError::Plugin(plugin_err));
                }
                return Err(CallError::Plugin(PluginError::new(
                    "UNKNOWN",
                    "plugin returned error but no error data",
                )));
            }
            STATUS_PANIC => {
                let msg = if !out_ptr.is_null() && out_len > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
                    let msg = wire::deserialize::<String>(slice)
                        .unwrap_or_else(|_| "unknown panic".into());
                    if let Some(free) = self.free_buffer {
                        unsafe { free(out_ptr, out_len as usize) };
                    }
                    msg
                } else {
                    "unknown panic".into()
                };
                return Err(CallError::Panic(msg));
            }
            _ => return Err(CallError::UnknownStatus { code: status }),
        }

        if out_ptr.is_null() {
            return Err(CallError::Serialization(
                "plugin returned null output buffer".into(),
            ));
        }

        let output_slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
        let result: Result<O, CallError> =
            wire::deserialize(output_slice).map_err(|e| CallError::Deserialization(e.to_string()));

        if let Some(free) = self.free_buffer {
            unsafe { free(out_ptr, out_len as usize) };
        }

        result
    }

    /// Arena path: host supplies a buffer from the thread-local pool. If the
    /// plugin reports `STATUS_BUFFER_TOO_SMALL`, grow the buffer to the
    /// requested size and retry exactly once (second too-small would indicate
    /// a misbehaving plugin — bail with `CallError::BufferTooSmall`).
    fn call_arena<O: DeserializeOwned>(
        &self,
        index: usize,
        input_bytes: &[u8],
    ) -> Result<O, CallError> {
        let fn_ptr = match unsafe { *(self.vtable as *const Option<ArenaFn>).add(index) } {
            Some(f) => f,
            None => return Err(CallError::NotImplemented { bit: index as u32 }),
        };

        let mut arena = acquire_arena(DEFAULT_ARENA_CAPACITY);
        let mut out_offset: u32 = 0;
        let mut out_len: u32 = 0;
        let mut retried = false;

        let status = loop {
            let s = unsafe {
                fn_ptr(
                    self.instance,
                    input_bytes.as_ptr(),
                    input_bytes.len() as u32,
                    arena.as_mut_ptr(),
                    arena.len() as u32,
                    &mut out_offset,
                    &mut out_len,
                )
            };
            if s == STATUS_BUFFER_TOO_SMALL && !retried {
                // Plugin wrote the needed size into out_len. Grow and retry once.
                let needed = out_len as usize;
                grow_arena(&mut arena, needed);
                retried = true;
                continue;
            }
            break s;
        };

        match status {
            STATUS_OK => {
                let start = out_offset as usize;
                let end = start + out_len as usize;
                if end > arena.len() {
                    release_arena(arena);
                    return Err(CallError::Serialization(
                        "plugin reported out_offset/out_len outside arena".into(),
                    ));
                }
                let result = wire::deserialize(&arena[start..end])
                    .map_err(|e| CallError::Deserialization(e.to_string()));
                release_arena(arena);
                result
            }
            STATUS_BUFFER_TOO_SMALL => {
                release_arena(arena);
                Err(CallError::BufferTooSmall)
            }
            STATUS_SERIALIZATION_ERROR => {
                release_arena(arena);
                Err(CallError::Serialization("FFI serialization failed".into()))
            }
            STATUS_PLUGIN_ERROR => {
                let start = out_offset as usize;
                let end = start + out_len as usize;
                let plugin_err = if out_len > 0 && end <= arena.len() {
                    wire::deserialize::<PluginError>(&arena[start..end]).unwrap_or_else(|_| {
                        PluginError::new("UNKNOWN", "plugin returned malformed error")
                    })
                } else {
                    PluginError::new("UNKNOWN", "plugin returned error but no error data")
                };
                release_arena(arena);
                Err(CallError::Plugin(plugin_err))
            }
            STATUS_PANIC => {
                // Arena strategy's panic path returns out_len = 0 (the arena
                // might be too small for the panic message). Host can't
                // recover a message; report an opaque panic.
                release_arena(arena);
                Err(CallError::Panic(
                    "plugin panicked (message not transmitted via Arena strategy)".into(),
                ))
            }
            code => {
                release_arena(arena);
                Err(CallError::UnknownStatus { code })
            }
        }
    }

    /// PluginAllocated raw path — same FFI shape as `call_plugin_allocated`,
    /// but the success buffer is returned to the caller as-is rather than
    /// fed to bincode.
    fn call_plugin_allocated_raw(
        &self,
        index: usize,
        input_bytes: &[u8],
    ) -> Result<Vec<u8>, CallError> {
        // Read the slot as `Option<fn>`: an optional method the plugin did not
        // implement has a NULL vtable slot — never call into it (would segfault).
        let fn_ptr = match unsafe { *(self.vtable as *const Option<FfiFn>).add(index) } {
            Some(f) => f,
            None => return Err(CallError::NotImplemented { bit: index as u32 }),
        };

        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: u32 = 0;

        let status = unsafe {
            fn_ptr(
                self.instance,
                input_bytes.as_ptr(),
                input_bytes.len() as u32,
                &mut out_ptr,
                &mut out_len,
            )
        };

        match status {
            STATUS_OK => {}
            STATUS_BUFFER_TOO_SMALL => return Err(CallError::BufferTooSmall),
            STATUS_SERIALIZATION_ERROR => {
                return Err(CallError::Serialization("FFI serialization failed".into()))
            }
            STATUS_PLUGIN_ERROR => {
                if !out_ptr.is_null() && out_len > 0 {
                    let output_slice =
                        unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
                    let plugin_err: PluginError = wire::deserialize(output_slice)
                        .map_err(|e| CallError::Deserialization(e.to_string()))?;
                    if let Some(free) = self.free_buffer {
                        unsafe { free(out_ptr, out_len as usize) };
                    }
                    return Err(CallError::Plugin(plugin_err));
                }
                return Err(CallError::Plugin(PluginError::new(
                    "UNKNOWN",
                    "plugin returned error but no error data",
                )));
            }
            STATUS_PANIC => {
                let msg = if !out_ptr.is_null() && out_len > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
                    let msg = wire::deserialize::<String>(slice)
                        .unwrap_or_else(|_| "unknown panic".into());
                    if let Some(free) = self.free_buffer {
                        unsafe { free(out_ptr, out_len as usize) };
                    }
                    msg
                } else {
                    "unknown panic".into()
                };
                return Err(CallError::Panic(msg));
            }
            _ => return Err(CallError::UnknownStatus { code: status }),
        }

        if out_ptr.is_null() {
            return Err(CallError::Serialization(
                "plugin returned null output buffer".into(),
            ));
        }

        // Copy the success bytes into a Vec, then free the plugin's buffer.
        // This matches the existing Box<[u8]> ownership contract — the plugin
        // owns the memory until `free_buffer` is called.
        let output_slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
        let result = output_slice.to_vec();

        if let Some(free) = self.free_buffer {
            unsafe { free(out_ptr, out_len as usize) };
        }

        Ok(result)
    }

    /// Client-streaming raw call (FIDIUS-I-0030 CS2.2). The vtable slot is a
    /// `ClientStreamFn` that also takes the host's producer `handle`, from which
    /// the plugin pulls its `Stream<T>` argument. `input_bytes` is the bincode of
    /// the **non-stream** args; the bincode of the method's result is returned. The
    /// plugin's consumer frees `handle` via its `drop_fn` — the host must not.
    ///
    /// # Safety
    /// `handle` must be a valid, exclusively-owned producer handle (e.g. from
    /// [`crate::client_stream::host_producer_handle`]); it is consumed by the call.
    #[cfg(feature = "streaming")]
    pub unsafe fn call_client_streaming_raw(
        &self,
        index: usize,
        handle: *mut fidius_core::stream_ffi::FidiusStreamHandle,
        input_bytes: &[u8],
    ) -> Result<Vec<u8>, CallError> {
        if index >= self.method_count as usize {
            return Err(CallError::InvalidMethodIndex {
                index,
                count: self.method_count,
            });
        }
        type ClientStreamFn = unsafe extern "C" fn(
            *mut c_void,
            *mut fidius_core::stream_ffi::FidiusStreamHandle,
            *const u8,
            u32,
            *mut *mut u8,
            *mut u32,
        ) -> i32;
        let fn_ptr = match unsafe { *(self.vtable as *const Option<ClientStreamFn>).add(index) } {
            Some(f) => f,
            None => return Err(CallError::NotImplemented { bit: index as u32 }),
        };

        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: u32 = 0;
        let status = unsafe {
            fn_ptr(
                self.instance,
                handle,
                input_bytes.as_ptr(),
                input_bytes.len() as u32,
                &mut out_ptr,
                &mut out_len,
            )
        };

        match status {
            STATUS_OK => {}
            STATUS_SERIALIZATION_ERROR => {
                return Err(CallError::Serialization("FFI serialization failed".into()))
            }
            STATUS_PLUGIN_ERROR => {
                let err = if !out_ptr.is_null() && out_len > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
                    let pe: PluginError = wire::deserialize(slice)
                        .unwrap_or_else(|_| PluginError::new("UNKNOWN", "plugin error"));
                    if let Some(free) = self.free_buffer {
                        unsafe { free(out_ptr, out_len as usize) };
                    }
                    pe
                } else {
                    PluginError::new("UNKNOWN", "plugin returned error but no data")
                };
                return Err(CallError::Plugin(err));
            }
            STATUS_PANIC => {
                let msg = if !out_ptr.is_null() && out_len > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
                    let m = wire::deserialize::<String>(slice)
                        .unwrap_or_else(|_| "unknown panic".into());
                    if let Some(free) = self.free_buffer {
                        unsafe { free(out_ptr, out_len as usize) };
                    }
                    m
                } else {
                    "unknown panic".into()
                };
                return Err(CallError::Panic(msg));
            }
            _ => return Err(CallError::UnknownStatus { code: status }),
        }

        if out_ptr.is_null() {
            return Err(CallError::Serialization(
                "plugin returned null output buffer".into(),
            ));
        }
        let result = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) }.to_vec();
        if let Some(free) = self.free_buffer {
            unsafe { free(out_ptr, out_len as usize) };
        }
        Ok(result)
    }

    /// Arena raw path — same FFI shape as `call_arena`, success bytes
    /// returned as a `Vec<u8>` copied out of the arena.
    fn call_arena_raw(&self, index: usize, input_bytes: &[u8]) -> Result<Vec<u8>, CallError> {
        let fn_ptr = match unsafe { *(self.vtable as *const Option<ArenaFn>).add(index) } {
            Some(f) => f,
            None => return Err(CallError::NotImplemented { bit: index as u32 }),
        };

        let mut arena = acquire_arena(DEFAULT_ARENA_CAPACITY);
        let mut out_offset: u32 = 0;
        let mut out_len: u32 = 0;
        let mut retried = false;

        let status = loop {
            let s = unsafe {
                fn_ptr(
                    self.instance,
                    input_bytes.as_ptr(),
                    input_bytes.len() as u32,
                    arena.as_mut_ptr(),
                    arena.len() as u32,
                    &mut out_offset,
                    &mut out_len,
                )
            };
            if s == STATUS_BUFFER_TOO_SMALL && !retried {
                let needed = out_len as usize;
                grow_arena(&mut arena, needed);
                retried = true;
                continue;
            }
            break s;
        };

        match status {
            STATUS_OK => {
                let start = out_offset as usize;
                let end = start + out_len as usize;
                if end > arena.len() {
                    release_arena(arena);
                    return Err(CallError::Serialization(
                        "plugin reported out_offset/out_len outside arena".into(),
                    ));
                }
                let result = arena[start..end].to_vec();
                release_arena(arena);
                Ok(result)
            }
            STATUS_BUFFER_TOO_SMALL => {
                release_arena(arena);
                Err(CallError::BufferTooSmall)
            }
            STATUS_SERIALIZATION_ERROR => {
                release_arena(arena);
                Err(CallError::Serialization("FFI serialization failed".into()))
            }
            STATUS_PLUGIN_ERROR => {
                let start = out_offset as usize;
                let end = start + out_len as usize;
                let plugin_err = if out_len > 0 && end <= arena.len() {
                    wire::deserialize::<PluginError>(&arena[start..end]).unwrap_or_else(|_| {
                        PluginError::new("UNKNOWN", "plugin returned malformed error")
                    })
                } else {
                    PluginError::new("UNKNOWN", "plugin returned error but no error data")
                };
                release_arena(arena);
                Err(CallError::Plugin(plugin_err))
            }
            STATUS_PANIC => {
                release_arena(arena);
                Err(CallError::Panic(
                    "plugin panicked (message not transmitted via Arena strategy)".into(),
                ))
            }
            code => {
                release_arena(arena);
                Err(CallError::UnknownStatus { code })
            }
        }
    }

    /// Start a server-streaming cdylib call (FIDIUS-I-0026 CS.1). `input_bytes`
    /// is the **concrete bincode** of the args tuple (the cdylib path never goes
    /// through `Value` — same as `call_method`), so the caller serialises with
    /// `wire::serialize` directly.
    ///
    /// Calls the streaming method's vtable slot (an *init* shim with the ordinary
    /// `FfiFn` shape) to obtain a `FidiusStreamHandle`, then pumps `next()` on a
    /// dedicated thread (cdylib is synchronous) into a bounded channel →
    /// `ChunkStream`. The pump owns **one reusable buffer** the guest writes each
    /// item into (FIDIUS-T-0138 arena-style `next`) — so there's no per-item heap
    /// alloc and no `free_buffer` crossing, just one `next` call per item. Each
    /// item crosses as **concrete bincode** and is turned into a `Value` by the
    /// caller-supplied `decode_item` (`wire::deserialize::<O>` + `to_value`,
    /// FIDIUS-T-0137). Dropping the stream runs the guest's `drop_fn` (cancel).
    #[cfg(feature = "streaming")]
    pub fn call_streaming_raw(
        &self,
        index: usize,
        input_bytes: &[u8],
        decode_item: fn(&[u8]) -> Result<fidius_core::Value, CallError>,
    ) -> Result<crate::stream::ChunkStream, CallError> {
        if index >= self.method_count as usize {
            return Err(CallError::InvalidMethodIndex {
                index,
                count: self.method_count,
            });
        }

        // init: the streaming method's vtable slot (FfiFn shape) → handle. Guard
        // the null slot of an unimplemented optional method.
        let init = match unsafe { *(self.vtable as *const Option<FfiFn>).add(index) } {
            Some(f) => f,
            None => return Err(CallError::NotImplemented { bit: index as u32 }),
        };
        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: u32 = 0;
        let status = unsafe {
            init(
                self.instance,
                input_bytes.as_ptr(),
                input_bytes.len() as u32,
                &mut out_ptr,
                &mut out_len,
            )
        };
        match status {
            STATUS_OK => {}
            STATUS_SERIALIZATION_ERROR => {
                return Err(CallError::Serialization(
                    "stream init: argument decode failed".into(),
                ))
            }
            STATUS_PANIC => return Err(CallError::Panic("plugin panicked in stream init".into())),
            code => return Err(CallError::UnknownStatus { code }),
        }
        if out_ptr.is_null() {
            return Err(CallError::Backend {
                runtime: "cdylib".into(),
                message: "stream init returned a null handle".into(),
            });
        }

        // Pump the returned handle into a `ChunkStream` (shared with the
        // bidirectional path, which reaches the same output-stream handle).
        Ok(pump_stream_handle(
            out_ptr,
            decode_item,
            self._library.clone(),
        ))
    }

    /// Bidirectional streaming (FIDIUS-I-0032 / ADR-0010): call a method whose
    /// vtable slot is a `ClientStreamFn` returning the OUTPUT stream handle. `handle`
    /// is the host's INPUT producer (the plugin pulls its `Stream<In>` from it);
    /// `input_bytes` is the bincode of the non-stream args. Returns a `ChunkStream`
    /// over the plugin's `Stream<Out>` — pulling it drives the plugin, which
    /// re-enters `handle.next()` on demand (the synchronous lazy-pull composition).
    ///
    /// # Safety
    /// `handle` must be a valid, exclusively-owned producer handle; it is consumed
    /// by the call (the plugin's output stream frees it via its `drop_fn`).
    #[cfg(feature = "streaming")]
    pub unsafe fn call_bidi_streaming_raw(
        &self,
        index: usize,
        handle: *mut fidius_core::stream_ffi::FidiusStreamHandle,
        input_bytes: &[u8],
        decode_item: fn(&[u8]) -> Result<fidius_core::Value, CallError>,
    ) -> Result<crate::stream::ChunkStream, CallError> {
        if index >= self.method_count as usize {
            return Err(CallError::InvalidMethodIndex {
                index,
                count: self.method_count,
            });
        }
        // Same FFI shape as client-streaming: instance + input handle + args + out.
        type ClientStreamFn = unsafe extern "C" fn(
            *mut c_void,
            *mut fidius_core::stream_ffi::FidiusStreamHandle,
            *const u8,
            u32,
            *mut *mut u8,
            *mut u32,
        ) -> i32;
        let init = match unsafe { *(self.vtable as *const Option<ClientStreamFn>).add(index) } {
            Some(f) => f,
            None => return Err(CallError::NotImplemented { bit: index as u32 }),
        };
        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: u32 = 0;
        let status = unsafe {
            init(
                self.instance,
                handle,
                input_bytes.as_ptr(),
                input_bytes.len() as u32,
                &mut out_ptr,
                &mut out_len,
            )
        };
        match status {
            STATUS_OK => {}
            STATUS_SERIALIZATION_ERROR => {
                return Err(CallError::Serialization(
                    "bidi stream init: argument decode failed".into(),
                ))
            }
            STATUS_PANIC => {
                return Err(CallError::Panic(
                    "plugin panicked in bidi stream init".into(),
                ))
            }
            code => return Err(CallError::UnknownStatus { code }),
        }
        if out_ptr.is_null() {
            return Err(CallError::Backend {
                runtime: "cdylib".into(),
                message: "bidi stream init returned a null output handle".into(),
            });
        }
        Ok(pump_stream_handle(
            out_ptr,
            decode_item,
            self._library.clone(),
        ))
    }

    /// Check if an optional method is supported (capability bit is set).
    ///
    /// Returns `false` for bit indices >= 64 rather than panicking.
    pub fn has_capability(&self, bit: u32) -> bool {
        if bit >= 64 {
            return false;
        }
        self.capabilities & (1u64 << bit) != 0
    }

    /// Access the plugin's owned metadata.
    pub fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// Returns the static key/value metadata declared on the given method via
    /// `#[method_meta(...)]` attributes on the trait, in declaration order.
    ///
    /// Returns an empty `Vec` if:
    /// - `method_id >= method_count` (out of range)
    /// - the interface declared no method metadata on any method
    /// - this specific method has no metadata declared
    ///
    /// The returned `&str` slices borrow from the loaded library's `.rodata`
    /// (for dylib-loaded handles) or from the current binary's `.rodata`
    /// (for in-process handles). The handle's lifetime bounds them safely.
    pub fn method_metadata(&self, method_id: u32) -> Vec<(&str, &str)> {
        if method_id >= self.method_count {
            return Vec::new();
        }
        // SAFETY: descriptor pointer is valid for the handle's lifetime.
        let desc = unsafe { &*self.descriptor };
        if desc.method_metadata.is_null() {
            return Vec::new();
        }
        // SAFETY: when method_metadata is non-null, it points at an array
        // of method_count entries (codegen invariant).
        let entries =
            unsafe { std::slice::from_raw_parts(desc.method_metadata, self.method_count as usize) };
        let entry = &entries[method_id as usize];
        if entry.kvs.is_null() || entry.kv_count == 0 {
            return Vec::new();
        }
        // SAFETY: kvs points at an array of kv_count MetaKv entries.
        let kvs = unsafe { std::slice::from_raw_parts(entry.kvs, entry.kv_count as usize) };
        kvs.iter()
            .map(|kv| {
                // SAFETY: both pointers are static, null-terminated UTF-8
                // per the ABI contract enforced by the macro.
                let k = unsafe { std::ffi::CStr::from_ptr(kv.key) }
                    .to_str()
                    .expect("metadata key is not valid UTF-8");
                let v = unsafe { std::ffi::CStr::from_ptr(kv.value) }
                    .to_str()
                    .expect("metadata value is not valid UTF-8");
                (k, v)
            })
            .collect()
    }

    /// Returns the static key/value metadata declared on the trait via
    /// `#[trait_meta(...)]` attributes, in declaration order.
    ///
    /// Returns an empty `Vec` if no trait-level metadata was declared.
    pub fn trait_metadata(&self) -> Vec<(&str, &str)> {
        // SAFETY: descriptor pointer is valid for the handle's lifetime.
        let desc = unsafe { &*self.descriptor };
        if desc.trait_metadata.is_null() || desc.trait_metadata_count == 0 {
            return Vec::new();
        }
        // SAFETY: trait_metadata points at an array of trait_metadata_count entries.
        let kvs = unsafe {
            std::slice::from_raw_parts(desc.trait_metadata, desc.trait_metadata_count as usize)
        };
        kvs.iter()
            .map(|kv| {
                let k = unsafe { std::ffi::CStr::from_ptr(kv.key) }
                    .to_str()
                    .expect("trait metadata key is not valid UTF-8");
                let v = unsafe { std::ffi::CStr::from_ptr(kv.value) }
                    .to_str()
                    .expect("trait metadata value is not valid UTF-8");
                (k, v)
            })
            .collect()
    }
}

impl PluginExecutor for CdylibExecutor {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn method_count(&self) -> u32 {
        self.method_count
    }

    /// Raw byte dispatch. This is also the carrier for the cdylib *typed* path:
    /// [`CdylibExecutor::call_method`] bincode-wraps the concrete type and the
    /// `PluginHandle` wrapper routes typed cdylib calls through `call_method`
    /// directly, so the bytes a plugin receives are unchanged from pre-refactor.
    fn call_raw(&self, method: usize, input: &[u8]) -> Result<Vec<u8>, CallError> {
        self.call_method_raw(method, input)
    }
}

/// Pump a returned `FidiusStreamHandle` into a [`crate::stream::ChunkStream`] on a
/// dedicated thread (cdylib is synchronous), into a bounded channel for
/// backpressure. Shared by server-streaming ([`CdylibExecutor::call_streaming_raw`])
/// and bidirectional ([`CdylibExecutor::call_bidi_streaming_raw`]) — both reach the
/// same output-stream handle shape; only the init shim that produced it differs.
/// Each item crosses as concrete bincode and is lifted to a `Value` by `decode_item`
/// (FIDIUS-T-0137). One reusable buffer per stream (FIDIUS-T-0138); dropping the
/// stream runs the guest's `drop_fn` (cancel).
#[cfg(feature = "streaming")]
fn pump_stream_handle(
    out_ptr: *mut u8,
    decode_item: fn(&[u8]) -> Result<fidius_core::Value, CallError>,
    library: Option<Arc<crate::loader::PluginLibrary>>,
) -> crate::stream::ChunkStream {
    use fidius_core::stream_ffi::FidiusStreamHandle;
    use fidius_core::Value;

    /// Bounded backpressure/memory window between the pump thread and the async
    /// consumer (mirrors the Python/WASM bridges).
    const STREAM_CHANNEL_CAP: usize = 4;

    // Send-wrap the raw handle for the pump thread (single-owner for the
    // stream's lifetime).
    struct SendHandle(*mut FidiusStreamHandle);
    unsafe impl Send for SendHandle {}
    let send_handle = SendHandle(out_ptr as *mut FidiusStreamHandle);

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Value, CallError>>(STREAM_CHANNEL_CAP);

    std::thread::spawn(move || {
        // Keep the dylib mapped until this thread is done executing guest
        // code: the consumer can drop its handle (and with it the executor's
        // `Arc<PluginLibrary>`) while this detached thread is still inside the
        // guest's `next`/`drop_fn` — without this clone, that `dlclose`
        // unmaps the code mid-execution (a segfault race).
        let _library = library;
        // Force capture of the whole `SendHandle` (which is `Send`), not the
        // disjoint raw-pointer field (2021 edition closure capture).
        let send_handle = send_handle;
        let handle = send_handle.0;

        // ONE reusable buffer for the whole stream (FIDIUS-T-0138): the guest
        // writes each item into it, so there's no per-item heap alloc and no
        // `free_buffer` FFI crossing — just one `next` call per item. Grows on
        // demand when the guest reports BUFFER_TOO_SMALL.
        const INITIAL_ITEM_CAP: usize = 64;
        let mut buf = vec![0u8; INITIAL_ITEM_CAP];

        loop {
            let next = unsafe { (*handle).next };
            let mut out_len: u32 = 0;
            let mut status =
                unsafe { next(handle, buf.as_mut_ptr(), buf.len() as u32, &mut out_len) };
            if status == STATUS_BUFFER_TOO_SMALL {
                // Guest reported the size it needs; grow + retry once. The guest
                // retains the serialized item across the retry, so nothing is lost.
                buf.resize(out_len as usize, 0);
                status = unsafe { next(handle, buf.as_mut_ptr(), buf.len() as u32, &mut out_len) };
            }
            match status {
                STATUS_OK => {
                    let item = decode_item(&buf[..out_len as usize]);
                    let is_err = item.is_err();
                    if tx.blocking_send(item).is_err() {
                        break; // consumer dropped → cancel
                    }
                    if is_err {
                        break;
                    }
                }
                STATUS_STREAM_END => break,
                STATUS_PLUGIN_ERROR => {
                    let pe = if out_len > 0 {
                        wire::deserialize::<PluginError>(&buf[..out_len as usize]).unwrap_or_else(
                            |_| PluginError::new("UNKNOWN", "malformed stream error"),
                        )
                    } else {
                        PluginError::new("UNKNOWN", "stream error without data")
                    };
                    let _ = tx.blocking_send(Err(CallError::Plugin(pe)));
                    break;
                }
                STATUS_BUFFER_TOO_SMALL => {
                    // Still too small after the grow-and-retry — misbehaving guest.
                    let _ = tx.blocking_send(Err(CallError::BufferTooSmall));
                    break;
                }
                STATUS_PANIC => {
                    let _ = tx.blocking_send(Err(CallError::Panic(
                        "plugin panicked in stream next".into(),
                    )));
                    break;
                }
                code => {
                    let _ = tx.blocking_send(Err(CallError::UnknownStatus { code }));
                    break;
                }
            }
        }
        // Run the guest destructor + free the handle (exactly once).
        unsafe {
            let drop_fn = (*handle).drop_fn;
            drop_fn(handle);
        }
    });

    let body = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    crate::stream::ChunkStream::new(body)
}

/// Native async calls (FIDIUS-A-0012, FIDIUS-T-0208).
#[cfg(feature = "async")]
mod async_call {
    use super::*;

    use fidius_core::descriptor::AsyncMethodEntry;

    /// What the completion callback sends to the waiting future.
    type Outcome = (i32, Vec<u8>);

    /// The host context of one call. Boxed for the plugin as `ctx`; the
    /// completion callback reclaims it exactly once. It holds the executor,
    /// so the plugin instance lives until the completion, even when the
    /// host dropped the future (a cancel) or the handle.
    struct Ctx {
        tx: tokio::sync::oneshot::Sender<Outcome>,
        _executor: Arc<CdylibExecutor>,
    }

    unsafe extern "C" fn on_complete(
        ctx: *mut c_void,
        status: i32,
        out_ptr: *const u8,
        out_len: u32,
    ) {
        // SAFETY: `ctx` is the box from `start`, and the plugin calls this
        // exactly once (the `AsyncCompletionFn` contract).
        let ctx = unsafe { Box::from_raw(ctx as *mut Ctx) };
        let out = if out_ptr.is_null() || out_len == 0 {
            Vec::new()
        } else {
            // The output is lent for this call only: copy it.
            unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) }.to_vec()
        };
        let Ctx { tx, _executor } = *ctx;
        // Drop the call's reference to the executor BEFORE the result is
        // sent (FIDIUS-T-0222). Then, when a caller's await returns, the call
        // holds no reference: a host that awaits and then drops its handle
        // drops the last one, and its stop waits as a sync drop does.
        //
        // When the host has already dropped its handle, this is the last
        // reference: the instance is destroyed here, on a plugin thread, and
        // the library's stop and unload run on the host's reaper thread,
        // after this thread has left the plugin's code (FIDIUS-T-0220); this
        // thread does not wait for them.
        crate::library::in_callback(move || drop(_executor));
        // The future may be gone (cancelled): then nobody waits.
        let _ = tx.send((status, out));
    }

    /// The host's side of a started call: its drop is `async_drop`, the
    /// host's one last use of the handle. Before the completion that is a
    /// cancel.
    struct Started {
        handle: *mut c_void,
        drop_fn: unsafe extern "C" fn(*mut c_void),
    }

    // SAFETY: the handle is an opaque token of the plugin, valid on any
    // thread; `drop_fn` is safe to call from any thread.
    unsafe impl Send for Started {}

    impl Drop for Started {
        fn drop(&mut self) {
            unsafe { (self.drop_fn)(self.handle) };
        }
    }

    impl CdylibExecutor {
        /// The async entry point of method `index`, if the plugin has one.
        fn async_entry(
            &self,
        ) -> impl Fn(usize) -> Option<(AsyncMethodEntry, unsafe extern "C" fn(*mut c_void))> + '_
        {
            move |index| {
                // SAFETY: `descriptor` is valid for the executor's lifetime.
                let desc = unsafe { &*self.descriptor };
                let drop_fn = desc.async_drop_fn()?;
                let entry = unsafe { desc.async_methods() }
                    .iter()
                    .find(|e| e.method_index as usize == index)
                    .copied()?;
                Some((entry, drop_fn))
            }
        }

        /// Whether method `index` has a native async entry point.
        pub fn has_async_entry(&self, index: usize) -> bool {
            (self.async_entry())(index).is_some()
        }

        /// Call method `index` as a future the host awaits on its own tokio
        /// runtime (FIDIUS-A-0012, FIDIUS-T-0208).
        ///
        /// The input is encoded at once; the future owns what it needs
        /// (`'static`), so a host can spawn it.
        ///
        /// - A method with a native async entry point holds no host thread
        ///   while the plugin awaits. Dropping the future cancels the call:
        ///   the plugin task stops at its next await point. A plugin stuck in
        ///   sync code cannot be stopped; the future still ends at once.
        /// - A sync method, or a plugin built before the entry points
        ///   existed, runs the sync call on a blocking thread. There is no
        ///   real cancel: dropping the future leaves the call to finish.
        ///
        /// A call in flight keeps the plugin instance alive until the
        /// plugin's completion, also after a cancel or a drop of the handle.
        /// Errors are the same `CallError` values as [`Self::call_method`].
        /// No built-in timeout: wrap the future in `tokio::time::timeout`.
        pub fn call_method_async<I, O>(
            self: &Arc<Self>,
            index: usize,
            input: &I,
        ) -> impl std::future::Future<Output = Result<O, CallError>> + Send + 'static
        where
            I: Serialize,
            O: DeserializeOwned + Send + 'static,
        {
            let prepared = if index >= self.method_count as usize {
                Err(CallError::InvalidMethodIndex {
                    index,
                    count: self.method_count,
                })
            } else {
                wire::serialize(input).map_err(|e| CallError::Serialization(e.to_string()))
            };
            let exec = Arc::clone(self);
            async move { exec.run_async(index, prepared?).await }
        }

        async fn run_async<O>(
            self: Arc<Self>,
            index: usize,
            input_bytes: Vec<u8>,
        ) -> Result<O, CallError>
        where
            O: DeserializeOwned + Send + 'static,
        {
            let Some((entry, drop_fn)) = (self.async_entry())(index) else {
                // The fallback: the sync call on a blocking thread.
                return tokio::task::spawn_blocking(move || {
                    self.call_bytes::<O>(index, &input_bytes)
                })
                .await
                .unwrap_or_else(|e| Err(CallError::Panic(format!("blocking call failed: {e}"))));
            };

            let (tx, rx) = tokio::sync::oneshot::channel::<Outcome>();
            let started = {
                let ctx = Box::into_raw(Box::new(Ctx {
                    tx,
                    _executor: Arc::clone(&self),
                }));
                // SAFETY: the instance lives as long as `ctx` holds the
                // executor; the plugin decodes the input before `start`
                // returns.
                let handle = unsafe {
                    (entry.start)(
                        self.instance,
                        input_bytes.as_ptr(),
                        input_bytes.len() as u32,
                        on_complete,
                        ctx as *mut c_void,
                    )
                };
                Started { handle, drop_fn }
            };
            drop(input_bytes);
            let outcome = rx.await;
            // After the completion: release the handle.
            drop(started);
            let (status, out) = outcome.map_err(|_| CallError::UnknownStatus {
                code: STATUS_CANCELLED,
            })?;
            decode(status, &out)
        }
    }

    /// Turn a completion into the same result the sync call gives.
    fn decode<O: DeserializeOwned>(status: i32, out: &[u8]) -> Result<O, CallError> {
        match status {
            STATUS_OK => {
                wire::deserialize(out).map_err(|e| CallError::Deserialization(e.to_string()))
            }
            STATUS_SERIALIZATION_ERROR => {
                Err(CallError::Serialization("FFI serialization failed".into()))
            }
            STATUS_PLUGIN_ERROR => {
                if out.is_empty() {
                    return Err(CallError::Plugin(PluginError::new(
                        "UNKNOWN",
                        "plugin returned error but no error data",
                    )));
                }
                let err: PluginError = wire::deserialize(out)
                    .map_err(|e| CallError::Deserialization(e.to_string()))?;
                Err(CallError::Plugin(err))
            }
            STATUS_PANIC => Err(CallError::Panic(
                wire::deserialize::<String>(out).unwrap_or_else(|_| "unknown panic".into()),
            )),
            code => Err(CallError::UnknownStatus { code }),
        }
    }
}
