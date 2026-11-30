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

//! The vtable code that #[plugin_interface] writes passes clippy in the host
//! crate with no allow of the host's own: the vtable constructor uses field
//! shorthand, and it allows one argument per method. Run with
//! `cargo clippy -p fidius-macro --test clippy_clean_vtable`.
#![deny(clippy::redundant_field_names, clippy::too_many_arguments)]

extern crate fidius_core as fidius;

use fidius_macro::plugin_interface;

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Wide: Send + Sync {
    fn m1(&self, x: u32) -> u32;
    fn m2(&self, x: u32) -> u32;
    fn m3(&self, x: u32) -> u32;
    fn m4(&self, x: u32) -> u32;
    fn m5(&self, x: u32) -> u32;
    fn m6(&self, x: u32) -> u32;
    fn m7(&self, x: u32) -> u32;
    fn m8(&self, x: u32) -> u32;
}

#[test]
fn a_wide_interface_has_a_vtable() {
    let _size = std::mem::size_of::<__fidius_Wide::Wide_VTable>();
    assert_eq!(__fidius_Wide::METHOD_M8, 7);
}
