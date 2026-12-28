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

//! A plugin that lists its methods in another order than its interface. The
//! Python plugin is `tests/bdd/order-py`.

use fidius::{plugin_impl, plugin_interface};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Order: Send + Sync {
    fn first(&self) -> String;
    fn second(&self) -> String;
    fn third(&self) -> String;
}

pub struct RustOrder;

#[plugin_impl(Order)]
impl Order for RustOrder {
    fn third(&self) -> String {
        "third".to_string()
    }
    fn first(&self) -> String {
        "first".to_string()
    }
    fn second(&self) -> String {
        "second".to_string()
    }
}

// Only in the plugin: a host that uses two interfaces must not get two of them.
#[cfg(not(any(target_family = "wasm", feature = "host")))]
fidius::fidius_plugin_registry!();
