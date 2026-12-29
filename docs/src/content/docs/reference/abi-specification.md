---
title: "ABI Specification"
---

<!-- Copyright 2026 Colliery, Inc. Licensed under Apache-2.0. -->

Wire protocol, binary layout, and ABI contract between Fidius hosts and plugins.

**Source:** `crates/fidius-guest/src/descriptor.rs`, `crates/fidius-guest/src/status.rs` (re-exported by `fidius-core`), `crates/fidius-core/src/wire.rs`, `crates/fidius-core/src/hash.rs`, `crates/fidius-core/src/async_runtime.rs`, `crates/fidius-core/tests/layout_and_roundtrip.rs`

---

## Magic Bytes

```rust
pub const FIDIUS_MAGIC: [u8; 8] = *b"FIDIUS\0\0";
```

The first 8 bytes of every `PluginRegistry`. Used by the host to verify the registry pointer is valid before reading further fields.

---

## Version Constants

| Constant | Value | Description |
|----------|-------|-------------|
| `REGISTRY_VERSION` | `1` | Layout version of the `PluginRegistry` struct. |
| `ABI_VERSION` | `700` (at fidius-core 0.7.x) | Layout version of the `PluginDescriptor` struct. |

Both are `u32`. The host rejects registries or descriptors with mismatched versions.

`ABI_VERSION` is **derived from the `fidius-core` crate version** per [ADR-0002]. Pre-1.0 releases use `MAJOR * 10000 + MINOR * 100` (so every minor is a breaking change); post-1.0 releases use `MAJOR * 10000` only (minor releases must be ABI-additive).

[ADR-0002]: https://github.com/colliery-io/fidius — see `.metis/adrs/FIDIUS-A-0002.md` in the source tree.

---

## PluginRegistry Layout

> **Note:** All sizes and offsets in this section assume a 64-bit platform
> (pointer size = 8 bytes). On 32-bit platforms, pointer fields are 4 bytes and
> total struct sizes differ.

`#[repr(C)]`, 24 bytes, 8-byte aligned (on 64-bit platforms).

| Offset | Size | Field | Type | Description |
|--------|------|-------|------|-------------|
| 0 | 8 | `magic` | `[u8; 8]` | Must equal `b"FIDIUS\0\0"`. |
| 8 | 4 | `registry_version` | `u32` | Must equal `REGISTRY_VERSION` (currently `1`). |
| 12 | 4 | `plugin_count` | `u32` | Number of descriptor pointers in the array. |
| 16 | 8 | `descriptors` | `*const *const PluginDescriptor` | Pointer to array of `plugin_count` descriptor pointers. |

Each `PluginRegistry` is constructed once per dylib by `build_registry()` and cached in a `OnceLock`. The `descriptors` field points to a leaked `Vec` of pointers collected via the `inventory` crate.

---

## PluginDescriptor Layout

`#[repr(C)]`, 152 bytes, 8-byte aligned (on 64-bit platforms).

| Offset | Size | Field | Type | Description |
|--------|------|-------|------|-------------|
| 0 | 4 | `descriptor_size` | `u32` | Size in bytes of this descriptor struct at plugin build time. Host reads this FIRST to detect fields added in later minor versions. See [ADR-0002]. |
| 4 | 4 | `abi_version` | `u32` | Must equal `ABI_VERSION` (`700` for fidius-core 0.7.x). |
| 8 | 8 | `interface_name` | `*const c_char` | Null-terminated UTF-8 C string. Interface trait name. |
| 16 | 8 | `interface_hash` | `u64` | FNV-1a hash of required method signatures. |
| 24 | 4 | `interface_version` | `u32` | User-specified version from `#[plugin_interface(version = N)]`. |
| 28 | 4 | _(padding)_ | | Alignment padding before `u64`. |
| 32 | 8 | `capabilities` | `u64` | Bitfield: bit N set means optional method N is implemented. |
| 40 | 1 | `buffer_strategy` | `u8` | `1` = PluginAllocated, `2` = Arena. (`0` was `CallerAllocated`, reserved since 0.1.0.) |
| 41 | 7 | _(padding)_ | | Alignment padding before pointer. |
| 48 | 8 | `plugin_name` | `*const c_char` | Null-terminated UTF-8 C string. Plugin implementation name. |
| 56 | 8 | `vtable` | `*const c_void` | Opaque pointer to the interface-specific `#[repr(C)]` vtable. |
| 64 | 8 | `free_buffer` | `Option<unsafe extern "C" fn(*mut u8, usize)>` | Buffer deallocation function. Must be `Some` for `PluginAllocated`. |
| 72 | 4 | `method_count` | `u32` | Total number of methods in the vtable. |
| 76 | 4 | _(padding)_ | | Alignment padding before pointer. |
| 80 | 8 | `method_metadata` | `*const MethodMetaEntry` | Array of `method_count` per-method metadata entries, or null if no methods declared `#[method_meta]`. See [Method Metadata](../../how-to/method-metadata/). |
| 88 | 8 | `trait_metadata` | `*const MetaKv` | Trait-level metadata array (`#[trait_meta]`), or null. |
| 96 | 4 | `trait_metadata_count` | `u32` | Number of entries in `trait_metadata`. Zero when null. |
| 100 | 4 | _(padding)_ | | Alignment padding before pointer. |
| 104 | 8 | `construct` | `Option<unsafe extern "C" fn(*const u8, u32) -> *mut c_void>` | Builds an instance from bincode config bytes (empty for a zero-config plugin). Null result: the build failed. See [Configured Instances](../../explanation/configured-instances/). |
| 112 | 8 | `destroy` | `Option<unsafe extern "C" fn(*mut c_void)>` | Releases an instance from `construct`. |
| 120 | 8 | `async_methods` | `*const AsyncMethodEntry` | The native async entry points: one entry for each `async fn` of the interface. Null when the interface has none. Added after 0.5.10. |
| 128 | 4 | `async_method_count` | `u32` | Number of entries in `async_methods`. Zero when null. |
| 132 | 4 | _(padding)_ | | Alignment padding before pointer. |
| 136 | 8 | `async_drop` | `Option<unsafe extern "C" fn(*mut c_void)>` | The host's last use of an async call handle. Cancels the call if it still runs. `None` when the interface has no async method. Added after 0.5.10. |
| 144 | 8 | `method_ids` | `*const u64` | Array of `method_count` identifiers, one for each vtable slot: the FNV-1a hash of the signature string of the method, optional or not. Added in 0.7.0. |

### Additive layout evolution

Fields added in later releases appear at offsets >= the current `descriptor_size`. Plugins built against an older release report a smaller `descriptor_size`, and host reads for newer fields must check `descriptor_size` before trusting the offset. See [ADR-0002] for the full discipline.

The three async fields (`async_methods`, `async_method_count`, `async_drop`) are such fields. They grew the descriptor from 120 to 144 bytes. They shipped in fidius 0.6.0, a minor release, so `ABI_VERSION` also moved from 500 to 600 and a 0.5.x plugin does not load. Read the fields only through `async_methods()` and `async_drop_fn()`, which check `descriptor_size`, so a later minor release can add fields after them.

`method_ids` is also such a field. It grew the descriptor from 144 to 152 bytes. It shipped in fidius 0.7.0, so `ABI_VERSION` also moved from 600 to 700 and a 0.6.x plugin does not load. Read it only through `method_ids()`, which checks `descriptor_size`. See [Interface evolution](../../explanation/interface-evolution/) for its use.

### PluginDescriptor Helper Methods

`PluginDescriptor` provides the following convenience methods:

| Method | Return type | Description |
|--------|-------------|-------------|
| `interface_name_str()` | `&str` | Reads `interface_name` as a `CStr` and converts to `&str`. |
| `plugin_name_str()` | `&str` | Reads `plugin_name` as a `CStr` and converts to `&str`. |
| `buffer_strategy_kind()` | `Result<BufferStrategyKind, u8>` | Converts the `buffer_strategy` `u8` to the enum. Returns `Err(raw)` for unknown discriminants (e.g. `0`, reserved since 0.1.0). |
| `has_capability(bit: u32)` | `bool` | Returns `true` if the given capability bit is set. |
| `async_methods()` (unsafe) | `&[AsyncMethodEntry]` | The async entry points. Empty when `descriptor_size` ends before the async fields, when `async_methods` is null, or when the count is 0. |
| `async_drop_fn()` | `Option<unsafe extern "C" fn(*mut c_void)>` | The async drop function. `None` when `descriptor_size` ends before `async_drop`. |
| `method_ids()` (unsafe) | `Option<&[u64]>` | The identifier of the method in each vtable slot. `None` when `descriptor_size` ends before `method_ids`. |

---

## BufferStrategyKind

`#[repr(u8)]`, 1 byte.

| Discriminant | Variant | Description |
|--------------|---------|-------------|
| `0` | _(reserved)_ | Was `CallerAllocated`; removed in 0.1.0. Any plugin reporting `0` is rejected with `UnknownBufferStrategy`. |
| `1` | `PluginAllocated` | Plugin allocates output. Host frees via `free_buffer`. |
| `2` | `Arena` | Host provides pre-allocated arena buffer. Plugin writes into it. Retry-on-too-small via `STATUS_BUFFER_TOO_SMALL`. Data valid until next call on the same thread. |

Both `PluginAllocated` and `Arena` are fully supported by the macro and host. See [Buffer Strategies](../../explanation/buffer-strategies/) for usage guidance.

---

Layout sizes and offsets are regression-tested in `crates/fidius-core/tests/layout_and_roundtrip.rs` to catch accidental ABI drift.

---

## Wire Format

All data crossing the FFI boundary is serialized as **bincode** via `serde`.
Wire format is a non-choice at runtime — there is no `WireFormat` enum and no
`wire_format` field in the descriptor. Build profile (debug vs release) does
not affect the bytes.

See [Wire Format](../../explanation/wire-format/) for the full rationale
(including why the earlier debug-mode JSON path was removed in 0.1.0).

### Serialization

```rust
pub fn serialize<T: Serialize>(val: &T) -> Result<Vec<u8>, WireError>
```

### Deserialization

```rust
pub fn deserialize<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WireError>
```

Both functions are thin wrappers around `bincode::serialize` / `bincode::deserialize`.

---

## VTable Function Pointer Signatures

The vtable layout differs by buffer strategy. `PluginAllocated` and `Arena`
use distinct C signatures; a plugin reports which one it uses via the
descriptor's `buffer_strategy` field. Required methods use the function
pointer type directly; optional methods use `Option<unsafe extern "C" fn(...)>`.

### PluginAllocated

```c
int32_t method(
    void*          instance,  // instance from the descriptor's `construct`
    const uint8_t* in_ptr,    // serialized input (tuple-encoded arguments)
    uint32_t       in_len,    // input byte count
    uint8_t**      out_ptr,   // [out] pointer to plugin-allocated output
    uint32_t*      out_len    // [out] output byte count
) -> int32_t;                 // status code
```

Rust type:

```rust
unsafe extern "C" fn(*mut c_void, *const u8, u32, *mut *mut u8, *mut u32) -> i32
```

The plugin allocates the output buffer (typically via `Box::into_raw`) and
the host calls the descriptor's `free_buffer` to release it.

### Arena

```c
int32_t method(
    void*          instance,    // instance from the descriptor's `construct`
    const uint8_t* in_ptr,      // serialized input (tuple-encoded arguments)
    uint32_t       in_len,      // input byte count
    uint8_t*       arena_ptr,   // host-provided arena base
    uint32_t       arena_cap,   // capacity of the arena buffer
    uint32_t*      out_offset,  // [out] offset into arena where output starts
    uint32_t*      out_len      // [out] output byte count (or required size on TOO_SMALL)
) -> int32_t;                   // status code
```

Rust type:

```rust
unsafe extern "C" fn(*mut c_void, *const u8, u32, *mut u8, u32, *mut u32, *mut u32) -> i32
```

The host provides a thread-local arena buffer of capacity `arena_cap`. The
plugin writes its output at some `*out_offset` within the arena and sets
`*out_len` to the byte count. If the arena is too small, the plugin returns
`STATUS_BUFFER_TOO_SMALL`, writes the required size to `*out_len`, and the
host grows the arena and retries exactly once. Arena plugins do not use
`free_buffer` — the descriptor's field is null, and the arena is reused for
subsequent calls on the same thread.

### Argument Encoding

All method arguments are **tuple-encoded** at the FFI boundary. The input buffer
contains the serialized form of a tuple containing all arguments:

| Arg count | Trait signature | Serialized input type | Example |
|-----------|----------------|----------------------|---------|
| 0 | `fn status(&self) -> String` | `()` | `serialize(&())` |
| 1 | `fn process(&self, input: String) -> String` | `(String,)` | `serialize(&("hello".to_string(),))` |
| 2 | `fn add(&self, a: i64, b: i64) -> i64` | `(i64, i64)` | `serialize(&(3i64, 7i64))` |
| N | `fn foo(&self, a: A, b: B, c: C) -> R` | `(A, B, C)` | `serialize(&(a, b, c))` |

This encoding is uniform — there are no special cases. The `#[plugin_impl]`
macro generates the deserialization code automatically. Host-side callers using
`call_method` must pass the tuple-encoded input:

```rust
// Zero args
let result: String = handle.call_method(0, &()).unwrap();

// One arg
let result: String = handle.call_method(1, &("hello".to_string(),)).unwrap();

// Two args
let result: i64 = handle.call_method(2, &(3i64, 7i64)).unwrap();
```

**Breaking change (v0.0.5):** Prior to 0.0.5, single-argument methods used bare
value encoding (not tuple-wrapped). All methods now use tuple encoding uniformly.

### Free Buffer (PluginAllocated only)

```c
void free_buffer(uint8_t* ptr, size_t len);
```

Rust type:

```rust
unsafe extern "C" fn(*mut u8, usize)
```

Called by the host after reading the output buffer. Reconstructs a
`Box<[u8]>` from `(ptr, len)` and drops it. For `Arena` plugins the
descriptor's `free_buffer` field is null; the host reuses the arena buffer
directly and does not call any deallocation hook.

---

## Status Codes

All `i32`. Returned by vtable function pointers.

| Code | Constant | Meaning |
|------|----------|---------|
| `0` | `STATUS_OK` | Success. Output buffer contains the serialized result. |
| `-1` | `STATUS_BUFFER_TOO_SMALL` | Output buffer too small (Arena only). `out_len` contains the required size; host grows arena and retries. |
| `-2` | `STATUS_SERIALIZATION_ERROR` | Serialization or deserialization failed at the FFI boundary. |
| `-3` | `STATUS_PLUGIN_ERROR` | Plugin returned an error. Output buffer contains a serialized `PluginError`. |
| `-4` | `STATUS_PANIC` | Panic caught via `catch_unwind` at the `extern "C"` boundary. |
| `-5` | `STATUS_STREAM_END` | A server stream has no more items. |
| `-6` | `STATUS_INVALID_INDEX` | A host-function table has no function at the dispatch index. |
| `-7` | `STATUS_CANCELLED` | An async call ended because the host cancelled it. Only the completion callback of a native async call gives it, with no output. |

---

## Native Async Entry Points

An `async fn` method of a native plugin has an async entry point beside its sync vtable shim (FIDIUS-A-0012). The vtable does not change. The descriptor's `async_methods` table lists the entry points; `async_drop` ends each call. A method that takes or returns a `Stream<T>`, or has `#[wire(raw)]`, has no entry point.

### AsyncMethodEntry

`#[repr(C)]`, 16 bytes on 64-bit platforms.

| Offset | Size | Field | Type | Description |
|--------|------|-------|------|-------------|
| 0 | 4 | `method_index` | `u32` | The vtable index of the `async fn` method. |
| 4 | 4 | _(padding)_ | | Alignment padding before pointer. |
| 8 | 8 | `start` | `AsyncStartFn` | Starts a call. |

### Start

```c
void* start(
    void*                  instance,    // instance from the descriptor's `construct`
    const uint8_t*         in_ptr,      // serialized input, same wire as the sync call
    uint32_t               in_len,      // input byte count
    AsyncCompletionFn      completion,  // the host's callback
    void*                  ctx          // the host's context, given back to `completion`
) -> void*;                             // call handle, never null
```

Rust type (`AsyncStartFn`):

```rust
unsafe extern "C" fn(*mut c_void, *const u8, u32, AsyncCompletionFn, *mut c_void) -> *mut c_void
```

- The plugin decodes the input before `start` returns. The host can free the input at once.
- `start` returns at once. The method runs on the plugin's tokio runtime.
- The instance must stay alive until the completion.

### Completion callback

```rust
unsafe extern "C" fn(ctx: *mut c_void, status: i32, out_ptr: *const u8, out_len: u32)
```

Rust type: `AsyncCompletionFn`.

- The plugin calls it **exactly once** for each started call, on a plugin thread, after the task has stopped.
- `status` is `STATUS_OK`, `STATUS_PLUGIN_ERROR`, `STATUS_PANIC`, `STATUS_SERIALIZATION_ERROR` or `STATUS_CANCELLED`. The output bytes are the same as the sync call gives for that status.
- The output is lent for the callback only. The host copies what it needs. The plugin frees the bytes when the callback returns. The host does not call `free_buffer` for them, whatever the buffer strategy.
- For `STATUS_CANCELLED`, the output is null with length 0.
- The host must not block in the callback, and must not unwind out of it.

### Async drop

```rust
unsafe extern "C" fn(handle: *mut c_void)
```

The host calls `async_drop` exactly once for each call handle: after the completion, or earlier to cancel. A cancel aborts the task at its next await point. Its destructors run, and then the completion fires with `STATUS_CANCELLED`. A task in sync code stops only at its next await point. A completion that races a cancel still fires exactly once, and never with a result after `STATUS_CANCELLED`.

---

## Load Sequence

With `require_signature`, the host verifies the `.sig` file against its trusted Ed25519 public keys before the first step. It does not open a dylib that does not verify.

The host loads a plugin dylib through the following sequence:

1. **Architecture check** -- Read binary header to verify format (ELF, Mach-O, PE) and architecture (x86_64, aarch64) match the host platform.
2. **dlopen** -- Open the shared library via `libloading::Library::new()`.
3. **dlsym** -- Look up the symbol `fidius_get_registry` (signature: `extern "C" fn() -> *const PluginRegistry`).
4. **Call registry function** -- Invoke `fidius_get_registry()` to obtain the registry pointer.
5. **Validate magic** -- Compare `registry.magic` with `FIDIUS_MAGIC`. Reject on mismatch.
6. **Validate registry version** -- Compare `registry.registry_version` with `REGISTRY_VERSION`. Reject on mismatch.
7. **Iterate descriptors** -- For each of `registry.plugin_count` descriptors:
   - **Validate ABI version** -- Compare `descriptor.abi_version` with `ABI_VERSION`. Reject on mismatch.
   - **Copy strings** -- Read `interface_name` and `plugin_name` as `CStr`, convert to owned `String`.
   - **Copy metadata** -- Build `PluginInfo` from descriptor fields.
8. **Interface validation** (optional) -- If the host has expected values for `interface_hash` or `buffer_strategy`, compare each against the plugin's values.
9. **Async worker count** (optional) -- If the host set `async_workers(n)`, call the plugin's `fidius_set_async_workers(n)` export. A plugin without the export is skipped.

---

## Interface Hashing Algorithm

FNV-1a 64-bit, used to detect ABI drift at load time.

### Constants

| Name | Value |
|------|-------|
| FNV offset basis | `0xcbf29ce484222325` |
| FNV prime | `0x100000001b3` |

Both `fnv1a` and `interface_hash` are public API, defined in `fidius_core::hash` and re-exported from the `fidius::` facade crate.

### `fnv1a(bytes: &[u8]) -> u64`

```
hash = FNV_OFFSET_BASIS
for each byte in bytes:
    hash = hash XOR byte
    hash = hash * FNV_PRIME  (wrapping multiplication)
return hash
```

This function is `const fn` and can be evaluated at compile time.

### `interface_hash(signatures: &[&str]) -> u64`

1. Copy the input slice and sort lexicographically (ensures order-independence).
2. Join sorted signatures with `"\n"` as separator.
3. Return `fnv1a(combined.as_bytes())`.

### Signature String Format

Each required method produces a canonical signature string:

```
name:arg_type_1,arg_type_2->return_type
```

- The `self` parameter is excluded.
- Types are the `TokenStream::to_string()` representation of the `syn::Type`.
- Optional methods are **excluded** from the interface hash.

### Properties

- **Deterministic:** Same trait definition always produces the same hash.
- **Order-independent:** Method declaration order does not affect the hash (signatures are sorted).
- **Case-sensitive:** `String` and `string` produce different hashes.
- **Optional-method-stable:** Adding optional methods does not change the hash. For a native plugin, `method_ids` covers the order and the optional methods.

---

## Registry Export Symbol

Each plugin cdylib exports a single entry point:

```rust
#[no_mangle]
pub extern "C" fn fidius_get_registry() -> *const PluginRegistry
```

Generated by `fidius::fidius_plugin_registry!()`. The registry is built on first call from descriptors collected via `inventory` and cached in a `OnceLock`.

The same macro emits optional exports. A host that does not find one skips it with no error.

| Symbol | Signature | When | Description |
|--------|-----------|------|-------------|
| `fidius_get_host_imports` | `extern "C" fn() -> *const HostImportRegistry` | Always | The host interfaces the plugin can call. See [Host Functions](../../explanation/host-functions/). |
| `fidius_set_async_workers` | `extern "C" fn(n: u32) -> i32` | With the `async` feature | Sets the worker count of the plugin's tokio runtime. |

### `fidius_set_async_workers`

The worker count of a native plugin's tokio runtime is, in this order: the host's value, the plugin author's default (`fidius_plugin_registry!(async_workers = N)`), or 1. The count is fixed when the runtime starts, at the first async call. The host sends its value at load (`PluginHostBuilder::async_workers(n)`).

| Return | Constant | Meaning |
|--------|----------|---------|
| `0` | `WORKERS_OK` | The value is in effect. |
| `-1` | `WORKERS_INVALID` | `n` is 0 or more than 256. |
| `-2` | `WORKERS_TOO_LATE` | The runtime already runs with a different count. The same count gives `0`. |

The host turns `-1` and `-2` into `LoadError::AsyncWorkersRefused`.

---

## See Also

- [#[plugin_interface] Reference](../api/rust/fidius-macro/interface/) -- macro that generates vtable and constants
- [#[plugin_impl] Reference](../api/rust/fidius-macro/impl_macro/) -- macro that generates shims and descriptors
- [Host API Reference](../api/rust/fidius-host/) -- host-side loading API
- [Errors Reference](../errors/) -- error types for load and call failures
