---
title: "Async Calls"
---

<!--
Copyright 2026 Colliery, Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

`PluginHandle::call_method` is a blocking call: the host thread waits until
the plugin returns. `PluginHandle::call_method_async` is the async form. It
gives a future that the host awaits on its own tokio runtime. While the
plugin waits on I/O, no host thread waits with it. Dropping the future is the
cancel. The decision is FIDIUS-A-0012.

The sync `call_method` does not change. Both calls take the same method
index and the same tuple-encoded arguments, and give the same `CallError`
values.

## A host sets the time limit

Fidius has no timeout of its own. The host wraps the call in
`tokio::time::timeout`. When the time is up, `timeout` drops the future, and
the drop cancels the call where the backend can.

```rust
use std::time::Duration;

use fidius::{CallError, PluginHandle};

async fn execute_with_limit(handle: &PluginHandle, id: u64) -> Result<String, String> {
    // Method 0 is `async fn execute(&self, id: u64) -> String`.
    let call = handle.call_method_async::<_, String>(0, &(id,));
    match tokio::time::timeout(Duration::from_secs(30), call).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e @ CallError::Plugin(_))) => Err(format!("the plugin failed: {e}")),
        Ok(Err(e)) => Err(format!("the call failed: {e}")),
        Err(_elapsed) => Err("stopped by the time limit".into()),
    }
}
```

The future is `Send + 'static`: it owns what it needs, so a host can
`tokio::spawn` it and keep many calls in flight. The typed client that
`#[plugin_interface]` generates has an async form of each typed method,
`<method>_async`, with the same future (for example
`client.execute_async(&id)`). Raw and streaming methods have no async form.

What the cancel does depends on the backend. The rest of this page says what
each backend does.

## Per backend

| Backend | How the call runs | Cancel on drop |
|---|---|---|
| Native, `async fn` with an async entry point | On the plugin's own tokio runtime. No host thread waits. | Yes, at the plugin's next await point. |
| Native, sync method | The sync call on a tokio blocking thread. | No. The call runs to its end. |
| WASM, WASI 0.3 `async func` export | Wasmtime's concurrent call. No host thread waits while the guest awaits. | Yes. The call's store is dropped. |
| WASM, WASI 0.2 (sync) export | Wasmtime's async call. Host I/O is async; guest code yields at each epoch tick. | Yes. The call's store is dropped. |
| Python | The sync call on a tokio blocking thread. | No. The call runs to its end. |

### Native plugins

Each `async fn` of a native plugin has an async entry point beside its sync
vtable shim. The host calls `start` with the input and a completion callback.
`start` spawns the method's future on the plugin's tokio runtime and returns
a handle at once. When the task has stopped, the plugin calls the callback
exactly once, with the status and the output. The
[ABI specification](../../reference/abi-specification/#native-async-entry-points)
has the contract. No waker crosses the boundary.

When the host drops the future, fidius calls the plugin's `async_drop`. That
aborts the task at its next await point, and its destructors run. The
callback then fires with `STATUS_CANCELLED`. The host future ends at once; it
does not wait for the task to stop.

A future that is not `Send` (for example, one that holds an `Rc` across an
await) still works. It runs on one blocking thread of the plugin's runtime,
and cancel is a signal it reads at each await. The host thread is still free.

A call in flight keeps the plugin instance alive until the plugin's
completion, also after a cancel or after the host dropped the handle.

When the last handle of a library drops, fidius stops the library's async
runtime and waits for its threads to end, then unloads the library
(FIDIUS-T-0220). The stop and the unload run on a host thread, never on a
plugin thread. If a runtime thread is still in plugin code after 5 seconds,
for example a call stuck in sync code, fidius keeps the library loaded and
logs why. Two loads of the same file share one runtime; it stops when the
last handle of either drops. On macOS, a library with thread-local
variables (every Rust plugin) is never really unloaded by the system; the
runtime still stops. A plugin built before the stop export existed is
unloaded as before.

The sync `call_method` of an async method still works. Its shim runs
`block_on` on the plugin's runtime, and it holds the host thread for the
call. It also works when the host thread is inside a tokio runtime, because
the plugin has its own copy of tokio.

### Native fallback

A sync method has no async entry point. For it, `call_method_async` runs the sync call on a tokio blocking thread
(`spawn_blocking`). The host's runtime threads stay free, but one blocking
thread waits for each call. There is no real cancel: dropping the future
leaves the call to finish.

### WASM: WASI 0.3

A guest built for `wasm32-wasip3` exports each `async fn` as an
`async func` (see [Async methods](../../how-to/async-methods/)). The host
calls it through wasmtime's concurrent call API. While the guest awaits, for
example on a wasi:http 0.3 request, no host thread waits. A host that loads
WASI 0.3 components needs the `wasi-p3` feature: on `fidius` with `host`, or
on `fidius-host`.

### WASM: WASI 0.2

A WASI 0.2 export is sync inside the guest, but the host calls it through
wasmtime's async call. Host I/O (wasi:http, sockets) is async, so the host
thread is free while the guest waits on it. Guest code that computes holds
the thread only until the next epoch tick (10 ms), when it yields.

### WASM cancel

Wasmtime cannot cancel one guest task. It can only drop the store that the
task runs in. So dropping the future of a WASM call drops its store: the guest
call ends, and its sockets, requests and host-function access go with it.

- A plain (unconfigured) plugin gives each call its own store. A drop ends
  that call only.
- A [configured instance](../configured-instances/) has one store. It runs
  **one call at a time**: a second call waits until the first ends or is
  dropped. A dropped call drops the store. The next call builds the instance
  again from its saved config. **In-memory state is lost.** A plugin that
  needs state passes it in and out through its calls: a trigger's cursor
  goes in and out through `poll`. If the build fails, that call gives
  `CallError::Backend`, and the next call tries again.

For calls at the same time on a configured plugin, hold several configured
instances, or build one for each call. Native plugins have no such limit.

Every WASM call runs with epoch interruption on, so a guest that loops does
not hold a host thread. The sync `call_method` blocks on the same async call:
a sync call to a guest that loops for ever does not return. Use
`call_method_async` with a timeout when a guest may loop. See
[Capabilities & the WASM Sandbox](../wasm-capabilities/#guest-cpu-epoch-interruption-no-fidius-timeout).

### Python

Python methods stay sync. `call_method_async` runs the sync call on a tokio
blocking thread, with no real cancel. A Python plugin with an `async def`
method fails at load with `PythonLoadError::AsyncMethod`, which names the
method.

## The limits

- **Sync code in a native plugin cannot be stopped.** A cancel stops the task
  at its next await point. A task in sync code or a blocking call runs on
  until it returns or awaits. The host future still ends at once.
- **A WASM cancel loses state.** The store is dropped. A configured instance
  is built again from its config on the next call, without its in-memory
  state.
- **One call at a time on a configured WASM instance.**
- **The fallback has no real cancel.** Sync methods of native plugins and
  Python plugins run on a blocking thread until the call ends.
- **A native library whose runtime does not stop in 5 seconds stays
  loaded** (a call stuck in sync code). On macOS the system keeps every Rust
  library loaded; its runtime still stops.

## The worker count of a native plugin's runtime

Each native plugin library with the `async` feature has one tokio runtime,
shared by the plugins in it. Its worker count is, in this order:

1. the host's value, from `PluginHostBuilder::async_workers(n)`;
2. the plugin author's default, from
   `fidius_plugin_registry!(async_workers = N)`;
3. 1.

The count is from 1 to 256. It is fixed when the runtime starts, at the first
async call. The host sends its value at load through the plugin's optional
`fidius_set_async_workers` export; a plugin without the export loads as
before. If the runtime already runs with a different count, the load fails
with `LoadError::AsyncWorkersRefused`.

In fidius 0.5.10 and earlier, the runtime had one worker per core. One worker is
enough for a plugin that waits on I/O. A plugin that computes between awaits
needs more: its author sets a default, or the host sets the count.

```rust
let host = fidius::PluginHost::builder()
    .search_path("./plugins")
    .async_workers(4)
    .build()?;
```

## Features

| Crate and feature | Gives |
|---|---|
| `fidius` with `host` and `async` | `PluginHandle::call_method_async`, `async_workers`, and the `<method>_async` client forms |
| `fidius` with `async` (plugin crate) | the plugin's tokio runtime, the async entry points, `fidius_set_async_workers` |
| `fidius` with `wasm` | the WASM backend (WASI 0.2) |
| `fidius-host` with `wasi-p3`, or `fidius` with `host` and `wasi-p3` | WASI 0.3 components and their async exports, beside WASI 0.2 |
| `fidius` with `wasi-p3` (guest crate) | `async fn` as a WASI 0.3 async export, and the `fidius::http::p3` client |

The `wasi-p3` feature of the `fidius` facade works on both sides: in a guest
crate it builds async exports; with `host` it also turns on WASI 0.3 in
`fidius-host`. Without it, a WASI 0.3 component fails to load with an error
that names the feature. Wasmtime marks its WASI 0.3 (`p3`) modules
experimental and not semver-stable; fidius keeps every use of them in one
module.

`async` is not part of the interface hash: making a method async does not
change the hash. The async fields are at the end of the descriptor. They
shipped in fidius 0.6.0, a minor release, so `ABI_VERSION` moved from 500 to
600 (FIDIUS-A-0002): a 0.6 host refuses a native plugin built with 0.5.x,
which must be rebuilt.

## The example

`examples/examples/09_async_calls.rs` builds one async plugin twice, as a
native library and as a WASI 0.3 component, and calls each with
`call_method_async` and a time limit. It needs Rust 1.100 or later and the
`wasm32-wasip3` target:

```sh
cargo +1.100.0 run -p fidius-examples --features wasi-p3 --example 09_async_calls
```

```text
native: work(50) gave "native: worked 50 ms"
native: work(10000) stopped by a 100 ms time limit after 101 ms
native: 20 calls of work(200) at once took 207 ms
wasm: work(50) gave "wasm: worked 50 ms"
wasm: work(10000) stopped by a 100 ms time limit after 103 ms
wasm: 20 calls of work(200) at once took 208 ms
```

The host runtime has 2 workers. The 20 calls take about as long as one,
because no call holds a host thread while the plugin waits. Without
`--features wasi-p3`, the example runs the native half only.

## See also

- [Async methods](../../how-to/async-methods/): write `async fn` in a plugin,
  native and WASM.
- [ABI specification](../../reference/abi-specification/): the descriptor
  fields, the entry points, `STATUS_CANCELLED` and the worker-count export.
- [Configured instances](../configured-instances/): config bound once, and
  what a WASM cancel does to it.
- [Capabilities & the WASM Sandbox](../wasm-capabilities/): epoch
  interruption, cancel, and the grants of WASI 0.3 guests.
