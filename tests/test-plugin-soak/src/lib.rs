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

//! Native fixture for the soak harness (`crates/fidius-soak`, FIDIUS-T-0218).
//! `Soak` has the same methods as the WASM fixture `tests/wasm-fixtures/soak`.

use fidius::{plugin_impl, plugin_interface, PluginError};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Soak: Send + Sync {
    /// Gives back its input.
    fn echo(&self, input: String) -> String;
    /// Always fails with the code `SOAK_FAIL`.
    fn fail(&self, input: String) -> Result<String, PluginError>;
    /// Always panics.
    fn boom(&self, input: String) -> String;
    /// Streams `0..count`.
    fn tick(&self, count: u32) -> fidius::Stream<u64>;
}

pub struct SoakImpl;

#[plugin_impl(Soak)]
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

    fn tick(&self, count: u32) -> fidius::Stream<u64> {
        fidius::Stream::from_iter(0..count as u64)
    }
}

#[plugin_interface(version = 1, buffer = PluginAllocated)]
#[allow(async_fn_in_trait)]
pub trait SoakSlow: Send + Sync {
    /// Blocks the calling thread for `ms` milliseconds.
    fn sleep(&self, ms: u64) -> u64;
    /// Awaits a timer for `ms` milliseconds, through today's `block_on` shim.
    async fn nap(&self, ms: u64) -> u64;
}

pub struct SoakSlowImpl;

#[plugin_impl(SoakSlow)]
impl SoakSlow for SoakSlowImpl {
    fn sleep(&self, ms: u64) -> u64 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        ms
    }

    async fn nap(&self, ms: u64) -> u64 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        ms
    }
}

fidius::fidius_plugin_registry!();
