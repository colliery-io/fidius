// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASI 0.3 host-function fixture (FIDIUS-T-0212): `async fn` methods built as
// component-model async exports that call back into the host through the
// `fidius:host-call` import. Error paths are formatted into the return string,
// so the host test can assert the typed errors the guest saw (NotBound,
// VersionMismatch, HashMismatch).

#![allow(async_fn_in_trait)]

use fidius_guest::PluginError;
use fidius_macro::{host_interface, plugin_impl, plugin_interface};

#[host_interface(version = 1, crate = "fidius_guest")]
pub trait AsyncSlotHost: Send + Sync {
    /// Errors for `task_id == "reject-me"`.
    fn release_slot(&self, task_id: String) -> Result<(), PluginError>;
    /// Returns a value the host derives from `key`.
    fn get_value(&self, key: String) -> String;
}

#[plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait AsyncDeferrable: Send + Sync {
    /// Release a slot, then read a value, from an async export.
    async fn run(&self, task_id: String) -> String;
    /// Release a slot from an async export and report the outcome.
    async fn try_release(&self, task_id: String) -> String;
    /// Whether a matching host table is bound (probe), from a sync export.
    fn host_bound(&self) -> bool;
}

pub struct AsyncDeferrablePlugin;

#[plugin_impl(AsyncDeferrable, crate = "fidius_guest")]
impl AsyncDeferrable for AsyncDeferrablePlugin {
    async fn run(&self, task_id: String) -> String {
        let host = match AsyncSlotHostClient::bound() {
            Ok(h) => h,
            Err(e) => return format!("bound-error:{e:?}"),
        };
        if let Err(e) = host.release_slot(&task_id) {
            return format!("release-error:{e:?}");
        }
        match host.get_value(&format!("cond:{task_id}")) {
            Ok(v) => format!("deferred:{task_id}:cond={v}"),
            Err(e) => format!("get-error:{e:?}"),
        }
    }

    async fn try_release(&self, task_id: String) -> String {
        match AsyncSlotHostClient::bound() {
            Ok(host) => match host.release_slot(&task_id) {
                Ok(()) => "released".to_string(),
                Err(e) => format!("call-error:{e:?}"),
            },
            Err(e) => format!("not-bound-or-mismatch:{e:?}"),
        }
    }

    fn host_bound(&self) -> bool {
        AsyncSlotHostClient::is_bound()
    }
}
