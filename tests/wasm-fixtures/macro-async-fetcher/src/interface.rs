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

// The trait of the `macro-async-fetcher` fixture (FIDIUS-T-0211). One source for
// both targets: the fixture builds it for `wasm32-wasip3`, and
// `crates/fidius-macro/tests/async_trait_native.rs` includes this file unchanged
// and builds it natively. It mixes async and sync methods.

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait AsyncFetcher: Send + Sync {
    /// GET `url` and return the body, or `"ERROR: …"` (a denied egress too).
    async fn fetch(&self, url: String) -> String;
    /// GET `url` and return the status code.
    async fn status(&self, url: String) -> Result<u16, fidius_guest::PluginError>;
    /// A sync method beside the async ones.
    fn name(&self) -> String;
}
