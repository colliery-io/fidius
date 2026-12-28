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

//! WASM fixture (FIDIUS-T-0251): each kind of method panics with a message. The
//! config is the text to panic with in `configure`; empty, it does not panic.

use fidius_macro::{plugin_impl, plugin_interface};

#[plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait Panics: Send + Sync {
    fn call(&self, message: String) -> String;
    #[wire(raw)]
    fn raw(&self, message: Vec<u8>) -> Vec<u8>;
    /// One item, and then a panic.
    fn stream(&self, message: String) -> fidius_guest::Stream<u64>;
    /// Write a text to stderr, and give a result.
    fn write(&self, text: String) -> String;
}

pub struct Panicker;

#[plugin_impl(Panics, crate = "fidius_guest", config = String)]
impl Panics for Panicker {
    fn call(&self, message: String) -> String {
        panic!("{message}")
    }
    #[wire(raw)]
    fn raw(&self, message: Vec<u8>) -> Vec<u8> {
        panic!("{}", String::from_utf8_lossy(&message))
    }
    fn stream(&self, message: String) -> fidius_guest::Stream<u64> {
        fidius_guest::Stream::from_iter((0..2).map(move |i| {
            assert!(i == 0, "{message}");
            i
        }))
    }
    fn write(&self, text: String) -> String {
        eprintln!("{text}");
        "written".to_string()
    }
}

impl Panicker {
    fn configure(message: String) -> Self {
        assert!(message.is_empty(), "{message}");
        Self
    }
}
