---
title: "Errors Reference"
---

<!-- Copyright 2026 Colliery, Inc. Licensed under Apache-2.0. -->

All error types in the Fidius plugin framework, with causes and resolutions.

**Source:** `crates/fidius-host/src/error.rs`, `crates/fidius-core/src/wire.rs`, `crates/fidius-core/src/error.rs`, `crates/fidius-core/src/package.rs`

---

## LoadError

Errors that can occur when loading a plugin. Defined in `fidius_host::error`.

Derives `Debug` and `thiserror::Error`.

```rust
pub enum LoadError {
    LibraryNotFound { path: String },
    SymbolNotFound { path: String },
    InvalidMagic,
    IncompatibleRegistryVersion { got: u32, expected: u32 },
    IncompatibleAbiVersion { got: u32, expected: u32 },
    InterfaceHashMismatch { got: u64, expected: u64 },
    InterfaceNameMismatch { plugin: String, got: String, expected: String },
    MethodMoved { plugin: String, method: String, index: usize },
    BufferStrategyMismatch { got: u8, expected: u8 },
    ArchitectureMismatch { expected: String, got: String },
    SignatureInvalid { path: String },
    SignatureRequired { path: String },
    PluginNotFound { name: String },
    PluginNotVerified { name: String, skipped: Vec<LoadError> },
    PluginNameRequired { path: String, available: Vec<String> },
    PluginNotInPackage { path: String, name: String, available: Vec<String> },
    NotLoadable { path: String, reason: String },
    UnsupportedOption { option: &'static str, runtime: &'static str },
    RuntimeNotEnabled { runtime: &'static str, feature: &'static str },
    ConfigRefused { name: String },
    LibLoading(libloading::Error),
    Io(std::io::Error),
}
```

### Variant Details

#### `LibraryNotFound`

```
library not found: {path}
```

| | |
|---|---|
| **Trigger** | `dlopen` fails with an error message containing "No such file" or "not found". |
| **Fields** | `path: String` -- display path of the dylib. |
| **Resolution** | Verify the dylib exists at the specified path. Check search paths configured on `PluginHostBuilder`. |

#### `SymbolNotFound`

```
symbol 'fidius_get_registry' not found in {path}
```

| | |
|---|---|
| **Trigger** | `dlsym("fidius_get_registry")` fails. The library was opened but does not export the expected symbol. |
| **Fields** | `path: String` -- display path of the dylib. |
| **Resolution** | Ensure the plugin crate calls `fidius::fidius_plugin_registry!()` in its `lib.rs` and is compiled as a `cdylib`. |

#### `InvalidMagic`

```
invalid magic bytes (expected FIDIUS\0\0)
```

| | |
|---|---|
| **Trigger** | The `magic` field of the `PluginRegistry` does not equal `b"FIDIUS\0\0"`. |
| **Fields** | None. |
| **Resolution** | The dylib is not a Fidius plugin, or its registry is corrupt. Rebuild the plugin. |

#### `IncompatibleRegistryVersion`

```
incompatible registry version: got {got}, expected {expected}
```

| | |
|---|---|
| **Trigger** | `registry.registry_version != REGISTRY_VERSION`. The plugin was built against a different `fidius-core` version with a different registry layout. |
| **Fields** | `got: u32`, `expected: u32`. |
| **Resolution** | Rebuild the plugin against the same `fidius-core` version as the host. |

#### `IncompatibleAbiVersion`

```
incompatible ABI version: got {got}, expected {expected}
```

| | |
|---|---|
| **Trigger** | `descriptor.abi_version != ABI_VERSION`. The plugin's descriptor layout does not match the host's expectation. |
| **Fields** | `got: u32`, `expected: u32`. |
| **Resolution** | Rebuild the plugin against the same `fidius-core` version as the host. |

#### `InterfaceHashMismatch`

```
interface hash mismatch: got {got:#x}, expected {expected:#x}
```

| | |
|---|---|
| **Trigger** | The plugin's `interface_hash` does not match the hash of the interface that the host uses. `{Trait}Client::from_handle()`, `PluginHandle::check_interface()` and `load_wasm()` compare it. `load_python()` compares it too, and gives `PythonLoad`. `PluginHost::load()` compares it when `PluginHostBuilder::interface_hash()` is set. The plugin was compiled against a different version of the interface trait (method signatures changed). |
| **Fields** | `got: u64`, `expected: u64` (displayed as hex). |
| **Resolution** | Rebuild the plugin against the current version of the interface crate. Only changes to required method signatures affect the hash. |

#### `InterfaceNameMismatch`

```
plugin '{plugin}' is of the interface '{got}', and the host expects '{expected}'
```

| | |
|---|---|
| **Trigger** | `{Trait}Client::from_handle()` or `PluginHandle::check_interface()` got a plugin of another trait. |
| **Fields** | `plugin: String`, `got: String`, `expected: String`. |
| **Resolution** | Load a plugin of the expected interface, or use the client of the other one. |

#### `MethodMoved`

```
plugin '{plugin}' does not have '{method}' as method {index} of its interface: the methods moved, or an optional one changed, after it was built. Build the plugin again
```

| | |
|---|---|
| **Trigger** | A native plugin has the right required methods, but not in the same places. An optional method was added between other methods, removed or changed, or the methods changed their order. A call would run another method. `{Trait}Client::from_handle()` and `PluginHandle::check_interface()` compare the places. |
| **Fields** | `plugin: String`, `method: String` (the method that the host expects), `index: usize` (its vtable slot). |
| **Resolution** | Build the plugin again with the current interface crate. To keep old plugins, put new optional methods at the end of the trait. |

#### `BufferStrategyMismatch`

```
buffer strategy mismatch: got {got}, expected {expected}
```

| | |
|---|---|
| **Trigger** | The plugin's `buffer_strategy` does not match the expected strategy. |
| **Fields** | `got: u8`, `expected: u8`. Values: `1` = PluginAllocated, `2` = Arena. (`0` is reserved — previously `CallerAllocated`, removed in 0.1.0.) |
| **Resolution** | Ensure the plugin implements the same interface with the same `buffer` attribute. |

#### `ArchitectureMismatch`

```
architecture mismatch: expected {expected}, got {got}
```

| | |
|---|---|
| **Trigger** | The dylib binary format or CPU architecture does not match the host. Detected by reading the binary header before `dlopen`. |
| **Fields** | `expected: String`, `got: String`. |
| **Resolution** | Cross-compile the plugin for the host's target architecture. |

#### `SignatureInvalid`

```
signature verification failed for {path}
```

| | |
|---|---|
| **Trigger** | The signature exists but the Ed25519 signature does not verify against any trusted key. The dylib may have been tampered with, or was signed with an untrusted key. |
| **Fields** | `path: String`. |
| **Resolution** | Re-sign the plugin with a trusted key, or add the signing key to the host's trusted keys. |

#### `SignatureRequired`

```
signature required but no .sig file found for {path}
```

| | |
|---|---|
| **Trigger** | `require_signature` is `true` on the host, but the plugin has no signature. For a native plugin, `PluginHost::load` gives this in the `skipped` list of `PluginNotVerified`. |
| **Fields** | `path: String`. |
| **Resolution** | Sign the plugin with `fidius sign --key <secret_key> <dylib>`. |

#### `PluginNotFound`

```
plugin '{name}' not found
```

| | |
|---|---|
| **Trigger** | `PluginHost::load(name)` searched all configured paths and found no plugin with the given name. |
| **Fields** | `name: String`. |
| **Resolution** | Verify the plugin name matches the impl type name used with `#[plugin_impl]`. Check that the dylib is in one of the configured search paths. |

#### `PluginNotVerified`

```
plugin '{name}' not found in a verified library; skipped: {reasons}
```

| | |
|---|---|
| **Trigger** | `require_signature` is `true`, no library with a valid signature has the plugin, and the search skipped at least one library whose signature did not verify. The host does not open such a library, so it cannot know if the plugin is in it. |
| **Fields** | `name: String`, `skipped: Vec<LoadError>` -- a `SignatureRequired` or `SignatureInvalid` for each skipped library, or an `Io` when a file could not be read. Each one has the path in its text. |
| **Resolution** | Find the library of the plugin in the list, and sign it with a trusted key. If it is not in the list, check the plugin name. |

#### Errors of `load_path`

Only `PluginHost::load_path` gives these.

| Variant | Trigger | Resolution |
|---|---|---|
| `PluginNameRequired` | The library has several plugins, and the call names none. | Name one of `available`. |
| `PluginNotInPackage` | The library or package does not have the named plugin. | Use a name from `available`. |
| `NotLoadable` | The path is a folder with no valid `package.toml`, the source of a Rust plugin, or a library with no plugins. | Give the path of a built library, or of a Python or WASM package. |
| `UnsupportedOption` | The runtime of the plugin does not support an option of the load. | Remove the option. |
| `RuntimeNotEnabled` | The host is built without the feature for this runtime. | Build the host with the `feature` in the error. |

#### `ConfigRefused`

```
plugin '{name}' made no instance: it needs a config, the config has the wrong type, or its `configure` panicked
```

| | |
|---|---|
| **Trigger** | A native plugin gave no instance to `PluginHandle::from_loaded()`, `from_descriptor()`, `configure_from_loaded()` or `configure_in_process()`, or to `PluginHost::load_path`. |
| **Fields** | `name: String`. |
| **Resolution** | Give a config of the type that the plugin declares. If `configure` panicked, the message of the panic is on stderr. A panic in a plugin built with fidius 0.6.1 or earlier still ends the host: build it again. |

#### `LibLoading`

```
libloading error: {0}
```

| | |
|---|---|
| **Trigger** | A `libloading::Error` that does not match the "not found" pattern. May indicate permission issues, missing dependencies, or corrupt binaries. |
| **Fields** | The inner `libloading::Error`. |
| **Resolution** | Check file permissions, system library dependencies, and binary integrity. |

#### `Io`

```
io error: {0}
```

| | |
|---|---|
| **Trigger** | An `std::io::Error` from filesystem operations (reading directories, reading signature files). |
| **Fields** | The inner `std::io::Error`. |
| **Resolution** | Check filesystem permissions and that search path directories exist. |

---

## CallError

Errors that can occur when calling a plugin method via `PluginHandle::call_method`. Defined in `fidius_host::error`.

Derives `Debug` and `thiserror::Error`.

```rust
pub enum CallError {
    Serialization(String),
    Deserialization(String),
    Plugin(PluginError),
    Panic,
    BufferTooSmall,
    NotImplemented { bit: u32 },
    InvalidMethodIndex { index: usize, count: u32 },
    UnknownStatus { code: i32 },
}
```

### Variant Details

#### `Serialization`

```
serialization error: {0}
```

| | |
|---|---|
| **Trigger** | Input serialization failed (before FFI call), or the plugin returned `STATUS_SERIALIZATION_ERROR` (`-2`), or an unknown status code was received. |
| **Fields** | `String` -- error description. |
| **Resolution** | Ensure the input type implements `Serialize` correctly and matches the type expected by the plugin method. |

#### `Deserialization`

```
deserialization error: {0}
```

| | |
|---|---|
| **Trigger** | Output deserialization failed after a successful FFI call (`STATUS_OK`), or `PluginError` deserialization failed when handling `STATUS_PLUGIN_ERROR`. |
| **Fields** | `String` -- error description. |
| **Resolution** | Ensure the output type parameter `O` matches the type the plugin method actually returns. Both host and plugin always use bincode, so type mismatch is the usual cause. |

#### `Plugin`

```
plugin error: {0}
```

| | |
|---|---|
| **Trigger** | The plugin method returned `STATUS_PLUGIN_ERROR` (`-3`). The output buffer contained a serialized `PluginError` which was successfully deserialized. |
| **Fields** | `PluginError` -- contains `code`, `message`, and optional `details`. |
| **Resolution** | Application-specific. Inspect `PluginError::code` and `PluginError::message` for the plugin's error details. |

#### `Panic`

```
plugin panicked during method call
```

| | |
|---|---|
| **Trigger** | The plugin returned `STATUS_PANIC` (`-4`). A panic occurred inside the plugin method and was caught by `catch_unwind` in the FFI shim. |
| **Fields** | None. |
| **Resolution** | Debug the plugin. The panic message is not reliably available across FFI. |

#### `BufferTooSmall`

```
buffer too small
```

| | |
|---|---|
| **Trigger** | The plugin returned `STATUS_BUFFER_TOO_SMALL` (`-1`). Only used with the `Arena` buffer strategy — the host retries once with a larger buffer before surfacing this error. The retry is automatic, so `CallError::BufferTooSmall` usually indicates a bug in the plugin's size reporting or a pathological case (output larger than the arena max). `PluginAllocated` plugins never return this status. |
| **Fields** | None. |
| **Resolution** | Check the plugin's Arena write logic: it must report the required byte count in `*out_cap` when returning `STATUS_BUFFER_TOO_SMALL`, and must succeed on the retry with that size. |

#### `NotImplemented`

```
method not implemented (capability bit {bit} not set)
```

| | |
|---|---|
| **Trigger** | An optional method was called but the plugin does not implement it (the corresponding capability bit is not set). This variant is reserved for that exact case — not for out-of-range method indices (see `InvalidMethodIndex`). |
| **Fields** | `bit: u32` -- the capability bit index. |
| **Resolution** | Check `PluginHandle::has_capability(bit)` before calling optional methods. Use a plugin that implements the required optional method. |

#### `InvalidMethodIndex`

```
invalid method index {index} (plugin has {count} method(s))
```

| | |
|---|---|
| **Trigger** | `call_method` was invoked with a method index greater than or equal to the plugin's `method_count`. Indicates a programming error in the caller (typo, stale constant, wrong plugin). |
| **Fields** | `index: usize` -- the index passed. `count: u32` -- the plugin's actual method count. |
| **Resolution** | Fix the caller. Use the `METHOD_*` constants from the interface's generated companion module rather than hard-coded indices. |

#### `UnknownStatus`

```
unknown FFI status code: {code}
```

| | |
|---|---|
| **Trigger** | The plugin's FFI shim returned a status code the host does not recognize. Usually indicates a version mismatch between host and plugin. |
| **Fields** | `code: i32` -- the unrecognized status value. |
| **Resolution** | Ensure host and plugin are built against compatible fidius versions. |

---

## WireError

Errors from wire format serialization/deserialization. Defined in `fidius_core::wire`.

Derives `Debug` and `thiserror::Error`.

```rust
pub enum WireError {
    Bincode(bincode::Error),
}
```

### Variant Details

#### `Bincode`

```
bincode wire error: {0}
```

| | |
|---|---|
| **Trigger** | `bincode` serialization or deserialization failed. This is the only wire format — build profile has no effect. |
| **Fields** | Inner `bincode::Error`. |

---

## PluginError

Business logic error returned by plugin method implementations. Defined in `fidius_core::error`. Serialized across the FFI boundary. Implements `std::error::Error` (via `thiserror`), so it composes with standard Rust error handling (`?`, `anyhow`, etc.).

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginError {
    pub code: String,
    pub message: String,
    pub details: Option<String>,
}
```

| Field | Description |
|-------|-------------|
| `code` | Machine-readable error code (e.g., `"INVALID_INPUT"`, `"NOT_FOUND"`). |
| `message` | Human-readable error message. |
| `details` | Optional structured details as a JSON string (stored as `String` rather than `serde_json::Value` for bincode compatibility -- see [Wire Format](../../explanation/wire-format/#pluginerrordetails--still-stringified-json) for rationale). |

### Display Format

```
[{code}] {message}
```

### Constructors

```rust
pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self
```

Create a `PluginError` without details.

```rust
pub fn with_details(
    code: impl Into<String>,
    message: impl Into<String>,
    details: serde_json::Value,
) -> Self
```

Create a `PluginError` with structured details. The `serde_json::Value` is serialized to a JSON string for storage — bincode cannot deserialize a free-form `serde_json::Value` directly (no `deserialize_any`), so storing it as a `String` keeps the error struct bincode-compatible.

### Accessors

```rust
pub fn details_value(&self) -> Option<serde_json::Value>
```

Parse the `details` field back into a `serde_json::Value`. Returns `None` if details is absent or fails to parse.

---

## PackageError

Errors that can occur when loading or building a source package. Defined in
`fidius_core::package`.

Derives `Debug` and `thiserror::Error`.

```rust
pub enum PackageError {
    ManifestNotFound { path: String },
    ParseError(toml::de::Error),
    Io(std::io::Error),
    BuildFailed(String),
}
```

### Variant Details

#### `ManifestNotFound`

```
package.toml not found in {path}
```

| | |
|---|---|
| **Trigger** | The specified directory does not contain a `package.toml` file. |
| **Fields** | `path: String` -- display path of the directory. |
| **Resolution** | Ensure the directory contains a `package.toml` file. |

#### `ParseError`

```
failed to parse package.toml: {0}
```

| | |
|---|---|
| **Trigger** | The `package.toml` file contains invalid TOML syntax, is missing required `[package]` header fields, or the `[metadata]` section does not match the host-defined schema type `M`. |
| **Fields** | Inner `toml::de::Error` with line/column and field information. |
| **Resolution** | Fix the TOML syntax or add the missing fields. If using a typed schema, ensure the `[metadata]` section matches all required fields in the schema struct. |

#### `Io`

```
io error reading package.toml: {0}
```

| | |
|---|---|
| **Trigger** | An `std::io::Error` from reading the manifest file or scanning directories. |
| **Fields** | The inner `std::io::Error`. |
| **Resolution** | Check file permissions and that the path exists. |

#### `BuildFailed`

```
package build failed: {0}
```

| | |
|---|---|
| **Trigger** | `cargo build` returned a non-zero exit code inside `build_package`, or `Cargo.toml` was not found in the package directory. |
| **Fields** | `String` -- stderr output from `cargo build`, or a descriptive message. |
| **Resolution** | Fix the compilation errors reported in the message. Ensure the package directory contains both `package.toml` and `Cargo.toml`. |

---

## See Also

- [Host API Reference](../api/rust/fidius-host/) -- where these errors are returned
- [ABI Specification](../abi-specification/) -- status codes that map to `CallError` variants
- [#[plugin_impl] Reference](../api/rust/fidius-macro/impl_macro/) -- shim code that produces status codes
- [Package Manifest Reference](../package-manifest/) -- `package.toml` format and functions that return `PackageError`
