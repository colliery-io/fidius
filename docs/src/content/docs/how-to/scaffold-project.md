---
title: "How to scaffold a new plugin project with the CLI"
---

<!-- Copyright 2026 Colliery, Inc. Licensed under Apache-2.0. -->

This guide shows how to use `fidius init-interface` and `fidius init-plugin` to
generate the boilerplate for a new plugin project.

## Prerequisites

- The `fidius` CLI installed

## 1. Scaffold an interface crate

```
$ fidius init-interface my-api --trait MyTrait
Created interface crate: ./my-api
```

This creates:

```
my-api/
  Cargo.toml
  src/
    lib.rs
```

### Generated `Cargo.toml`

```toml
[package]
name = "my-api"
version = "0.1.0"
edition = "2021"

[features]
# Enable host-side typed Client generation (MyTraitClient).
# Plugin cdylibs (consumers of this crate via `my-api`
# default features) do NOT enable this. Host applications depend on this
# crate with `features = ["host"]` to receive the Client type.
host = ["fidius/host"]

[dependencies]
fidius = "0.6"
```

The `fidius` dependency version is resolved automatically (see
[Dependency resolution](#3-dependency-resolution) below).

### Generated `src/lib.rs`

```rust
pub use fidius::{plugin_impl, PluginError};

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait MyTrait: Send + Sync {
    fn process(&self, input: String) -> String;
}
```

The generated trait gives you a working starting point. Edit the methods to
match your actual interface.

## 2. Scaffold a plugin crate

```
$ fidius init-plugin my-plugin --interface my-api --trait MyTrait
Created plugin crate: ./my-plugin
```

This creates:

```
my-plugin/
  Cargo.toml
  package.toml
  src/
    lib.rs
```

### Generated `Cargo.toml`

```toml
[package]
name = "my-plugin"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
my-api = { path = "/path/to/my-api" }
fidius = "0.6"

[dev-dependencies]
# Re-declare the interface with the `host` feature enabled so the generated
# MyTraitClient is available in #[cfg(test)] code. The cdylib build
# uses the non-dev dep above, so libloading stays out of the plugin.
my-api = { path = "/path/to/my-api", features = ["host"] }
# Fidius testing helpers (dylib_fixture, signing fixtures).
fidius-test = "0.6"
```

The path of the interface crate is absolute. A version from crates.io is written
in full, for example `0.6.1`.

The `cdylib` crate type gives the library that a host loads. The `rlib` crate type
lets the tests link the plugin.

### Generated `src/lib.rs`

```rust
use my_api::{plugin_impl, MyTrait, PluginError, __fidius_MyTrait};

pub struct MyMyTrait;

#[plugin_impl(MyTrait)]
impl MyTrait for MyMyTrait {
    fn process(&self, input: String) -> String {
        format!("processed: {}", input)
    }
}

fidius::fidius_plugin_registry!();
```

The file also has a test that calls the plugin in process, through
`MyTraitClient`.

The struct name is derived as `My{TraitName}`. The `fidius_plugin_registry!()`
call at the bottom emits the `fidius_get_registry` export that the host uses to
discover the plugin.

## 3. Dependency resolution

Both commands automatically resolve the `fidius` dependency by checking local paths first, then crates.io -- see the [CLI reference](../../reference/cli/) for the full resolution strategy and the `--version` flag.

## 4. Control the output directory with `--path`

By default both commands create the crate directory inside the current working
directory. Use `--path` to place it elsewhere:

```
$ fidius init-interface my-api --trait MyTrait --path /tmp/workspace
Created interface crate: /tmp/workspace/my-api
```

## 5. Error handling

Both commands refuse to overwrite an existing directory:

```
$ fidius init-interface my-api --trait MyTrait
Created interface crate: ./my-api

$ fidius init-interface my-api --trait MyTrait
error: directory './my-api' already exists
```

## 6. Typical workflow

```bash
# 1. Create the interface
fidius init-interface image-filter --trait ImageFilter

# 2. Edit the trait to define your actual methods
$EDITOR image-filter/src/lib.rs

# 3. Create the plugin, pointing at the local interface crate
fidius init-plugin blur-filter --interface ./image-filter --trait ImageFilter

# 4. Implement the trait
$EDITOR blur-filter/src/lib.rs

# 5. Build
cd blur-filter && cargo build --release

# 6. Inspect the result
fidius inspect target/release/libblur_filter.dylib
```

For the full CLI argument reference, see [CLI reference](../../reference/cli/).

## See also

- [How to add async methods](../async-methods/) -- add `async fn` to the
  generated trait
- [How to ship multiple plugins per dylib](../multiple-plugins-per-dylib/) --
  add more `#[plugin_impl]` blocks to the generated plugin
- [How to inspect a plugin](../inspect-plugin/) -- verify the built dylib
