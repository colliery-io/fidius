// Copyright 2026 Colliery, Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use fidius::{plugin_impl, plugin_interface};
use serde::{Deserialize, Serialize};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
#[trait_meta("kind", "calculator")]
#[trait_meta("stability", "stable")]
pub trait Calculator: Send + Sync {
    #[method_meta("effect", "pure")]
    fn add(&self, input: AddInput) -> AddOutput;

    #[method_meta("effect", "pure")]
    fn add_direct(&self, a: i64, b: i64) -> i64;

    // No metadata on this method — entry should be empty.
    fn version(&self) -> String;

    #[optional(since = 2)]
    #[method_meta("effect", "pure")]
    fn multiply(&self, input: MulInput) -> MulOutput;
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct AddInput {
    pub a: i64,
    pub b: i64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct AddOutput {
    pub result: i64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct MulInput {
    pub a: i64,
    pub b: i64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct MulOutput {
    pub result: i64,
}

pub struct BasicCalculator;

#[plugin_impl(Calculator)]
impl Calculator for BasicCalculator {
    fn add(&self, input: AddInput) -> AddOutput {
        AddOutput {
            result: input.a + input.b,
        }
    }

    fn add_direct(&self, a: i64, b: i64) -> i64 {
        a + b
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn multiply(&self, input: MulInput) -> MulOutput {
        MulOutput {
            result: input.a * input.b,
        }
    }
}

// Second plugin in the same dylib, using the Arena buffer strategy.
// Exercises host-side ArenaPool + retry-on-too-small.
#[plugin_interface(version = 1, buffer = Arena)]
pub trait ArenaEcho: Send + Sync {
    fn echo(&self, input: String) -> String;
}

pub struct ArenaEchoer;

#[plugin_impl(ArenaEcho, buffer = Arena)]
impl ArenaEcho for ArenaEchoer {
    fn echo(&self, input: String) -> String {
        format!("arena-echo: {input}")
    }
}

// Third plugin: exercises `#[wire(raw)]` byte-passthrough mode.
// Mixes a raw method with a normal typed method on the same trait so
// codegen handles the interleave correctly.
#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait BytePipe: Send + Sync {
    /// Raw-wire method: reverses the input bytes. No bincode either side.
    #[wire(raw)]
    fn reverse(&self, data: Vec<u8>) -> Vec<u8>;

    /// Normal typed control-plane method on the same interface.
    fn name(&self) -> String;
}

pub struct ReverseBytes;

#[plugin_impl(BytePipe)]
impl BytePipe for ReverseBytes {
    #[wire(raw)]
    fn reverse(&self, mut data: Vec<u8>) -> Vec<u8> {
        data.reverse();
        data
    }

    fn name(&self) -> String {
        "reverse-bytes".to_string()
    }
}

// Configured cdylib plugin (FIDIUS-A-0006 / CI.2): a `#[plugin_impl(Trait,
// config = C)]` whose `configure` constructor binds config once at construction.
// Unlike `configured_cdylib_e2e.rs` (which links the plugin in-process), this one
// lives in a real dylib so `configured_cdylib_dynamic_e2e.rs` can prove
// `PluginHandle::configure_from_loaded` binds config on a DYNAMICALLY loaded
// cdylib.
#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Greeter: Send + Sync {
    fn greet(&self, name: String) -> String;
}

#[derive(Serialize, Deserialize)]
pub struct GreetConfig {
    pub greeting: String,
}

pub struct ConfiguredGreeter {
    cfg: GreetConfig,
}

#[plugin_impl(Greeter, config = GreetConfig)]
impl Greeter for ConfiguredGreeter {
    fn greet(&self, name: String) -> String {
        // Uses the bound config — the caller never re-passes it.
        format!("{}, {}!", self.cfg.greeting, name)
    }
}

impl ConfiguredGreeter {
    fn configure(cfg: GreetConfig) -> Self {
        assert!(!cfg.greeting.is_empty(), "no greeting");
        Self { cfg }
    }
}

// Fourth interface: server-streaming (FIDIUS-I-0026). Interface-only — there is
// NO `#[plugin_impl]` for it, because native (cdylib) streaming is rejected by
// the macro; this interface is served by a Python plugin (see
// tests/test-plugin-py-ticker). It exists here so the host tests get the
// macro-generated `Ticker_PYTHON_DESCRIPTOR` (whose interface hash includes the
// `!stream` marker) to validate the Python plugin against.
#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Ticker: Send + Sync {
    /// Server-streaming: yield `count` increasing ticks (`0..count`).
    fn tick(&self, count: u32) -> fidius::Stream<u64>;
}

// A cdylib server-streaming impl (FIDIUS-I-0026 CS.1): `#[plugin_impl]` now
// generates the iterator-handle FFI shims (init/next/drop) instead of rejecting
// streaming. Exercised by the cdylib streaming E2E + the perf bench.
pub struct TickerImpl;

#[plugin_impl(Ticker)]
impl Ticker for TickerImpl {
    fn tick(&self, count: u32) -> fidius::Stream<u64> {
        fidius::Stream::from_iter(0..count as u64)
    }
}

fidius::fidius_plugin_registry!();

// Interface with optional methods, for native, Python and WASM plugins
// (FIDIUS-T-0227, FIDIUS-T-0240). The optional methods are not next to each
// other, so a method index is never its capability bit.
// `tests/wasm-fixtures/macro-optional` has the same trait.
#[plugin_interface(version = 2, buffer = PluginAllocated)]
pub trait Speaker: Send + Sync {
    fn say(&self, text: String) -> String;

    /// Method 1, capability bit 0.
    #[optional(since = 2)]
    fn whisper(&self, text: String) -> String;

    fn name(&self) -> String;

    /// Method 3, capability bit 1.
    #[optional(since = 2)]
    fn repeat(&self, text: String, times: u32) -> String;
}

/// Leaves out `whisper`, and has its methods in another order than the trait.
pub struct LoudSpeaker;

#[plugin_impl(Speaker)]
impl Speaker for LoudSpeaker {
    fn repeat(&self, text: String, times: u32) -> String {
        text.repeat(times as usize)
    }

    fn name(&self) -> String {
        "loud-speaker".to_string()
    }

    fn say(&self, text: String) -> String {
        text.to_uppercase()
    }
}
