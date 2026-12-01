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

//! Fixture for FIDIUS-T-0209: a plugin whose author sets a default worker
//! count of 2 for its async runtime.

use fidius::{plugin_impl, plugin_interface};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
#[allow(async_fn_in_trait)]
pub trait Napper: Send + Sync {
    async fn nap(&self, ms: u64) -> u64;
}

pub struct NapperImpl;

#[plugin_impl(Napper)]
impl Napper for NapperImpl {
    async fn nap(&self, ms: u64) -> u64 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        ms
    }
}

fidius::fidius_plugin_registry!(async_workers = 2);
