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

//! `PluginHost::load_path` binds host functions to a native plugin before it
//! configures it (FIDIUS-T-0228).
//!
//! Not in `load_path_native.rs`: a test binary can link only one plugin
//! fixture, because each one exports the registry symbols.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use fidius_core::PluginError;
use fidius_host::{
    HostFunctions, LoadError, LoadOptions, PluginHandle, PluginHost, PluginInterface,
};
use fidius_test::dylib_fixture;
use test_plugin_hostcall::{TestHost, TestHostBinding};

fn hooked() -> PluginInterface {
    use test_plugin_hostcall::__fidius_Hooked as api;
    PluginInterface::new(
        &api::Hooked_LAYOUT,
        &api::Hooked_PYTHON_DESCRIPTOR,
        &api::Hooked_WASM_DESCRIPTOR,
    )
}

struct Values;
impl TestHost for Values {
    fn release_slot(&self, _: String) -> Result<(), PluginError> {
        Ok(())
    }
    fn reclaim_slot(&self, _: String) -> Result<u32, PluginError> {
        Ok(0)
    }
    fn get_value(&self, key: String) -> String {
        format!("value-of-{key}")
    }
    fn panicky(&self) -> u32 {
        0
    }
}

/// The table is one for each library, so the whole test process shares it.
fn functions() -> HostFunctions {
    static FUNCTIONS: OnceLock<HostFunctions> = OnceLock::new();
    *FUNCTIONS.get_or_init(|| TestHostBinding::functions(Arc::new(Values)))
}

fn load_hooked(functions: HostFunctions, key: &str) -> Result<PluginHandle, LoadError> {
    let lib = dylib_fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-hostcall"),
    )
    .build();
    PluginHost::builder().build().unwrap().load_path(
        lib.dylib_path(),
        Some("HookedPlugin"),
        &hooked(),
        LoadOptions::new().config(&key).bind(functions),
    )
}

#[test]
fn host_functions_are_bound_before_configure_and_can_be_shared() {
    let a = load_hooked(functions(), "a").unwrap();
    // The library is still loaded: a second instance with the same functions.
    let b = load_hooked(functions(), "b").unwrap();
    let a_seen: String = a.call_method(0, &()).unwrap();
    let b_seen: String = b.call_method(0, &()).unwrap();
    assert_eq!(
        (a_seen.as_str(), b_seen.as_str()),
        ("value-of-a", "value-of-b")
    );

    // Different functions: refused, not ignored.
    let e = load_hooked(TestHostBinding::functions(Arc::new(Values)), "c")
        .err()
        .expect("the load must fail");
    assert!(matches!(e, LoadError::HostBindFailed { .. }), "{e}");
    let again: String = a.call_method(0, &()).unwrap();
    assert_eq!(again, "value-of-a");
}
