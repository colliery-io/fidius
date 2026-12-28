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

//! The plugin of the stream scenarios. The Python plugin is `tests/bdd/flows-py`.

use fidius::{plugin_impl, plugin_interface, Stream};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Flows: Send + Sync {
    /// 0, 1, 2, ...
    fn count(&self, items: u64) -> Stream<u64>;
    fn sum(&self, input: Stream<u64>) -> u64;
    fn double(&self, input: Stream<u64>) -> Stream<u64>;
    /// Two items, and then a failure.
    fn fail(&self) -> Stream<u64>;
}

pub struct RustFlows;

#[plugin_impl(Flows)]
impl Flows for RustFlows {
    fn count(&self, items: u64) -> Stream<u64> {
        Stream::from_iter(0..items)
    }
    fn sum(&self, mut input: Stream<u64>) -> u64 {
        std::iter::from_fn(|| input.next_item()).sum()
    }
    fn double(&self, mut input: Stream<u64>) -> Stream<u64> {
        Stream::from_iter(std::iter::from_fn(move || {
            input.next_item().map(|item| item * 2)
        }))
    }
    fn fail(&self) -> Stream<u64> {
        Stream::from_iter((0..3).map(|item| {
            assert!(item < 2, "the stream broke");
            item
        }))
    }
}

#[cfg(not(any(target_family = "wasm", feature = "host")))]
fidius::fidius_plugin_registry!();
