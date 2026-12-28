---
title: "Optional Methods"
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

This tutorial extends the Calculator plugin from
[Your First Plugin](../your-first-plugin/) with an optional `multiply` method.
You will learn how to evolve an interface without breaking existing plugins, how
the capability bitfield works, and how the host checks whether a loaded plugin
supports an optional method before calling it.

## Prerequisites

- Completed [Your First Plugin](../your-first-plugin/)
- A working `calculator-workspace` with interface, plugin, and host crates

## What you will learn

1. Declare optional methods with `#[optional(since = N)]`
2. Implement them in a plugin
3. Check capabilities from the host before calling
4. Understand what happens when an older plugin lacks the optional method

## Before you start: keep the old plugin

Step 5 loads a plugin from before the change. Copy the library that you built in
[Your First Plugin](../your-first-plugin/) (on Linux the file is
`libcalculator_plugin.so`):

```bash
mkdir old
cp target/debug/libcalculator_plugin.dylib old/
```

## Step 1: Add the optional method to the interface

Open `calculator-interface/src/lib.rs` and add a `multiply` method annotated
with `#[optional(since = 2)]`. Put it at the end of the trait, so that the
plugins that exist still work. Bump the interface `version` to `2` to signal
the addition. Also add the necessary input/output types:

```rust
pub use fidius::{plugin_impl, PluginError};

#[fidius::plugin_interface(version = 2, buffer = PluginAllocated)]
pub trait Calculator: Send + Sync {
    fn add(&self, input: AddInput) -> AddOutput;

    #[optional(since = 2)]
    fn multiply(&self, input: MulInput) -> MulOutput;
}

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct AddInput {
    pub a: i64,
    pub b: i64,
}

#[derive(Serialize, Deserialize)]
pub struct AddOutput {
    pub result: i64,
}

#[derive(Serialize, Deserialize)]
pub struct MulInput {
    pub a: i64,
    pub b: i64,
}

#[derive(Serialize, Deserialize)]
pub struct MulOutput {
    pub result: i64,
}
```

Key points about `#[optional(since = 2)]`:

- The `since` value is informational -- it documents which interface `version`
  (from `#[plugin_interface(version = N, ...)]`) introduced the method. Here
  the interface started at `version = 1` with only `add`; bumping to
  `version = 2` and annotating `multiply` with `since = 2` documents the
  evolution. The `since` value does not change the interface hash (only
  required methods contribute to the hash).
- Optional methods do not break backward compatibility. A plugin compiled
  against the old interface (without `multiply`) will still load and work for
  `add` calls.
- You can have up to 64 optional methods per interface (they are tracked in a
  `u64` capability bitfield).

The macro generates capability-bit constants and wraps optional vtable entries in `Option` -- see the [ABI specification](../../reference/abi-specification/) for details.

## Step 2: Implement the optional method in the plugin

Open `calculator-plugin/src/lib.rs` and add the `multiply` implementation:

```rust
use calculator_interface::{
    plugin_impl, Calculator, __fidius_Calculator,
    AddInput, AddOutput,
    MulInput, MulOutput,
};

pub struct BasicCalculator;

#[plugin_impl(Calculator)]
impl Calculator for BasicCalculator {
    fn add(&self, input: AddInput) -> AddOutput {
        AddOutput {
            result: input.a + input.b,
        }
    }

    fn multiply(&self, input: MulInput) -> MulOutput {
        MulOutput {
            result: input.a * input.b,
        }
    }
}

fidius::fidius_plugin_registry!();
```

When `#[plugin_impl(Calculator)]` sees that the impl block includes `multiply`,
and `multiply` appears in `Calculator_OPTIONAL_METHODS`, it sets the
corresponding capability bit in the plugin descriptor. In this case, capability
bit 0 is set, so the plugin's capabilities field becomes `0x1`.

## Step 3: Call the optional method from the host

Open `calculator-host/src/main.rs`. With the typed `CalculatorClient`, the
host just calls `client.multiply(...)`; the capability check happens inside
the Client and returns `CallError::NotImplemented` if the plugin doesn't
implement it:

```rust
use calculator_interface::{AddInput, CalculatorClient, MulInput};
use fidius_host::{CallError, PluginHandle, PluginHost};

fn main() {
    let plugin_dir = std::env::args()
        .nth(1)
        .expect("usage: calculator-host <plugin-dir>");

    let host = PluginHost::builder()
        .search_path(&plugin_dir)
        .build()
        .expect("failed to build plugin host");

    let loaded = host
        .load("BasicCalculator")
        .expect("failed to load BasicCalculator");

    let handle = PluginHandle::from_loaded(loaded).expect("the plugin needs no config");
    let client = CalculatorClient::from_handle(handle).expect("the plugin has this interface");

    // Required method -- always present.
    let sum = client
        .add(&AddInput { a: 3, b: 7 })
        .expect("add() failed");
    println!("add(3, 7) = {}", sum.result);

    // Optional method -- Client checks the capability bit internally.
    match client.multiply(&MulInput { a: 4, b: 5 }) {
        Ok(product) => println!("multiply(4, 5) = {}", product.result),
        Err(CallError::NotImplemented { .. }) => {
            println!("multiply is not supported by this plugin");
        }
        Err(e) => panic!("multiply failed: {e}"),
    }
}
```

The generated `CalculatorClient::multiply` inspects the plugin's capability
bitfield before dispatching. If the bit isn't set, it short-circuits with
`CallError::NotImplemented { bit: ... }` — no FFI call is made.

If you need lower-level access, `PluginHandle::has_capability(bit)` and
`PluginHandle::call_method(index, ...)` remain available. The capability bit
is a zero-based index among optional methods (so `multiply` is bit 0). The
method index is zero-based across all methods in declaration order
(`add` = 0, `multiply` = 1).

## Step 4: Build and run

```bash
cargo build
cargo run --bin calculator-host -- target/debug/
```

Expected output:

```
add(3, 7) = 10
multiply(4, 5) = 20
```

## Step 5: Load the old plugin

Run the host with the plugin that you kept. It was built from the interface that
had only `add`:

```bash
cargo run --bin calculator-host -- old/
```

```
add(3, 7) = 10
multiply is not supported by this plugin
```

The old plugin loads with no error, because optional methods are not in the
interface hash. Its capability bit 0 is not set, so the client does not call
`multiply` and gives `CallError::NotImplemented`.

## Step 6: Leave the method out of a new plugin

A plugin that you build against the new interface can leave out `multiply` too.
Replace the plugin in `calculator-plugin/src/lib.rs`:

```rust
use calculator_interface::{
    plugin_impl, AddInput, AddOutput, Calculator, __fidius_Calculator,
};

pub struct BasicCalculator;

#[plugin_impl(Calculator)]
impl Calculator for BasicCalculator {
    fn add(&self, input: AddInput) -> AddOutput {
        AddOutput {
            result: input.a + input.b,
        }
    }
}

fidius::fidius_plugin_registry!();
```

Build and run again. The host says that `multiply` is not supported.

`#[plugin_interface]` gives an optional method a default body, so Rust does not
require it. The host never calls that body, also when you write one yourself in
the trait: a plugin either has the method or gives `NotImplemented`. A required
method that is missing is still a build error.

Put no `#[cfg]` on a method of a `#[plugin_impl]` block. Write one block for each
configuration.

## Python and WASM plugins

The host code does not change for a Python or WASM plugin. The host finds the
optional methods of the plugin at load:

- A Python plugin has an optional method when its module has a function with
  that name. `fidius python-stub` marks the optional methods in the stub:
  delete the functions that your plugin does not have. A function that stays
  and raises `NotImplementedError` counts as present.
- A WASM plugin has an optional method when its component exports it.

## You can also inspect capabilities via the CLI

```bash
fidius inspect target/debug/libcalculator_plugin.dylib
```

Output includes a `Capabilities` hex value. For a plugin that implements
`multiply`, you will see `0x0000000000000001` (bit 0 set). For one that does
not, you will see `0x0000000000000000`.

## Interface evolution rules

For the full compatibility matrix (which changes are backward-compatible and which require recompilation), see [Interface Evolution](../../explanation/interface-evolution/).

## Next steps

- [Signing Plugins](../signing-plugins/) -- protect plugin integrity with
  Ed25519 signatures
- [Your First Plugin](../your-first-plugin/) -- review the basics
