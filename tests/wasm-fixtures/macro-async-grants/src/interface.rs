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

// The trait of the `macro-async-grants` fixture (FIDIUS-T-0213). The host test
// `crates/fidius-host/tests/wasm_p3_grants_e2e.rs` includes this file, so both
// sides derive the same interface hash.

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait AsyncGrants: Send + Sync {
    /// Reach every linked WASI 0.3 interface but wasi:http and report what
    /// each gave, as `key=value` lines. `port` is a loopback TCP and UDP port
    /// the probe tries to reach.
    async fn probe(&self, port: u16) -> String;
    /// Call `wasi:cli/exit` (ends the guest).
    async fn exit_now(&self) -> String;
    /// The value of `name` in `wasi:cli/environment`, or `UNSET`.
    async fn env_var(&self, name: String) -> String;
    /// Read a file through a preopen; empty if it can't be read.
    async fn read_file(&self, path: String) -> String;
    /// Write a file through a preopen; `false` if denied.
    async fn write_file(&self, path: String, contents: String) -> bool;
    /// Connect to `addr` (`host:port`; a name is looked up first), write
    /// `payload`, read it back. Empty on any failure.
    async fn tcp_echo(&self, addr: String, payload: Vec<u8>) -> Vec<u8>;
    /// `tcp_echo` for each `addr` in turn, in one instance.
    async fn tcp_seq(&self, addrs: Vec<String>, payload: Vec<u8>) -> Vec<Vec<u8>>;
    /// Look `name` up: the addresses, or `ERROR: <code>`.
    async fn lookup(&self, name: String) -> String;
}
