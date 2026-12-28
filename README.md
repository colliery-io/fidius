<!-- Copyright 2026 Colliery, Inc. Licensed under Apache 2.0 -->

<p align="center">
  <img src="docs/public/assets/logo.png" alt="fidius" width="220" />
</p>

# fidius

**A Rust plugin framework for trait-to-dylib plugin systems**

fidius lets you define a Rust trait, annotate it with a macro, and get a compiled dynamic library with a stable C ABI. Host applications load, validate, and call plugins through a type-safe proxy — no handwritten FFI.

## Features

- **Trait-driven** — define a plugin interface as a Rust trait; the macro generates the ABI shim.
- **Stable C ABI** — plugins compile to `.dylib`/`.so`/`.dll` with versioned, hash-checked entry points.
- **Type-safe host loading** — `fidius-host` loads plugins behind a typed proxy that mirrors your trait.
- **Optional methods & interface evolution** — add methods without breaking existing plugins.
- **Signing & verification** — Ed25519 signatures over plugin artifacts.
- **Python plugins** — write plugins in Python that satisfy a Rust trait via `fidius-python`.
- **Sandboxed WASM plugins** — compile a plugin to a WebAssembly component that runs in a deny-all wasmtime sandbox with a capability allow-list; polyglot (Rust *and* other languages implement the same interface). Outbound HTTP is host-brokered and policy-gated (`wasi:http` + a required egress hook).
- **Streaming, all three directions** — `fidius::Stream<T>` works in return position (**server-streaming** — the plugin produces), argument position (**client-streaming** — the host produces), or both (**bidirectional** — a plugin-owned transform). Pull-based, backpressured, drop-to-cancel, with bounded memory for unbounded inputs — on all three backends (Rust/Python/WASM), and server-streaming proven across Rust, JS, Python, and C guests.
- **Configured instances** — bind config once and call many (`#[plugin_impl(Trait, config = C)]` + `configure`): config crosses the boundary once, config-bound setup runs once, and N differently-configured instances coexist — on all three backends (cdylib/WASM/Python).
- **Host functions (plugin → host callbacks)** — declare a `#[host_interface(version = N)]` trait the host implements and plugins call **mid-execution** (e.g. release/reclaim a concurrency slot around a wait). Same bincode wire, its own version + signature-hash gate (bind-time for dylibs, per-call for WASM's `fidius:host-call` import), panic-safe in both directions, typed errors. Works for dylib and sandboxed WASM plugins; see [Host Functions](https://colliery-io.github.io/fidius/explanation/host-functions/).
- **CLI tooling** — scaffold interfaces and plugins, sign, inspect, and package.

## Workspace Layout

| Crate | Purpose |
|---|---|
| `fidius` | Top-level facade re-exporting the public API |
| `fidius-core` | Descriptors, wire format, hashing, registry, metadata |
| `fidius-macro` | Proc macros (`#[fidius::interface]`, `#[fidius::plugin]`) and IR |
| `fidius-host` | Loading, calling, signing, arch detection, arena pool |
| `fidius-catalog` | Plugin catalog: publish, store, verify and load plugins from authors |
| `fidius-cli` | `fidius` command-line tool |
| `fidius-test` | Test helpers (dylib fixtures, signing fixtures) |
| `fidius-python` | Python plugin support |
| `fidius-guest` | wasm-buildable guest types for plugins compiled to WASM components |

## Installation

```bash
cargo install fidius-cli
```

## Quick Example

A fidius plugin system is three crates: an **interface** (the trait), a **plugin** (a cdylib that implements it), and a **host** (loads and calls it). The CLI scaffolds the first two:

```bash
fidius init-interface my-api    --trait ImageFilter
fidius init-plugin    my-plugin --interface my-api --trait ImageFilter
```

You then fill in two small pieces of code. **In the interface crate**, annotate the trait — the macro generates the vtable, ABI hash, and the host-side typed proxy:

```rust
pub use fidius::plugin_impl;
use serde::{Deserialize, Serialize};

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait ImageFilter: Send + Sync {
    fn apply(&self, input: ApplyInput) -> ApplyOutput;
}

#[derive(Serialize, Deserialize)]
pub struct ApplyInput  { pub pixels: Vec<u8> }
#[derive(Serialize, Deserialize)]
pub struct ApplyOutput { pub pixels: Vec<u8> }
```

**In the plugin crate**, annotate your `impl` and emit the registry — that's all the FFI you write:

```rust
use my_api::{plugin_impl, ApplyInput, ApplyOutput, ImageFilter, __fidius_ImageFilter};

pub struct Invert;

#[plugin_impl(ImageFilter)]
impl ImageFilter for Invert {
    fn apply(&self, input: ApplyInput) -> ApplyOutput {
        ApplyOutput { pixels: input.pixels.into_iter().map(|p| 255 - p).collect() }
    }
}

fidius::fidius_plugin_registry!();
```

Then build, optionally sign, and inspect:

```bash
cd my-plugin && cargo build

fidius keygen --out mykey
fidius sign --key mykey.secret target/debug/libmy_plugin.dylib
fidius inspect target/debug/libmy_plugin.dylib
```

The host loads the resulting dylib through `fidius-host` and calls `apply()` through a generated `ImageFilterClient` proxy. See [Your First Plugin](https://colliery-io.github.io/fidius/tutorials/your-first-plugin/) for the full walkthrough including the host crate.

## Development

This project uses [angreal](https://github.com/angreal/angreal) as its task runner. Common tasks:

```bash
angreal tree            # list all tasks
angreal build           # build the workspace
angreal test            # run the test suite
angreal python-test     # run the Python SDK tests
angreal check           # cargo check + clippy
angreal lint            # formatting and lint checks
angreal license-header  # add/check license headers
```

## Documentation

Full documentation is at [colliery-io.github.io/fidius](https://colliery-io.github.io/fidius/) and covers tutorials, how-to guides, reference, and architecture explanation. The source is in `docs/`; build it locally with `angreal docs serve`.

- [Your First Plugin](https://colliery-io.github.io/fidius/tutorials/your-first-plugin/)
- [Your First Python Plugin](https://colliery-io.github.io/fidius/tutorials/python-plugin/)
- [Your First WASM Plugin](https://colliery-io.github.io/fidius/tutorials/your-first-wasm-plugin/)
- [Capabilities & the WASM Sandbox](https://colliery-io.github.io/fidius/explanation/wasm-capabilities/)
- [Architecture Overview](https://colliery-io.github.io/fidius/explanation/architecture/)
- [ABI Specification](https://colliery-io.github.io/fidius/reference/abi-specification/)
- [CLI Reference](https://colliery-io.github.io/fidius/reference/cli/)

## License

Apache-2.0. See [LICENSE](LICENSE).
