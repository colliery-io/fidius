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

//! The plugins of the feature about interface changes. The hosts, with their
//! versions of the interface, are in the steps.

use fidius::{plugin_impl, plugin_interface};

/// From before each change.
#[cfg(feature = "before")]
mod plugin {
    use super::*;

    #[plugin_interface(version = 1, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
    }

    pub struct Plugin;

    #[plugin_impl(Speaker)]
    impl Speaker for Plugin {
        fn say(&self) -> String {
            "say".to_string()
        }
        fn name(&self) -> String {
            "name".to_string()
        }
    }
}

/// Of the interface with `whisper`, which it leaves out.
#[cfg(feature = "partial")]
mod plugin {
    use super::*;

    #[plugin_interface(version = 2, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
        #[optional(since = 2)]
        fn whisper(&self) -> String;
    }

    pub struct Plugin;

    #[plugin_impl(Speaker)]
    impl Speaker for Plugin {
        fn say(&self) -> String {
            "say".to_string()
        }
        fn name(&self) -> String {
            "name".to_string()
        }
    }
}

/// With the second of three optional methods.
#[cfg(feature = "second")]
mod plugin {
    use super::*;

    #[plugin_interface(version = 2, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        #[optional(since = 2)]
        fn one(&self) -> String;
        #[optional(since = 2)]
        fn two(&self) -> String;
        #[optional(since = 2)]
        fn three(&self) -> String;
    }

    pub struct Plugin;

    #[plugin_impl(Speaker)]
    impl Speaker for Plugin {
        fn say(&self) -> String {
            "say".to_string()
        }
        fn two(&self) -> String {
            "two".to_string()
        }
    }
}

/// Without the required method `name`: this does not build.
#[cfg(feature = "incomplete")]
mod plugin {
    use super::*;

    #[plugin_interface(version = 1, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
    }

    pub struct Plugin;

    #[plugin_impl(Speaker)]
    impl Speaker for Plugin {
        fn say(&self) -> String {
            "say".to_string()
        }
    }
}

/// From before `Size` got the field `depth`.
#[cfg(feature = "record")]
mod plugin {
    use super::*;

    #[derive(serde::Serialize, serde::Deserialize)]
    pub struct Size {
        pub width: u32,
        pub height: u32,
    }

    #[plugin_interface(version = 1, buffer = PluginAllocated)]
    pub trait Painter: Send + Sync {
        fn width(&self, size: Size) -> u32;
    }

    pub struct Plugin;

    #[plugin_impl(Painter)]
    impl Painter for Plugin {
        fn width(&self, size: Size) -> u32 {
            size.width
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fidius::fidius_plugin_registry!();
