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

//! A package with two plugins, for the example `11_catalog`.

include!("interface.rs");

/// Upper case, with the version that runs.
pub struct Shout;

#[fidius::plugin_impl(TextFilter, crate = "fidius")]
impl TextFilter for Shout {
    fn apply(&self, text: String) -> String {
        let version = env!("CARGO_PKG_VERSION");
        format!("{} (version {version})", text.to_uppercase())
    }
}

/// Puts the prefix of its config before the text.
pub struct Prefix(PrefixConfig);

impl Prefix {
    fn configure(config: PrefixConfig) -> Self {
        Self(config)
    }
}

#[fidius::plugin_impl(TextFilter, config = PrefixConfig, crate = "fidius")]
impl TextFilter for Prefix {
    fn apply(&self, text: String) -> String {
        format!("{}{text}", self.0.prefix)
    }
}

fidius::fidius_plugin_registry!();
