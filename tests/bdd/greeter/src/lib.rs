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

//! The plugin of the configuration scenarios. The Python plugin is
//! `tests/bdd/greeter-py`.

use fidius::{plugin_impl, plugin_interface};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Config {
    pub greeting: String,
}

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Greeter: Send + Sync {
    fn greet(&self, name: String) -> String;
}

pub struct RustGreeter {
    config: Config,
}

#[plugin_impl(Greeter, config = Config)]
impl Greeter for RustGreeter {
    fn greet(&self, name: String) -> String {
        format!("{}, {name}", self.config.greeting)
    }
}

impl RustGreeter {
    fn configure(config: Config) -> Self {
        Self { config }
    }
}

#[cfg(not(any(target_family = "wasm", feature = "host")))]
fidius::fidius_plugin_registry!();
