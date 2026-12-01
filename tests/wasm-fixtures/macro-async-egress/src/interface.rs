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

// The trait of the `macro-async-egress` fixture (FIDIUS-T-0213). The host test
// `crates/fidius-host/tests/wasm_p3_grants_e2e.rs` includes this file, so both
// sides derive the same interface hash.

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait AsyncEgress: Send + Sync {
    /// GET `url`: `<status> <body>`, or `ERROR: …` (a denied request too).
    async fn fetch(&self, url: String) -> String;
    /// POST `body` to `url`: `<status> <body>`, or `ERROR: …`.
    async fn post(&self, url: String, body: String) -> String;
    /// GET `url` with connect, first-byte and between-bytes timeouts of
    /// `timeout_ms`: `<status> <body>`, or `ERROR: …`.
    async fn fetch_timeout(&self, url: String, timeout_ms: u64) -> String;
}
