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

// The interface of the example `09_async_calls`. The plugin crate includes
// this file for both of its builds (native and WASM); the host example
// includes it too. Each includer names the facade `fidius`.

/// A worker that waits, then reports.
#[fidius::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius")]
pub trait Worker: Send + Sync {
    /// Wait `ms` milliseconds, then give `"<backend>: worked <ms> ms"`.
    async fn work(&self, ms: u64) -> String;
}
