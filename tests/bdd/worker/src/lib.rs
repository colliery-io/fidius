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

//! The plugin of the async scenarios, which also calls its host. A Python plugin
//! has no async methods and no host functions.

#![allow(async_fn_in_trait)]

use fidius::{host_interface, plugin_impl, plugin_interface, PluginError};

#[host_interface(version = 1)]
pub trait WorkHost: Send + Sync {
    /// The plugin works. Gives how many times it said so.
    fn tick(&self) -> u64;
    fn answer(&self, question: String) -> String;
}

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Worker: Send + Sync {
    async fn wait(&self, ms: u64) -> u64;
    /// Tick each 10 ms, and never end.
    async fn work(&self) -> u64;
    async fn ask(&self, question: String) -> Result<String, PluginError>;
}

pub struct RustWorker;

#[cfg(not(target_family = "wasm"))]
async fn nap(ms: u64) {
    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
}

#[cfg(target_family = "wasm")]
async fn nap(ms: u64) {
    wasip3::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
}

#[plugin_impl(Worker)]
impl Worker for RustWorker {
    async fn wait(&self, ms: u64) -> u64 {
        nap(ms).await;
        ms
    }
    async fn work(&self) -> u64 {
        loop {
            if let Ok(host) = WorkHostClient::bound() {
                let _ = host.tick();
            }
            nap(10).await;
        }
    }
    async fn ask(&self, question: String) -> Result<String, PluginError> {
        let no_host = |error: String| PluginError::new("NO_HOST", error);
        let host = WorkHostClient::bound().map_err(|e| no_host(e.to_string()))?;
        host.answer(&question).map_err(|e| no_host(e.to_string()))
    }
}

#[cfg(not(any(target_family = "wasm", feature = "host")))]
fidius::fidius_plugin_registry!();
