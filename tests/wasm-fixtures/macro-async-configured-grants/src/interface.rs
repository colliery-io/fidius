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

// The trait of the `macro-async-configured-grants` fixture (FIDIUS-T-0213). The host
// test `crates/fidius-host/tests/wasm_p3_grants_e2e.rs` includes this file, so
// both sides derive the same interface hash.

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait AsyncConfigured: Send + Sync {
    /// Read a file through a preopen and append the configured suffix; only
    /// the suffix if the file can't be read.
    async fn read_file(&self, path: String) -> String;
    /// `tcp_echo` (as in `macro-async-grants`) for each `addr` in turn.
    async fn tcp_seq(&self, addrs: Vec<String>, payload: Vec<u8>) -> Vec<Vec<u8>>;
}
