---
title: "How to add async methods to a plugin interface"
---

<!-- Copyright 2026 Colliery, Inc. Licensed under Apache-2.0. -->

This guide shows how to declare and implement `async fn` methods in a Fidius
plugin trait. One trait source builds for a native plugin and for a WASM guest.
A host calls the methods with `call_method_async` and awaits the result. For
what the call does on each backend, and how cancel and time limits work, read
[Async calls](../../explanation/async-calls/).

## Prerequisites

- A working Fidius interface crate and plugin crate (see
  [How to scaffold a project](../scaffold-project/))
- Familiarity with Rust `async`/`await`

## 1. Enable the `async` feature in the plugin crate

> **Note:** Only the [tokio](https://tokio.rs/) runtime is supported. Other
> async runtimes (async-std, smol, etc.) are not compatible with the generated
> shims.

The interface crate does not need any changes for async -- `async fn` methods
in the trait are handled entirely by the proc macro. Only the plugin crate
needs the feature enabled.

In your **plugin crate's** `Cargo.toml`, enable the feature:

```toml
[dependencies]
fidius = { version = "0.7", features = ["async"] }
tokio = { version = "1", features = ["time"] }
```

The `async` feature gives the plugin its own tokio runtime
(`fidius::async_runtime`). Add the `tokio` features that your code uses.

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
(`AsyncProcessor_VTable`) for sync and async methods. `async` is not part of
the interface hash: if you make a method async, the hash does not change.

## 3. Implement async methods in the plugin

In your plugin crate, write the `impl` block with `async fn` just as you would
in normal Rust:

```rust
use my_interface::{plugin_impl, AsyncProcessor, __fidius_AsyncProcessor};

pub struct MyProcessor;

#[plugin_impl(AsyncProcessor)]
impl AsyncProcessor for MyProcessor {
    async fn process(&self, input: String) -> String {
        // You can .await here freely
        format!("processed: {}", input)
    }
}

fidius::fidius_plugin_registry!();
```

## 4. Set the worker count of the plugin runtime

The plugin runtime has 1 worker by default. If your methods do CPU work
between awaits, set a default worker count from 1 to 256:

```rust
fidius::fidius_plugin_registry!(async_workers = 4);
```

A host can set a different count at load with
`PluginHostBuilder::async_workers(n)`. The host's value wins.

The macro generates two paths for each `async fn`:

- An async entry point. `call_method_async` uses it. The method runs on the
  plugin runtime, and the host thread does not wait.
- A sync vtable shim. `call_method` uses it. The shim runs `block_on` on the
  plugin runtime, and the host thread waits for the result.

The [ABI specification](../../reference/abi-specification/#native-async-entry-points)
gives the entry points.

## 5. Call an async method from the host

Enable the `host` and `async` features of `fidius` in the host crate. Then
call the method with `call_method_async` and await the future. To set a time
limit, wrap the future in `tokio::time::timeout`:

```rust
let call = handle.call_method_async::<_, String>(0, &("hello".to_string(),));
match tokio::time::timeout(Duration::from_secs(5), call).await {
    Ok(result) => println!("{:?}", result),
    Err(_) => println!("stopped by the time limit"),
}
```

When `timeout` drops the future, the call is cancelled. A native plugin stops
the method at its next await point. The typed client of the interface has the
same call as `process_async`.

## 6. Async methods in a WASM guest (WASI 0.3)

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
fidius = { version = "0.7", features = ["wasi-p3"] }
wit-bindgen = "0.62"
```

Or the two guest crates:

```toml
[dependencies]
fidius-guest = { version = "0.7", features = ["wasi-p3"] }
fidius-macro = { version = "0.7", features = ["wasi-p3"] }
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

To load a WASI 0.3 component, the host needs the `wasi-p3` feature: on
`fidius` together with `host`, or on `fidius-host`.

`examples/examples/09_async_calls.rs` builds one async plugin as a native
library and as a WASI 0.3 component, and calls both. To run it, use this
command:

```sh
cargo +1.100.0 run -p fidius-examples --features wasi-p3 --example 09_async_calls
```

## Things to keep in mind

- You can mix sync and async methods in the same trait. A sync method has no
  async entry point: `call_method_async` runs it on a blocking thread, with no
  cancel.
- A cancel stops a native method only at an await point. Code that does not
  await, or a blocking call, runs on until it returns.
- The impl type must be `Sync`: the task of an async call holds a reference
  to it.
- Tasks that your method spawns run on the plugin runtime
  (`fidius::async_runtime::handle()`). A cancel of the call does not stop
  them. They stop when the host unloads the plugin.
- A WASM guest loses its in-memory state when a call is cancelled. Pass
  state in and out through the calls.

## See also

- [How to scaffold a project](../scaffold-project/) -- generate interface and
  plugin crates with the CLI
- [Async calls](../../explanation/async-calls/) -- what the host call does on
  each backend, cancel, time limits and the limits
- [How to ship multiple plugins per dylib](../multiple-plugins-per-dylib/) --
  all plugins in a dylib share one async runtime
- [How to inspect a plugin](../inspect-plugin/) -- verify your compiled plugin
  metadata
