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

// The interfaces of the `macro-async-configured` fixture (FIDIUS-T-0214). The
// fixture builds this file for `wasm32-wasip3`; the host tests include it
// unchanged, so both sides have the same hashes.

/// What the guest asks of the host.
#[fidius_macro::host_interface(version = 1, crate = "fidius_guest")]
pub trait ProbeHost: Send + Sync {
    /// Asked by `configure` when the config has `gated`: whether this build
    /// may finish. `false` makes the build fail.
    fn may_build(&self, label: String) -> bool;
    /// Told by `wait` once the guest call has started.
    fn started(&self, id: u64);
}

/// The configured plugin.
#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait Counter: Send + Sync {
    /// Count the call, tell the host it started, wait `ms` milliseconds on
    /// the WASI 0.3 clock, and return the count.
    async fn wait(&self, id: u64, ms: u64) -> u64;
    /// GET `url` (wasi:http 0.3); the body, or `"ERROR: …"`.
    async fn fetch(&self, url: String) -> String;
    /// The label of the config.
    fn label(&self) -> String;
    /// Count the call and return the count (in-memory state).
    fn bump(&self) -> u64;
}
