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

//! The interface of the calling feature, and its native and WASM plugin. The
//! Python plugin is `tests/bdd/speaker-py`.

use std::collections::HashMap;

use fidius::{plugin_impl, plugin_interface, PluginError};
use fidius_macro::WitType;
use serde::{Deserialize, Serialize};

#[derive(WitType, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// A record inside a record.
#[derive(WitType, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Line {
    pub name: String,
    pub start: Point,
    pub end: Point,
}

#[derive(WitType, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Shape {
    Dot,
    Circle(u32),
    Square(Point),
    Rect { width: u32, height: u32 },
}

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Speaker: Send + Sync {
    fn name(&self) -> String;
    fn join(&self, a: String, b: u32, c: bool, d: String) -> String;

    fn echo_text(&self, value: String) -> String;
    fn echo_signed(&self, value: i64) -> i64;
    fn echo_unsigned(&self, value: u64) -> u64;
    fn echo_fraction(&self, value: f64) -> f64;
    fn echo_option(&self, value: Option<String>) -> Option<String>;
    fn echo_list(&self, value: Vec<Vec<u32>>) -> Vec<Vec<u32>>;
    fn echo_map(&self, value: HashMap<String, u32>) -> HashMap<String, u32>;
    fn echo_line(&self, value: Line) -> Line;
    fn echo_shape(&self, value: Shape) -> Shape;

    #[wire(raw)]
    fn reverse(&self, data: Vec<u8>) -> Vec<u8>;

    fn refuse(&self) -> Result<String, PluginError>;
    fn crash(&self) -> String;
}

pub struct RustSpeaker;

#[plugin_impl(Speaker)]
impl Speaker for RustSpeaker {
    fn name(&self) -> String {
        "speaker".to_string()
    }
    fn join(&self, a: String, b: u32, c: bool, d: String) -> String {
        format!("{a}|{b}|{c}|{d}")
    }

    fn echo_text(&self, value: String) -> String {
        value
    }
    fn echo_signed(&self, value: i64) -> i64 {
        value
    }
    fn echo_unsigned(&self, value: u64) -> u64 {
        value
    }
    fn echo_fraction(&self, value: f64) -> f64 {
        value
    }
    fn echo_option(&self, value: Option<String>) -> Option<String> {
        value
    }
    fn echo_list(&self, value: Vec<Vec<u32>>) -> Vec<Vec<u32>> {
        value
    }
    fn echo_map(&self, value: HashMap<String, u32>) -> HashMap<String, u32> {
        value
    }
    fn echo_line(&self, value: Line) -> Line {
        value
    }
    fn echo_shape(&self, value: Shape) -> Shape {
        value
    }

    #[wire(raw)]
    fn reverse(&self, data: Vec<u8>) -> Vec<u8> {
        data.into_iter().rev().collect()
    }

    fn refuse(&self) -> Result<String, PluginError> {
        Err(PluginError::with_details(
            "NOT_ALLOWED",
            "the speaker is asleep",
            serde_json::json!({ "until": "morning" }),
        ))
    }
    fn crash(&self) -> String {
        panic!("the speaker broke")
    }
}

// Only in the plugin: a host that uses two interfaces must not get two of them.
#[cfg(not(any(target_family = "wasm", feature = "host")))]
fidius::fidius_plugin_registry!();
