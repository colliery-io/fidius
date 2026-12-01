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


// The contract of FIDIUS-A-0012 section 7, as cloacina will use it
// (FIDIUS-T-0215): one trait source for native and WASM. The WASM fixture
// `macro-async-contract` builds this file for `wasm32-wasip3`; the native
// fixture `tests/test-plugin-contract` builds the same file as a cdylib; the
// host test `crates/fidius-host/tests/async_contract_e2e.rs` includes it too.
// Each includer names its fidius crate `fidius_guest` and imports
// `plugin_interface` and `host_interface`.

/// What a provider tells the host.
#[host_interface(version = 1, crate = "fidius_guest")]
pub trait ContractHost: Send + Sync {
    /// `execute(id)` has started its work.
    fn started(&self, id: u64);
    /// `execute(id)` has finished its work: it was not stopped.
    fn finished(&self, id: u64);
}

/// A task constructor's `execute` and a trigger constructor's `poll`.
#[plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait Provider: Send + Sync {
    /// Run task `id`: work for `ms` milliseconds, then give `"done:<id>"`.
    /// With `fail`, give a `PluginError` with code `"TASK"` at once.
    async fn execute(
        &self,
        id: u64,
        ms: u64,
        fail: bool,
    ) -> Result<String, fidius_guest::PluginError>;
    /// Poll a trigger from `cursor`; give the next cursor. The cursor goes in
    /// and out through the call: no state stays in the plugin.
    async fn poll(&self, cursor: u64) -> Result<u64, fidius_guest::PluginError>;
}
