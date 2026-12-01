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

//! One trait source for native and WASM (FIDIUS-T-0211). This test includes the
//! trait of the `macro-async-fetcher` WASM fixture unchanged and builds it as a
//! native plugin: the async methods run through the cdylib shim. It also checks
//! that `async` stays out of the interface hash (FIDIUS-A-0012 section 5).
#![allow(async_fn_in_trait, unexpected_cfgs)]

// The fixture names its crate path `fidius_guest`; natively, that is fidius-core.
extern crate fidius_core as fidius_guest;

include!("../../../tests/wasm-fixtures/macro-async-fetcher/src/interface.rs");

/// The same methods, all sync. Only `async` differs.
#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_guest")]
pub trait AsyncFetcherSyncTwin: Send + Sync {
    fn fetch(&self, url: String) -> String;
    fn status(&self, url: String) -> Result<u16, fidius_guest::PluginError>;
    fn name(&self) -> String;
}

pub struct NativeFetcher;

#[fidius_macro::plugin_impl(AsyncFetcher, crate = "fidius_guest")]
impl AsyncFetcher for NativeFetcher {
    async fn fetch(&self, url: String) -> String {
        format!("native fetch of {url}")
    }

    async fn status(&self, _url: String) -> Result<u16, fidius_guest::PluginError> {
        Ok(204)
    }

    fn name(&self) -> String {
        "native".to_string()
    }
}

fidius_core::fidius_plugin_registry!();

#[test]
fn async_is_not_in_the_interface_hash() {
    assert_eq!(
        __fidius_AsyncFetcher::AsyncFetcher_INTERFACE_HASH,
        __fidius_AsyncFetcherSyncTwin::AsyncFetcherSyncTwin_INTERFACE_HASH
    );
}

#[test]
fn the_wasm_fixture_trait_runs_natively() {
    let reg = fidius_core::registry::get_registry();
    let desc = unsafe { &**reg.descriptors };
    let vtable = unsafe { &*(desc.vtable as *const __fidius_AsyncFetcher::AsyncFetcher_VTable) };
    let inst = unsafe { (desc.construct.unwrap())(std::ptr::null(), 0) };

    let input = fidius_core::wire::serialize(&("http://example.test/".to_string(),)).unwrap();
    let mut out_ptr: *mut u8 = std::ptr::null_mut();
    let mut out_len: u32 = 0;
    let status = unsafe {
        (vtable.fetch)(
            inst,
            input.as_ptr(),
            input.len() as u32,
            &mut out_ptr,
            &mut out_len,
        )
    };
    assert_eq!(status, 0);
    let out = unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) };
    let got: String = fidius_core::wire::deserialize(out).unwrap();
    assert_eq!(got, "native fetch of http://example.test/");
    if let Some(free) = desc.free_buffer {
        unsafe { free(out_ptr, out_len as usize) };
    }

    unsafe { (desc.destroy.unwrap())(inst) };
}
