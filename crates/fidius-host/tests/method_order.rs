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

//! The order of the methods in an `impl` block does not matter: each method of
//! the interface calls the plugin method with its name (FIDIUS-T-0240).

#![allow(unexpected_cfgs)]

use fidius_host::PluginHandle;

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Steps: Send + Sync {
    fn first(&self) -> String;
    fn second(&self) -> String;
    fn third(&self) -> String;
    /// The macro has a constant for the count of the methods: no clash.
    fn count(&self) -> String;
}

pub struct Shuffled;

#[fidius_macro::plugin_impl(Steps, crate = "fidius_core")]
impl Steps for Shuffled {
    fn third(&self) -> String {
        "third".into()
    }
    fn count(&self) -> String {
        "count".into()
    }
    fn first(&self) -> String {
        "first".into()
    }
    fn second(&self) -> String {
        "second".into()
    }
}

fidius_core::fidius_plugin_registry!();

#[test]
fn each_index_calls_the_method_with_its_name() {
    use __fidius_Steps::{METHOD_COUNT, METHOD_FIRST, METHOD_SECOND, METHOD_THIRD};
    let desc = PluginHandle::find_in_process_descriptor("Shuffled").unwrap();
    let handle = PluginHandle::from_descriptor(desc).unwrap();
    let call = |index| handle.call_method::<_, String>(index, &()).unwrap();
    assert_eq!(
        [METHOD_FIRST, METHOD_SECOND, METHOD_THIRD, METHOD_COUNT].map(call),
        ["first", "second", "third", "count"]
    );
}
