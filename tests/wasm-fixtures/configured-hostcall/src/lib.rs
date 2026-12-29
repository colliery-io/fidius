// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// The WASM form of `HookedPlugin` in tests/test-plugin-hostcall: `configure`
// calls the host, and the method gives what it got.

use fidius_macro::{host_interface, plugin_impl, plugin_interface};

#[host_interface(version = 1, crate = "fidius_guest")]
pub trait ValueHost: Send + Sync {
    fn get_value(&self, key: String) -> String;
}

#[plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait Hooked: Send + Sync {
    fn from_configure(&self) -> String;
}

pub struct HookedPlugin {
    seen: String,
}

#[plugin_impl(Hooked, crate = "fidius_guest", config = String)]
impl Hooked for HookedPlugin {
    fn from_configure(&self) -> String {
        self.seen.clone()
    }
}

impl HookedPlugin {
    fn configure(key: String) -> Self {
        let seen = match ValueHostClient::bound() {
            Ok(host) => host
                .get_value(&key)
                .unwrap_or_else(|e| format!("call-error:{e:?}")),
            Err(e) => format!("not-bound:{e:?}"),
        };
        Self { seen }
    }
}
