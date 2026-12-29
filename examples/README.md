<!-- Copyright 2026 Colliery, Inc. Licensed under Apache 2.0 -->

# fidius examples

Runnable host programs. Each defines an interface and a plugin, and drives it
through the `PluginHost`/`PluginHandle` API:
`cargo run -p fidius-examples --example <name>`. Examples 01 to 08 have the
plugin in the same program, so they build no other artifact. 09 to 11 build a
plugin library first.

| Example | Pattern (host-side composition) |
| --- | --- |
| `01_load_and_call` | Load a plugin and call a method through the unified handle. |
| `02_configure` | Bind config once; N differently-configured instances of one plugin coexist. |
| `03_streaming` | Consume a server-streaming plugin via `call_streaming` (lazy, backpressured). |
| `04_pipeline` | **Multi-plugin pipeline** — the host wires plugin A's stream into plugin B. |
| `05_record_stream` | Stream **rich-typed records** (a record with a `HashMap` field) item-by-item. |
| `06_bidi_transform` | **Bidirectional** streaming — the host produces an input stream, the plugin consumes it and produces a transformed output stream, pulled lazily (ADR-0010). |
| `07_client_streaming` | **Client-streaming** — the host produces a stream the plugin pulls and reduces (lazy producer; unbounded input, bounded memory). |
| `08_host_functions` | **Host functions** — the plugin calls back into the host mid-execution (`#[host_interface]`): release/reclaim a host-owned slot, the reentrant host → plugin → host path. |
| `09_async_calls` | **Async calls** — one async plugin built as a native library and as a WASI 0.3 component; `call_method_async` with a time limit, cancel on drop, many calls in flight. Builds `async-plugin/`. Both halves: `cargo +1.100.0 run -p fidius-examples --features wasi-p3 --example 09_async_calls` (Rust 1.100+, target `wasm32-wasip3`); without the feature, the native half only. |
| `10_load_a_library` | Load a plugin from a **built library** and call it through the typed client. The code of the host how-to page. Builds `tests/test-plugin-smoke`. |
| `11_catalog` | **The plugin catalog** from end to end: an author publishes source, a builder compiles it, an operator activates a version, and a host loads it by name. Also a rollback, the latest version, and the plugin manager. Compiles `catalog-plugin/`. Needs `--features catalog`. |

Examples 01 to 08 use the **in-process** cdylib path (the plugin is linked into the example
binary) so they're self-contained; 09, 10 and 11 build their plugin with cargo. The same host API loads dylib / WASM / Python
packages — see `PluginHost::load`, `load_wasm`, `load_python` (and their
`*_configured` / `*_with_egress` variants), exercised end-to-end in
`crates/fidius-host/tests/` and walked through in `docs/`.
