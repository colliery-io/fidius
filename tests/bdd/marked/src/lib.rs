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

//! The plugins of the trust feature. A native plugin leaves a mark when its
//! library opens, before any call: a file with the name of the plugin, in the
//! folder `FIDIUS_BDD_MARKS`. The Python plugins do it when their module loads.

use fidius::{plugin_impl, plugin_interface};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Marked: Send + Sync {
    fn who(&self) -> String;
}

#[cfg(feature = "intruder")]
const WHO: &str = "intruder";
#[cfg(not(feature = "intruder"))]
const WHO: &str = "trusted";

pub struct MarkedPlugin;

#[plugin_impl(Marked)]
impl Marked for MarkedPlugin {
    fn who(&self) -> String {
        WHO.to_string()
    }
}

#[cfg(all(not(target_family = "wasm"), not(feature = "host")))]
mod library {
    fidius::fidius_plugin_registry!();

    extern "C" fn mark() {
        if let Some(folder) = std::env::var_os("FIDIUS_BDD_MARKS") {
            let _ = std::fs::write(std::path::Path::new(&folder).join(super::WHO), "");
        }
    }

    /// The system runs this when it opens the library.
    #[used]
    #[cfg_attr(target_os = "macos", link_section = "__DATA,__mod_init_func")]
    #[cfg_attr(not(target_os = "macos"), link_section = ".init_array")]
    static ON_OPEN: extern "C" fn() = mark;
}
