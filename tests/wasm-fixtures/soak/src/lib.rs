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

//! WASM fixture for the soak harness (`crates/fidius-soak`, FIDIUS-T-0218).
//! The same `Soak` methods as the native fixture `tests/test-plugin-soak`.

use fidius_guest::PluginError;
use fidius_macro::{plugin_impl, plugin_interface};

#[plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait Soak: Send + Sync {
    /// Gives back its input.
    fn echo(&self, input: String) -> String;
    /// Always fails with the code `SOAK_FAIL`.
    fn fail(&self, input: String) -> Result<String, PluginError>;
    /// Always panics (a trap in the guest).
    fn boom(&self, input: String) -> String;
    /// Streams `0..count`.
    fn tick(&self, count: u32) -> fidius_guest::Stream<u64>;
}

pub struct SoakImpl;

#[plugin_impl(Soak, crate = "fidius_guest")]
impl Soak for SoakImpl {
    fn echo(&self, input: String) -> String {
        input
    }

    fn fail(&self, input: String) -> Result<String, PluginError> {
        Err(PluginError::new("SOAK_FAIL", input))
    }

    fn boom(&self, input: String) -> String {
        // `resume_unwind` skips the panic hook, so a long soak run does not
        // print one message per panic.
        std::panic::resume_unwind(Box::new(format!("soak boom: {input}")));
    }

    fn tick(&self, count: u32) -> fidius_guest::Stream<u64> {
        fidius_guest::Stream::from_iter(0..count as u64)
    }
}
