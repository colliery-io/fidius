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

//! The plugin of the feature about limits. It tries to reach out of the sandbox,
//! and says what happened. It has no Python plugin and no native use.

use fidius::plugin_interface;

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Explorer: Send + Sync {
    /// The text of the file, or `denied: ...`.
    fn read(&self, path: String) -> String;
    /// `written`, or `denied: ...`.
    fn write(&self, path: String) -> String;
    /// Each environment variable that the plugin sees.
    fn environment(&self) -> Vec<String>;
    /// `connected`, or `denied: ...`.
    fn connect(&self, address: String) -> String;
    /// `resolved`, or `denied: ...`.
    fn resolve(&self, name: String) -> String;
    /// The body of the answer, or `denied: ...`.
    fn fetch(&self, url: String) -> String;
    /// Never ends.
    fn spin(&self) -> u64;
    fn name(&self) -> String;
}

#[cfg(target_family = "wasm")]
mod plugin {
    use super::*;
    use fidius::plugin_impl;

    fn say<T: Into<String>, E: std::fmt::Display>(result: Result<T, E>) -> String {
        match result {
            Ok(value) => value.into(),
            Err(error) => format!("denied: {error}"),
        }
    }

    pub struct WasmExplorer;

    #[plugin_impl(Explorer)]
    impl Explorer for WasmExplorer {
        fn read(&self, path: String) -> String {
            say(std::fs::read_to_string(path))
        }
        fn write(&self, path: String) -> String {
            say(std::fs::write(path, "x").map(|_| "written"))
        }
        fn environment(&self) -> Vec<String> {
            std::env::vars()
                .map(|(name, value)| format!("{name}={value}"))
                .collect()
        }
        fn connect(&self, address: String) -> String {
            say(std::net::TcpStream::connect(address).map(|_| "connected"))
        }
        fn resolve(&self, name: String) -> String {
            use std::net::ToSocketAddrs;
            say((name, 80).to_socket_addrs().map(|_| "resolved"))
        }
        fn fetch(&self, url: String) -> String {
            #[cfg(feature = "http")]
            return say(fidius::http::get(&url).map(|answer| answer.text()));
            #[cfg(not(feature = "http"))]
            return format!("denied: no HTTP in this plugin for {url}");
        }
        fn spin(&self) -> u64 {
            let mut turns = 0u64;
            loop {
                turns = std::hint::black_box(turns.wrapping_add(1));
            }
        }
        fn name(&self) -> String {
            "explorer".to_string()
        }
    }
}
