---
title: "How to: write a host application"
---

<!-- Copyright 2026 Colliery, Inc. Licensed under Apache 2.0 -->

A *host* loads plugins and calls them. This page is the map; each pattern has a
runnable counterpart under [`examples/`](https://github.com/colliery-io/fidius/tree/main/examples)
(`cargo run -p fidius-examples --example <name>`).

Enable the host surface on the `fidius` facade:

```toml
fidius = { version = "0.7", features = ["streaming"] } # implies "host"
```

## Build a host and load a plugin

A native plugin, by the name of its type:

```rust
use fidius::{PluginHandle, PluginHost};
use test_plugin_smoke::CalculatorClient; // the interface crate, feature `host`

let host = PluginHost::builder()
    .search_path(plugins) // the folder of the built libraries
    .build()?;

// The name is the type that has `#[plugin_impl]`, not the crate or the file.
let plugin = host.load("BasicCalculator")?;
let handle = PluginHandle::from_loaded(plugin)?;

let client = CalculatorClient::from_handle(handle)?;
let sum = client.add_direct(&3, &7)?;
```

This is `examples/10_load_a_library`. Without the typed client, call a method by
its index on the handle. The interface crate has a constant for each index. Check
the interface first, as the typed client does. Without the check, a call can run
another method:

```rust
use test_plugin_smoke::__fidius_Calculator::{Calculator_LAYOUT, METHOD_ADD_DIRECT};

handle.check_interface(&Calculator_LAYOUT)?;
let sum: i64 = handle.call_method(METHOD_ADD_DIRECT, &(3i64, 7i64))?;
```

Python and WASM plugins are packages. Load them by the package name, with the
descriptor that the interface crate generates. These calls give the handle at
once, and the typed client works the same:

```rust
// WASM, with the feature `wasm`
let handle = host.load_wasm("my-package", &MyTrait_WASM_DESCRIPTOR)?;
// or Python, with the feature `python` of `fidius-host`
// let handle = host.load_python("my-package", &MyTrait_PYTHON_DESCRIPTOR)?;
let client = MyTraitClient::from_handle(handle)?;
```

To refuse plugins with no trusted signature, add `.require_signature(true)` and
`.trusted_keys(&keys)` to the builder. See
[Signing and Verifying Plugins](../../tutorials/signing-plugins/).

In-process (the plugin is linked into the host binary) uses
`PluginHandle::find_in_process_descriptor(name)` + `from_descriptor` — see
`examples/01_load_and_call`.

## Configure once, call many

Bind config at construction; the config crosses the boundary once and N
differently-configured instances coexist (see [Configured Instances](../../explanation/configured-instances/)):

```rust
let src = host.load_wasm_configured("rest-source", &Source_WASM_DESCRIPTOR, &cfg)?;
// library: PluginHandle::configure_from_loaded(host.load(name)?, &cfg)?
// in-process: PluginHandle::configure_in_process(desc, &cfg)?
// python: host.load_python_configured(name, &desc, &cfg)?
```
`examples/02_configure`.

## Load from an exact path

`load_path` loads one plugin from a path that you give, on any runtime. It does
not use the search paths. Use it when your code already chose and verified the
file.

```rust
use fidius::{LoadOptions, TypedClient};
use my_interface::MyPluginClient;

let handle = host.load_path(
    &path,              // a library file, or the folder of a Python or WASM package
    Some("MyImpl"),     // None: the library must have exactly one plugin
    &MyPluginClient::interface(),
    LoadOptions::new().config(&cfg),
)?;
let plugin = MyPluginClient::from_handle(handle)?;
```

The macro implements `TypedClient` for each generated client. So one generic
function can load a plugin of any interface.

**Verify the file first.** `load_path` does not check a signature, also when the
host has `require_signature(true)`. Use the functions of `fidius::signing`, and
make sure that nobody can change the file between the check and the load. A WASM
package with a precompiled `.cwasm` needs the same trust as a native library: the
`.cwasm` is native code.

| Option | Native | Python | WASM | Effect |
|---|---|---|---|---|
| `config(&cfg)` | yes | yes | yes | Binds the config once |
| `grants([..])` | no | no | yes | Replaces the capabilities of the manifest. An empty list grants nothing |
| `egress(policy)` | no | no | yes | Replaces the egress policy of the host |
| `bind(functions)` | yes | no | yes | Gives [host functions](../../explanation/host-functions/) before the plugin is configured |

An option that the runtime does not support fails the load.

Python keeps one module for each module name in a process. So the load fails
when the entry module would come from a different folder. Other modules are not
checked: two packages that import a module of the same name share it.

## Call a method asynchronously, with a time limit

Enable the `async` feature beside `host` (or `streaming`). Then
`call_method_async` gives a `Send + 'static` future that the host awaits on
its own tokio runtime. Fidius has no timeout. Wrap the future in
`tokio::time::timeout`: when the time is up, the future is dropped, and the
drop cancels the call where the backend can.

```rust
let call = handle.call_method_async::<_, Out>(METHOD_GREET, &(input,));
let out = tokio::time::timeout(Duration::from_secs(5), call).await;
// Err(Elapsed): the time limit stopped the call.
```

A native `async fn` stops at its next await point. A WASM call drops its
store, so a configured WASM instance loses its in-memory state. A sync method
and a Python method run on a blocking thread, with no cancel. To set the worker
count of a native plugin's runtime, call `.async_workers(n)` on the builder.
To load WASI 0.3 components, enable the `wasm` and `wasi-p3` features.
See [Async Calls](../../explanation/async-calls/) and
`examples/09_async_calls`.

## Brokered egress (WASM): HTTP and raw TCP

This section needs the `wasm` feature.

A sandboxed connector gets outbound reach only with the two-key gate — the package
declares the capability (`"http"`, `"tcp"`, or `"udp"`) **and** the host supplies
an `EgressPolicy`:

```rust
let host = PluginHost::builder().egress(my_policy).build()?;   // or .egress_policy(arc)
```

For HTTP the guest calls `fidius_guest::http::get(url)` and the policy's
`authorize` sees every request. For raw TCP (a DB driver over
`std::net::TcpStream`) every connect routes through the policy; override
`authorize_tcp_target` to allow-list **by hostname** — fidius resolves-and-pins
the guest's name lookups, so the policy is handed the name the guest dialed
(`TcpTarget { host, addr }`), which survives managed-database IP rotation. An
`authorize_dns` hook can additionally gate the lookups themselves. See
[Capabilities & the WASM Sandbox](../../explanation/wasm-capabilities/).

To let plugins reach an HTTPS host whose certificate comes from a private CA,
add the CA roots to the host:

```rust
use fidius::TlsRoots;

let roots = TlsRoots::from_pem(std::fs::read("/etc/ssl/private-ca.pem")?)?;
let host = PluginHost::builder().egress(my_policy).tls_roots(roots).build()?;
```

The host trusts the public roots and these roots for each `wasi:http`
request.

## Consume a stream

```rust
use futures::StreamExt;
let mut s = handle.call_streaming::<_, Record>(READ, &(cfg,)).await?;
while let Some(item) = s.next().await {
    let r: Record = fidius::from_value(item?)?;
}
```
`examples/03_streaming` (primitives); `examples/05_record_stream` (rich-typed
records). For a full WASM connector — typed records + maps + time-boxed HTTP — see
[Build a Production Connector](../production-connector/).

## Compose plugins (a pipeline)

The host owns the wiring between plugins — pull from one, feed another:

```rust
let mut stream = reader.call_streaming::<_, u64>(READ, &(n,)).await?;
while let Some(item) = stream.next().await {
    let v = fidius::from_value::<u64>(item?)?;
    let out: String = transformer.call_method(TRANSFORM, &(v,))?;   // plugin B
}
```
`examples/04_pipeline` (and `fidius_test::pump` + a plugin-backed `StreamSink`, in
`crates/fidius-host/tests/multi_plugin_pipeline.rs`).

## See also

- Scaffolding: `fidius init-interface` / `init-plugin` / `init-host` ([CLI](../../reference/cli/)).
- [Your First Plugin](../../tutorials/your-first-plugin/), [Errors](../../reference/errors/).
