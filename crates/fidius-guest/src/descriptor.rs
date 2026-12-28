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

//! FFI descriptor and registry types for the Fidius plugin framework.
//!
//! These types form the stable C ABI contract between host and plugin.
//! All types use `#[repr(C)]` layout and are read directly from dylib memory.

use std::ffi::c_char;
use std::ffi::c_void;

/// Magic bytes identifying a Fidius plugin registry.
pub const FIDIUS_MAGIC: [u8; 8] = *b"FIDIUS\0\0";

/// Current version of the `PluginRegistry` struct layout.
pub const REGISTRY_VERSION: u32 = 1;

// ABI_VERSION is derived from the crate's semver per ADR-0002.
// Pre-1.0: every minor release is a breaking change → encode as MAJOR*10000 + MINOR*100.
// Post-1.0: minor releases must be ABI-additive (new fields at the end, new enum variants),
// so only MAJOR changes ABI_VERSION → encode as MAJOR*10000.
// Patch releases are always ABI-compatible and do not affect ABI_VERSION.
const fn parse_u32_const(s: &str) -> u32 {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut n = 0u32;
    while i < bytes.len() {
        n = n * 10 + (bytes[i] - b'0') as u32;
        i += 1;
    }
    n
}

const CRATE_MAJOR: u32 = parse_u32_const(env!("CARGO_PKG_VERSION_MAJOR"));
const CRATE_MINOR: u32 = parse_u32_const(env!("CARGO_PKG_VERSION_MINOR"));

/// Current version of the `PluginDescriptor` struct layout. Derived from the
/// `fidius-core` crate version per ADR-0002.
pub const ABI_VERSION: u32 = if CRATE_MAJOR == 0 {
    CRATE_MAJOR * 10000 + CRATE_MINOR * 100
} else {
    CRATE_MAJOR * 10000
};

/// Buffer management strategy for an interface.
///
/// Selected per-trait via `#[plugin_interface(buffer = ...)]`.
/// Determines the FFI function pointer signatures in the vtable.
///
/// Discriminant value `0` is reserved (previously `CallerAllocated`, removed
/// in 0.1.0 — its value proposition was subsumed by `PluginAllocated`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferStrategyKind {
    /// Plugin allocates output; host frees via `PluginDescriptor::free_buffer`.
    /// VTable fns: `(in_ptr, in_len, out_ptr, out_len) -> i32`.
    PluginAllocated = 1,
    /// Host provides a pre-allocated arena buffer; plugin writes its serialized
    /// output into the buffer. Returns `STATUS_BUFFER_TOO_SMALL` (with needed
    /// size written to `out_len`) if the arena is too small; host grows and
    /// retries. Data is valid only until the next call.
    ///
    /// VTable fns: `(in_ptr, in_len, arena_ptr, arena_cap, out_offset, out_len) -> i32`.
    ///
    /// **Arena is allocation-avoidance, not zero-copy.** The plugin still
    /// serializes its output (bincode-encoded by default) and copies the
    /// bytes into the host-provided buffer; what Arena saves is the per-call
    /// `Box<[u8]>` allocation that PluginAllocated incurs. For true byte
    /// passthrough — the bytes themselves cross the boundary without an
    /// encoding step — annotate the trait method with `#[wire(raw)]`. Raw
    /// wire mode composes with both buffer strategies.
    Arena = 2,
}

/// Static key/value pair for method-level or trait-level metadata.
///
/// Both `key` and `value` point to null-terminated UTF-8 C strings with
/// `'static` lifetime (typically string literals embedded in the plugin's
/// `.rodata`). Fidius treats values as opaque — hosts define conventions
/// via their own metadata schemas. See ADR/spec for the `fidius.*`
/// reserved namespace.
#[repr(C)]
pub struct MetaKv {
    /// Null-terminated UTF-8 key. Never null.
    pub key: *const c_char,
    /// Null-terminated UTF-8 value. Never null (may be empty string).
    pub value: *const c_char,
}

// SAFETY: MetaKv fields are static, immutable pointers to `.rodata` strings.
unsafe impl Send for MetaKv {}
unsafe impl Sync for MetaKv {}

/// Per-method metadata entry. One entry per method in declaration order,
/// stored in the array referenced by `PluginDescriptor::method_metadata`.
///
/// Methods with no `#[method_meta(...)]` annotations have `kvs: null` and
/// `kv_count: 0` — the entry exists but is empty, so hosts can index
/// uniformly by method index.
#[repr(C)]
pub struct MethodMetaEntry {
    /// Pointer to an array of `kv_count` `MetaKv` entries, or null if this
    /// method has no metadata.
    pub kvs: *const MetaKv,
    /// Number of key/value pairs for this method. Zero when `kvs` is null.
    pub kv_count: u32,
}

// SAFETY: MethodMetaEntry fields reference static data.
unsafe impl Send for MethodMetaEntry {}
unsafe impl Sync for MethodMetaEntry {}

impl std::fmt::Display for BufferStrategyKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BufferStrategyKind::PluginAllocated => write!(f, "PluginAllocated"),
            BufferStrategyKind::Arena => write!(f, "Arena"),
        }
    }
}

/// Top-level registry exported by every Fidius plugin dylib.
///
/// Each dylib exports exactly one `FIDIUS_PLUGIN_REGISTRY` static symbol
/// pointing to this struct. The registry contains pointers to one or more
/// `PluginDescriptor`s (supporting multiple plugins per dylib).
///
/// # Safety
///
/// - `descriptors` must point to a valid array of `plugin_count` pointers.
/// - Each pointer in the array must point to a valid `PluginDescriptor`.
/// - All pointed-to data must have `'static` lifetime (typically link-time constants).
#[repr(C)]
pub struct PluginRegistry {
    /// Magic bytes — must equal `FIDIUS_MAGIC` (`b"FIDIUS\0\0"`).
    pub magic: [u8; 8],
    /// Layout version of this struct. Must equal `REGISTRY_VERSION`.
    pub registry_version: u32,
    /// Number of plugin descriptors in this registry.
    pub plugin_count: u32,
    /// Pointer to an array of `plugin_count` descriptor pointers.
    pub descriptors: *const *const PluginDescriptor,
}

// SAFETY: PluginRegistry contains only primitive fields and a pointer to
// static data. The pointed-to descriptors are immutable after construction
// and have 'static lifetime.
unsafe impl Send for PluginRegistry {}
unsafe impl Sync for PluginRegistry {}

/// Metadata descriptor for a single plugin within a dylib.
///
/// Contains all information the host needs to validate and call the plugin
/// without executing any plugin code. All string fields are pointers to
/// static, null-terminated C strings embedded in the dylib.
///
/// # Safety
///
/// - `interface_name` and `plugin_name` must point to valid, null-terminated,
///   UTF-8 C strings with `'static` lifetime.
/// - `vtable` must point to a valid `#[repr(C)]` vtable struct matching the
///   interface identified by `interface_name` and `interface_hash`.
/// - When `buffer_strategy == PluginAllocated`, `free_buffer` must be `Some`.
/// - All pointed-to data must outlive any `PluginHandle` derived from this descriptor.
#[repr(C)]
pub struct PluginDescriptor {
    /// Size in bytes of this descriptor struct at plugin build time.
    ///
    /// The host reads this field FIRST (it's at offset 0) before trusting any
    /// other offset calculation. Any field whose offset is >= `descriptor_size`
    /// is not present in this plugin's build — the plugin was compiled against
    /// an older fidius version that didn't have that field yet.
    ///
    /// Enables post-1.0 minor releases to add new fields at the end of this
    /// struct without breaking older plugins. See ADR-0002.
    pub descriptor_size: u32,
    /// Descriptor struct layout version. Must equal `ABI_VERSION`.
    pub abi_version: u32,
    /// Null-terminated name of the trait this plugin implements (e.g., `"ImageFilter"`).
    pub interface_name: *const c_char,
    /// FNV-1a hash of the required method signatures. Detects ABI drift.
    pub interface_hash: u64,
    /// User-specified interface version from `#[plugin_interface(version = N)]`.
    pub interface_version: u32,
    /// Bitfield where bit N indicates optional method N is implemented.
    /// Supports up to 64 optional methods per interface.
    pub capabilities: u64,
    /// Buffer management strategy this plugin's vtable expects.
    pub buffer_strategy: u8,
    /// Null-terminated human-readable name for this plugin implementation.
    pub plugin_name: *const c_char,
    /// Opaque pointer to the interface-specific `#[repr(C)]` vtable struct.
    pub vtable: *const c_void,
    /// Deallocation function for plugin-allocated buffers.
    /// Must be `Some` when `buffer_strategy == PluginAllocated`.
    /// The host calls this after reading output data to free the plugin's allocation.
    pub free_buffer: Option<unsafe extern "C" fn(*mut u8, usize)>,
    /// Total number of methods in the vtable (required + optional).
    /// Used for bounds checking in `call_method`.
    pub method_count: u32,
    /// Pointer to an array of `method_count` `MethodMetaEntry` structs,
    /// one per method in declaration order. Each entry may be empty
    /// (kvs=null, kv_count=0) if the method declared no metadata.
    ///
    /// Null if the interface used no `#[method_meta(...)]` annotations
    /// at all (optimization for the common case).
    pub method_metadata: *const MethodMetaEntry,
    /// Pointer to an array of `trait_metadata_count` `MetaKv` entries for
    /// trait-level metadata (declared via `#[trait_meta(...)]`).
    ///
    /// Null if no trait-level metadata was declared.
    pub trait_metadata: *const MetaKv,
    /// Number of entries in `trait_metadata`. Zero when `trait_metadata`
    /// is null.
    pub trait_metadata_count: u32,
    /// Construct a plugin instance from serialized config bytes (FIDIUS-A-0006).
    /// `cfg_ptr`/`cfg_len` carry bincode of the plugin's config type, or an empty
    /// slice for a zero-config plugin (singleton = construct-with-`()`). Returns
    /// an opaque, owning instance pointer the host passes to **every** vtable
    /// method and releases via [`destroy`](Self::destroy). Null = construction
    /// failed (e.g. a config deserialize error).
    pub construct: Option<unsafe extern "C" fn(*const u8, u32) -> *mut c_void>,
    /// Release an instance previously returned by [`construct`](Self::construct).
    pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Native async entry points (FIDIUS-A-0012): one entry for each `async fn`
    /// of the interface. Null with `async_method_count == 0` when the
    /// interface has none. Added after 0.5.10: read it with
    /// [`async_methods`](Self::async_methods), which checks `descriptor_size`.
    pub async_methods: *const AsyncMethodEntry,
    /// Number of entries in `async_methods`.
    pub async_method_count: u32,
    /// The host's last use of a call handle that an [`AsyncMethodEntry::start`]
    /// gave. If the call still runs, it is cancelled. The host calls it exactly
    /// once for each started call, after the completion or to cancel. `None`
    /// when the interface has no async method.
    pub async_drop: Option<unsafe extern "C" fn(*mut c_void)>,
    /// `method_count` identifiers, one for each vtable slot (FIDIUS-T-0243). An
    /// identifier is the FNV-1a hash of the signature of the method, optional or
    /// not. Added after 0.6.1: read it with [`method_ids`](Self::method_ids),
    /// which checks `descriptor_size`.
    pub method_ids: *const u64,
}

/// An interface as the host knows it, to check a plugin against
/// (FIDIUS-T-0243). `#[plugin_interface]` generates one, `<Trait>_LAYOUT`.
#[derive(Debug, Clone, Copy)]
pub struct InterfaceLayout {
    /// The name of the trait.
    pub name: &'static str,
    /// The hash of the required methods. It has no order and no optional method.
    pub hash: u64,
    /// The name and the identifier of each method, in the order of the vtable.
    pub methods: &'static [(&'static str, u64)],
}

impl InterfaceLayout {
    /// The first method that a plugin with the slots `plugin` does not have at
    /// its place. `None`: each call reaches the right method. One side can have
    /// more methods at the end: optional methods that the other one does not
    /// know.
    pub fn first_moved(&self, plugin: &[u64]) -> Option<(usize, &'static str)> {
        self.methods
            .iter()
            .zip(plugin)
            .position(|((_, expected), got)| expected != got)
            .map(|index| (index, self.methods[index].0))
    }
}

/// The completion callback of a native async call (FIDIUS-A-0012).
///
/// Arguments: the host's `ctx` from [`AsyncMethodEntry::start`], a status
/// (`STATUS_OK`, `STATUS_PLUGIN_ERROR`, `STATUS_PANIC`,
/// `STATUS_SERIALIZATION_ERROR` or `STATUS_CANCELLED`), and the output bytes.
/// The output is lent for the duration of the callback only: the host copies
/// what it needs, and the plugin frees the bytes when the callback returns.
/// The output is null with length 0 for `STATUS_CANCELLED`.
///
/// The plugin calls it exactly once for each started call, on a plugin
/// thread, after the task has stopped. The host must not block in it and
/// must not unwind out of it.
pub type AsyncCompletionFn =
    unsafe extern "C" fn(ctx: *mut c_void, status: i32, out_ptr: *const u8, out_len: u32);

/// The start function of one async method (FIDIUS-A-0012).
///
/// Arguments: the instance, the input bytes (same wire as the sync call), the
/// completion callback and the host's `ctx`. The plugin decodes the input
/// before it returns, so the host can free the input at once. It returns a
/// call handle at once and runs the method on the plugin's runtime. The
/// handle is never null. The instance must stay alive until the completion.
pub type AsyncStartFn = unsafe extern "C" fn(
    instance: *mut c_void,
    in_ptr: *const u8,
    in_len: u32,
    completion: AsyncCompletionFn,
    ctx: *mut c_void,
) -> *mut c_void;

/// One native async entry point: the vtable index of an `async fn` method,
/// and its start function.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AsyncMethodEntry {
    /// The method's vtable index (its `METHOD_*` constant).
    pub method_index: u32,
    /// Start the call.
    pub start: AsyncStartFn,
}

/// A `Sync` wrapper for the static table of async entries of a plugin.
#[repr(transparent)]
pub struct AsyncMethodTable<const N: usize>(pub [AsyncMethodEntry; N]);

// SAFETY: the entries are a `u32` and a function pointer, immutable statics.
unsafe impl<const N: usize> Sync for AsyncMethodTable<N> {}

// SAFETY: PluginDescriptor fields are either primitives, pointers to static
// data, or function pointers. All are immutable after construction and the
// pointed-to data has 'static lifetime.
unsafe impl Send for PluginDescriptor {}
unsafe impl Sync for PluginDescriptor {}

/// A `Sync` wrapper for a raw pointer to a `PluginDescriptor`.
///
/// Used in static contexts where a `*const PluginDescriptor` needs to live
/// in a `static` variable (which requires `Sync`). The pointed-to descriptor
/// must have `'static` lifetime.
#[repr(transparent)]
pub struct DescriptorPtr(pub *const PluginDescriptor);

// SAFETY: The pointer targets static data that is immutable after construction.
unsafe impl Send for DescriptorPtr {}
unsafe impl Sync for DescriptorPtr {}

impl PluginDescriptor {
    /// Read the `interface_name` field as a Rust `&str`.
    ///
    /// # Safety
    ///
    /// `interface_name` must point to a valid, null-terminated, UTF-8 C string
    /// that outlives the returned reference.
    pub unsafe fn interface_name_str(&self) -> &str {
        let cstr = unsafe { std::ffi::CStr::from_ptr(self.interface_name) };
        cstr.to_str().expect("interface_name is not valid UTF-8")
    }

    /// Read the `plugin_name` field as a Rust `&str`.
    ///
    /// # Safety
    ///
    /// `plugin_name` must point to a valid, null-terminated, UTF-8 C string
    /// that outlives the returned reference.
    pub unsafe fn plugin_name_str(&self) -> &str {
        let cstr = unsafe { std::ffi::CStr::from_ptr(self.plugin_name) };
        cstr.to_str().expect("plugin_name is not valid UTF-8")
    }

    /// Returns the `buffer_strategy` field as a `BufferStrategyKind`.
    ///
    /// Returns `Err(value)` if the discriminant is unknown. This can happen
    /// with malformed plugins — callers should reject rather than panic.
    pub fn buffer_strategy_kind(&self) -> Result<BufferStrategyKind, u8> {
        match self.buffer_strategy {
            1 => Ok(BufferStrategyKind::PluginAllocated),
            2 => Ok(BufferStrategyKind::Arena),
            v => Err(v),
        }
    }

    /// The native async entry points of this plugin (FIDIUS-A-0012).
    ///
    /// Empty for a plugin built before the async fields existed (its
    /// `descriptor_size` ends before them, FIDIUS-A-0002), and for a plugin
    /// with no `async fn`.
    ///
    /// # Safety
    ///
    /// `self` must be a valid descriptor of a loaded plugin.
    pub unsafe fn async_methods(&self) -> &[AsyncMethodEntry] {
        let end = std::mem::offset_of!(PluginDescriptor, async_drop)
            + std::mem::size_of::<Option<unsafe extern "C" fn(*mut c_void)>>();
        if (self.descriptor_size as usize) < end
            || self.async_methods.is_null()
            || self.async_method_count == 0
        {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.async_methods, self.async_method_count as usize) }
    }

    /// The async drop function, or `None` for a plugin built before it
    /// existed (FIDIUS-A-0002).
    pub fn async_drop_fn(&self) -> Option<unsafe extern "C" fn(*mut c_void)> {
        let end = std::mem::offset_of!(PluginDescriptor, async_drop)
            + std::mem::size_of::<Option<unsafe extern "C" fn(*mut c_void)>>();
        if (self.descriptor_size as usize) < end {
            return None;
        }
        self.async_drop
    }

    /// The identifier of the method in each vtable slot. `None` for a plugin
    /// built before the field existed (FIDIUS-A-0002).
    ///
    /// # Safety
    ///
    /// `self` must be a valid descriptor of a loaded plugin.
    pub unsafe fn method_ids(&self) -> Option<&[u64]> {
        let end =
            std::mem::offset_of!(PluginDescriptor, method_ids) + std::mem::size_of::<*const u64>();
        if (self.descriptor_size as usize) < end || self.method_ids.is_null() {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts(self.method_ids, self.method_count as usize) })
    }

    /// Check if the given optional method capability bit is set.
    ///
    /// Returns `false` for bit indices >= 64 rather than panicking.
    pub fn has_capability(&self, bit: u32) -> bool {
        if bit >= 64 {
            return false;
        }
        self.capabilities & (1u64 << bit) != 0
    }
}

/// The capability bits of a plugin from its methods in declaration order, each
/// as `(optional, present)`: bit N is set when the plugin has the optional
/// method N of the interface. The bit order is that of the constants and the
/// descriptors that the macros generate. The macros refuse an interface with
/// more than 64 optional methods; this ignores the ones after 64.
pub fn capability_bits(methods: impl IntoIterator<Item = (bool, bool)>) -> u64 {
    methods
        .into_iter()
        .filter(|(optional, _)| *optional)
        .take(64)
        .enumerate()
        .fold(0, |bits, (bit, (_, present))| {
            bits | (u64::from(present) << bit)
        })
}

/// The capability bit of the optional method at `index`, from whether each
/// method of the interface is optional, in declaration order. The rule is that
/// of [`capability_bits`].
pub fn capability_bit(optional: impl IntoIterator<Item = bool>, index: usize) -> u32 {
    optional.into_iter().take(index).filter(|o| *o).count() as u32
}

#[cfg(test)]
mod tests {
    use super::{capability_bit, capability_bits};

    #[test]
    fn capability_bit_agrees_with_capability_bits() {
        let optional = [false, true, false, true, true];
        for index in [1, 3, 4] {
            let methods = optional.iter().enumerate().map(|(i, o)| (*o, i == index));
            assert_eq!(
                1 << capability_bit(optional, index),
                capability_bits(methods)
            );
        }
    }

    #[test]
    fn capability_bits_count_optional_methods_only() {
        let required = (false, true);
        assert_eq!(capability_bits([]), 0);
        assert_eq!(capability_bits([required, required]), 0);
        // Required methods between optional ones take no bit.
        assert_eq!(
            capability_bits([
                required,
                (true, true),
                required,
                (true, false),
                (true, true)
            ]),
            0b101
        );
    }

    #[test]
    fn capability_bits_stop_at_64() {
        assert_eq!(capability_bits([(true, true); 65]), u64::MAX);
    }
}
