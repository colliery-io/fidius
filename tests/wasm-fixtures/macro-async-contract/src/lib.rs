// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASI 0.3 fixture (FIDIUS-T-0215): the contract of FIDIUS-A-0012 section 7
// for WASM. The trait is in `interface.rs`, shared with the native fixture.

#![allow(async_fn_in_trait)]

use fidius_macro::{host_interface, plugin_impl, plugin_interface};

include!("interface.rs");

async fn nap(ms: u64) {
    wasip3::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
}

pub struct WasmProvider;

#[plugin_impl(Provider, crate = "fidius_guest")]
impl Provider for WasmProvider {
    async fn execute(
        &self,
        id: u64,
        ms: u64,
        fail: bool,
    ) -> Result<String, fidius_guest::PluginError> {
        if fail {
            return Err(fidius_guest::PluginError::new("TASK", format!("task {id} failed")));
        }
        let host = ContractHostClient::bound().ok();
        if let Some(h) = &host {
            let _ = h.started(&id);
        }
        nap(ms).await;
        if let Some(h) = &host {
            let _ = h.finished(&id);
        }
        Ok(format!("done:{id}"))
    }

    async fn poll(&self, cursor: u64) -> Result<u64, fidius_guest::PluginError> {
        nap(1).await;
        Ok(cursor + 1)
    }
}
