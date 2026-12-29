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

// The interface of the example `11_catalog`. The plugin and the host both
// include this file. In a real project it is a crate that both depend on.

/// Changes a text. The macro also makes `TextFilterClient` for the host.
#[fidius::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius")]
pub trait TextFilter: Send + Sync {
    fn apply(&self, text: String) -> String;
}

/// The config of the plugin `Prefix`.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PrefixConfig {
    pub prefix: String,
}
