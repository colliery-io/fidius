// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASM fixture for optional methods (FIDIUS-T-0227). The `optional` feature
// builds a plugin of `Speaker` with its optional methods; without the feature,
// the plugin is of the older interface, from before they were added. The
// `partial` feature leaves `whisper` out of the plugin of the new interface
// (FIDIUS-T-0240). All have the same interface hash. The host side is `Speaker`
// in `tests/test-plugin-smoke`.

#[cfg(feature = "optional")]
mod plugin {
    use fidius_macro::{plugin_impl, plugin_interface};

    #[plugin_interface(version = 2, buffer = PluginAllocated, crate = "fidius_guest")]
    pub trait Speaker: Send + Sync {
        fn say(&self, text: String) -> String;
        #[optional(since = 2)]
        fn whisper(&self, text: String) -> String;
        fn name(&self) -> String;
        #[optional(since = 2)]
        fn repeat(&self, text: String, times: u32) -> String;
    }

    pub struct WasmSpeaker;

    #[cfg(feature = "partial")]
    #[plugin_impl(Speaker, crate = "fidius_guest")]
    impl Speaker for WasmSpeaker {
        fn repeat(&self, text: String, times: u32) -> String {
            text.repeat(times as usize)
        }
        fn name(&self) -> String {
            "wasm-speaker-partial".to_string()
        }
        fn say(&self, text: String) -> String {
            text
        }
    }

    #[cfg(not(feature = "partial"))]
    #[plugin_impl(Speaker, crate = "fidius_guest")]
    impl Speaker for WasmSpeaker {
        fn say(&self, text: String) -> String {
            text
        }
        fn whisper(&self, text: String) -> String {
            text.to_lowercase()
        }
        fn name(&self) -> String {
            "wasm-speaker".to_string()
        }
        fn repeat(&self, text: String, times: u32) -> String {
            text.repeat(times as usize)
        }
    }
}

#[cfg(not(feature = "optional"))]
mod plugin {
    use fidius_macro::{plugin_impl, plugin_interface};

    #[plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
    pub trait Speaker: Send + Sync {
        fn say(&self, text: String) -> String;
        fn name(&self) -> String;
    }

    pub struct WasmSpeaker;

    #[plugin_impl(Speaker, crate = "fidius_guest")]
    impl Speaker for WasmSpeaker {
        fn say(&self, text: String) -> String {
            text
        }
        fn name(&self) -> String {
            "wasm-speaker-v1".to_string()
        }
    }
}
