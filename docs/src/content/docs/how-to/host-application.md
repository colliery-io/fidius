---
title: "How to: write a host application"
---

<!-- Copyright 2026 Colliery, Inc. Licensed under Apache 2.0 -->

A *host* loads plugins and calls them. This page is the map; each pattern has a
runnable counterpart under [`examples/`](https://github.com/colliery-io/fidius/tree/main/examples)
(`cargo run -p fidius-examples --example <name>`).

Enable the host surface on the `fidius` facade:

```toml
fidius = { version = "0.5", features = ["streaming"] } # implies "host"
```

## Build a host and load a plugin

```rust
use fidius::PluginHost;

let host = PluginHost::builder()
    .search_path("./plugins")        // where packages live
    .require_signature(true)         // optional: enforce Ed25519 signatures
    .trusted_keys(&keys)
    .build()?;

let handle = host.load("my-plugin", &MyTrait_DESCRIPTOR)?;        // cdylib
// host.load_wasm("…", &MyTrait_WASM_DESCRIPTOR)?                  // WASM package
// host.load_python("…", &MyTrait_PYTHON_DESCRIPTOR)?             // Python package
let out: Out = handle.call_method(METHOD_GREET, &(input,))?;
```

In-process (the plugin is linked into the host binary) uses
`PluginHandle::find_in_process_descriptor(name)` + `from_descriptor` — see
`examples/01_load_and_call`.

## Configure once, call many

Bind config at construction; the config crosses the boundary once and N
differently-configured instances coexist (see [Configured Instances](../../explanation/configured-instances/)):

```rust
let src = host.load_wasm_configured("rest-source", &Source_WASM_DESCRIPTOR, &cfg)?;
// cdylib: PluginHandle::configure_in_process(desc, &cfg)?
// python: host.load_python_configured(name, &desc, &cfg)?
```
`examples/02_configure`.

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
To load WASI 0.3 components, add `fidius-host` with its `wasi-p3` feature.
See [Async Calls](../../explanation/async-calls/) and
`examples/09_async_calls`.

## Brokered egress (WASM): HTTP and raw TCP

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
