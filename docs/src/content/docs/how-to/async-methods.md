---
title: "How to add async methods to a plugin interface"
---

<!-- Copyright 2026 Colliery, Inc. Licensed under Apache-2.0. -->

This guide shows how to declare and implement `async fn` methods in a Fidius
plugin trait. The generated FFI shims remain synchronous (`extern "C"`), but
internally call `block_on` on a per-dylib tokio runtime so your implementation
code can use `.await`.

## Prerequisites

- A working Fidius interface crate and plugin crate (see
  [How to scaffold a project](../scaffold-project/))
- Familiarity with Rust `async`/`await`

## 1. Enable the `async` feature on `fidius-core`

> **Note:** Only the [tokio](https://tokio.rs/) runtime is supported. Other
> async runtimes (async-std, smol, etc.) are not compatible with the generated
> shims.

The interface crate does not need any changes for async -- `async fn` methods
in the trait are handled entirely by the proc macro. Only the plugin crate
needs the feature enabled.

In your **plugin crate's** `Cargo.toml`, enable the feature:

```toml
[dependencies]
fidius-core = { version = "0.1", features = ["async"] }
tokio = { version = "1", features = ["full"] }
```

The `async` feature gates the `fidius_core::async_runtime` module and pulls in
`tokio` as a dependency.

## 2. Declare `async fn` in the interface trait

In your interface crate, mark any method as `async fn`. All other attributes
work the same way:

```rust
#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait AsyncProcessor: Send + Sync {
    async fn process(&self, input: String) -> String;
}
```

The `#[plugin_interface]` macro generates the same `#[repr(C)]` vtable struct
(`AsyncProcessor_VTable`) regardless of whether methods are sync or async. The
FFI function pointer signature is always:

```rust
unsafe extern "C" fn(*const u8, u32, *mut *mut u8, *mut u32) -> i32
```

## 3. Implement async methods in the plugin

In your plugin crate, write the `impl` block with `async fn` just as you would
in normal Rust:

```rust
use my_interface::{plugin_impl, AsyncProcessor};

pub struct MyProcessor;

#[plugin_impl(AsyncProcessor)]
impl AsyncProcessor for MyProcessor {
    async fn process(&self, input: String) -> String {
        // You can .await here freely
        format!("processed: {}", input)
    }
}

fidius_core::fidius_plugin_registry!();
```

## 4. Generated shim and runtime

The macro generates a synchronous FFI shim that calls `block_on` on a per-dylib tokio runtime -- see the [ABI specification](../../reference/abi-specification/) for the generated code and the [async runtime explanation](../../reference/api/rust/fidius-core/async_runtime/) for runtime lifecycle details.

## 5. Async methods in a WASM guest (WASI 0.3)

In a WASM guest, an `async fn` builds as a component-model async export on
WASI 0.3: the WIT marks the method `async func`, and the host awaits it. The
trait source is the same as for a native plugin. This needs:

- Rust 1.100 or later with target `wasm32-wasip3`
  (`rustup target add wasm32-wasip3`);
- the `wasi-p3` feature (off by default), on the `fidius` facade, or on
  `fidius-macro` and `fidius-guest`;
- `wit-bindgen = "0.62"` in the guest crate.

Use the facade:

```toml
[dependencies]
fidius = { version = "0.5", features = ["wasi-p3"] }
wit-bindgen = "0.62"
```

Or the two guest crates:

```toml
[dependencies]
fidius-guest = { version = "0.5", features = ["wasi-p3"] }
fidius-macro = { version = "0.5", features = ["wasi-p3"] }
wit-bindgen = "0.62"
```

With the facade, the interface uses `crate = "fidius"`, and the client is
`fidius::http::p3`. The interface hash covers type paths as you write them:
write each type with the same path in the guest and in the host. For example,
`fidius::PluginError` and `fidius_guest::PluginError` give different hashes.

Inside an async method, `fidius_guest::http::p3` is the async HTTP client
(wasi:http 0.3). It takes the same `Request` and gives the same `Response` as
the blocking `fidius_guest::http` client. The host's egress policy still
decides each request.

```rust
#[plugin_impl(Fetcher, crate = "fidius_guest")]
impl Fetcher for MyFetcher {
    async fn fetch(&self, url: String) -> String {
        match fidius_guest::http::p3::get(&url).await {
            Ok(resp) => resp.text(),
            Err(e) => format!("ERROR: {e}"),
        }
    }

    fn name(&self) -> String {
        "fetcher".to_string()
    }
}
```

```sh
cargo build --target wasm32-wasip3 --release
```

Rules:

- An interface with at least one `async fn` builds for `wasm32-wasip3` only.
  Its sync methods stay plain `func` exports.
- An interface with no `async fn` builds for `wasm32-wasip2` exactly as
  before, with the same imports. It does not need the feature.
- Without the `wasi-p3` feature, or on another wasm target, a wasm build of an
  interface with an `async fn` fails with a clear error.
- An `async fn` that takes or returns a `fidius::Stream<T>` is not supported
  in a WASM guest.
- `#[wire(raw)]` is not supported on async methods.
- `async` is not part of the interface hash, so making a method async does
  not change the hash.
- WASI 0.3 is pinned at 0.3.0 (`wasip3 = "=0.9.0"` in fidius-guest), the
  version the host's wasmtime 51 provides.

The host-side call of an async WASM export is a separate step (FIDIUS-T-0212).

## Things to keep in mind

- For a native plugin, the FFI boundary is always synchronous. The host calls
  `extern "C"` functions and blocks until they return. Async is an
  implementation detail inside the plugin. A WASM guest is different: see
  section 5.
- You can mix sync and async methods in the same trait. Each method's shim is
  generated independently.
- If your async method needs to spawn tasks, they run on the dylib's
  `FIDIUS_RUNTIME` and must complete before the shim returns (since `block_on`
  waits for the future to resolve).

## See also

- [How to scaffold a project](../scaffold-project/) -- generate interface and
  plugin crates with the CLI
- [How to ship multiple plugins per dylib](../multiple-plugins-per-dylib/) --
  all plugins in a dylib share one async runtime
- [How to inspect a plugin](../inspect-plugin/) -- verify your compiled plugin
  metadata
