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

// `tests/stub_hash.rs` reads this file two times: as code, with the interface
// macro, and with `fidius python-stub`. Each trait has one shape of type.

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Mine {
    pub x: u8,
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T0: Send + Sync {
    fn give(&self) -> Result<Vec<u8>, PluginError>;
    fn take(&self, value: Result<Vec<u8>, PluginError>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T1: Send + Sync {
    fn give(&self) -> Result<Option<String>, PluginError>;
    fn take(&self, value: Result<Option<String>, PluginError>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T2: Send + Sync {
    fn give(&self) -> Result<String, PluginError>;
    fn take(&self, value: Result<String, PluginError>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T3: Send + Sync {
    fn give(&self) -> Result<(), PluginError>;
    fn take(&self, value: Result<(), PluginError>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T4: Send + Sync {
    fn give(&self) -> (Vec<u8>, u32);
    fn take(&self, value: (Vec<u8>, u32), more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T5: Send + Sync {
    fn give(&self) -> (u32, Vec<u8>);
    fn take(&self, value: (u32, Vec<u8>), more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T6: Send + Sync {
    fn give(&self) -> (u32,);
    fn take(&self, value: (u32,), more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T7: Send + Sync {
    fn give(&self) -> (Vec<u8>,);
    fn take(&self, value: (Vec<u8>,), more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T8: Send + Sync {
    fn give(&self) -> [Vec<u8>; 4];
    fn take(&self, value: [Vec<u8>; 4], more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T9: Send + Sync {
    fn give(&self) -> [u8; 4];
    fn take(&self, value: [u8; 4], more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T10: Send + Sync {
    fn give(&self) -> Vec<[[u16; 2]; 3]>;
    fn take(&self, value: Vec<[[u16; 2]; 3]>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T11: Send + Sync {
    fn give(&self) -> HashMap<String, u32>;
    fn take(&self, value: HashMap<String, u32>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T12: Send + Sync {
    fn give(&self) -> HashMap<String, Vec<(u8, u8)>>;
    fn take(&self, value: HashMap<String, Vec<(u8, u8)>>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T13: Send + Sync {
    fn give(&self) -> HashMap<Vec<u8>, Option<Vec<u8>>>;
    fn take(&self, value: HashMap<Vec<u8>, Option<Vec<u8>>>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T14: Send + Sync {
    fn give(&self) -> BTreeMap<(u8, u8), [Option<u8>; 2]>;
    fn take(&self, value: BTreeMap<(u8, u8), [Option<u8>; 2]>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T15: Send + Sync {
    fn give(&self) -> std::collections::HashMap<String, Result<Vec<u8>, String>>;
    fn take(&self, value: std::collections::HashMap<String, Result<Vec<u8>, String>>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T16: Send + Sync {
    fn give(&self) -> Option<()>;
    fn take(&self, value: Option<()>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T17: Send + Sync {
    fn give(&self) -> Vec<Vec<u32>>;
    fn take(&self, value: Vec<Vec<u32>>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T18: Send + Sync {
    fn give(&self) -> String;
    fn take(&self, value: String, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T19: Send + Sync {
    fn give(&self) -> Mine;
    fn take(&self, value: Mine, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T20: Send + Sync {
    fn give(&self) -> Vec<Mine>;
    fn take(&self, value: Vec<Mine>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T21: Send + Sync {
    fn give(&self) -> Result<Mine, PluginError>;
    fn take(&self, value: Result<Mine, PluginError>, more: u32) -> u32;
}

#[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait T22: Send + Sync {
    fn give(&self) -> Result<Vec<Mine>, fidius::PluginError>;
    fn take(&self, value: Result<Vec<Mine>, fidius::PluginError>, more: u32) -> u32;
}
