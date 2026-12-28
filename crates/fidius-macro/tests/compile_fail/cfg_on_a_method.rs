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

// With a false condition, the plugin would say that it has the method
// (FIDIUS-T-0240).

#![allow(unexpected_cfgs)]

extern crate fidius_core as fidius;

use fidius_macro::{plugin_impl, plugin_interface};

#[plugin_interface(version = 2, buffer = PluginAllocated)]
pub trait Speaker: Send + Sync {
    fn say(&self) -> String;
    #[optional(since = 2)]
    fn whisper(&self) -> String;
}

pub struct Quiet;

#[plugin_impl(Speaker)]
impl Speaker for Quiet {
    fn say(&self) -> String {
        "say".into()
    }
    #[cfg(any())]
    fn whisper(&self) -> String {
        "whisper".into()
    }
}

fn main() {}
