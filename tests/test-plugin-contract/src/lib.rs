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


//! Native fixture for the contract of FIDIUS-A-0012 section 7
//! (FIDIUS-T-0215): the same trait source as the WASI 0.3 fixture
//! `tests/wasm-fixtures/macro-async-contract`.

#![allow(async_fn_in_trait)]

use std::time::Duration;

use fidius_macro::{host_interface, plugin_impl, plugin_interface};

include!("../../wasm-fixtures/macro-async-contract/src/interface.rs");

async fn nap(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

pub struct NativeProvider;

#[plugin_impl(Provider, crate = "fidius_guest")]
impl Provider for NativeProvider {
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

fidius_guest::fidius_plugin_registry!();
