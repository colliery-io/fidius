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

//! `PluginHost::load_path` for native libraries (FIDIUS-T-0228).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use fidius_core::python_descriptor::PythonInterfaceDescriptor;
use fidius_core::wasm_descriptor::WasmInterfaceDescriptor;
use fidius_core::PluginError;
use fidius_host::{
    HostFunctions, LoadError, LoadOptions, PluginHandle, PluginHost, PluginInterface,
};
use fidius_test::{dylib_fixture, DylibFixture};
use serde::Serialize;
use test_plugin_hostcall::{TestHost, TestHostBinding};

fn calculator() -> PluginInterface {
    use test_plugin_smoke::__fidius_Calculator as api;
    PluginInterface::new(
        &api::Calculator_PYTHON_DESCRIPTOR,
        &api::Calculator_WASM_DESCRIPTOR,
    )
}

fn greeter() -> PluginInterface {
    use test_plugin_smoke::__fidius_Greeter as api;
    PluginInterface::new(
        &api::Greeter_PYTHON_DESCRIPTOR,
        &api::Greeter_WASM_DESCRIPTOR,
    )
}

fn hooked() -> PluginInterface {
    use test_plugin_hostcall::__fidius_Hooked as api;
    PluginInterface::new(&api::Hooked_PYTHON_DESCRIPTOR, &api::Hooked_WASM_DESCRIPTOR)
}

fn fixture(name: &str) -> DylibFixture {
    dylib_fixture(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/{name}")))
        .build()
}

fn host() -> PluginHost {
    PluginHost::builder().build().unwrap()
}

fn err(result: Result<PluginHandle, LoadError>) -> LoadError {
    match result {
        Ok(_) => panic!("the load must fail"),
        Err(e) => e,
    }
}

#[derive(Serialize)]
struct GreetConfig {
    greeting: String,
}

#[test]
fn loads_the_named_plugin_of_several() {
    let lib = fixture("test-plugin-smoke");
    let handle = host()
        .load_path(
            lib.dylib_path(),
            Some("BasicCalculator"),
            &calculator(),
            LoadOptions::new(),
        )
        .unwrap();
    assert_eq!(handle.info().name, "BasicCalculator");
    let sum: i64 = handle.call_method(1, &(2i64, 3i64)).unwrap();
    assert_eq!(sum, 5);
}

#[test]
fn no_name_and_several_plugins_fails_and_lists_them() {
    let lib = fixture("test-plugin-smoke");
    let e = err(host().load_path(lib.dylib_path(), None, &calculator(), LoadOptions::new()));
    let LoadError::PluginNameRequired { available, .. } = &e else {
        panic!("got {e:?}");
    };
    assert!(available.len() > 1);
    for name in ["BasicCalculator", "ConfiguredGreeter", "ReverseBytes"] {
        assert!(e.to_string().contains(name), "{e}");
    }
}

/// The library has one plugin, so the load gets as far as its interface.
#[test]
fn no_name_and_one_plugin_takes_it() {
    let lib = fixture("test-plugin-contract");
    let hash = fidius_host::loader::load_library(lib.dylib_path())
        .unwrap()
        .plugins[0]
        .info
        .interface_hash;
    // Descriptors with the hash of the plugin: the fixture's crate is not a
    // dependency of this test.
    let interface = PluginInterface::new(
        Box::leak(Box::new(PythonInterfaceDescriptor {
            interface_name: "Contract",
            interface_hash: hash,
            methods: &[],
        })),
        Box::leak(Box::new(WasmInterfaceDescriptor {
            interface_name: "Contract",
            interface_export: "",
            interface_hash: hash,
            methods: &[],
        })),
    );
    let handle = host()
        .load_path(lib.dylib_path(), None, &interface, LoadOptions::new())
        .unwrap();
    assert_eq!(handle.info().interface_hash, hash);
}

#[test]
#[should_panic(expected = "different interfaces")]
fn descriptors_of_two_interfaces_are_refused() {
    let _ = PluginInterface::new(calculator().python(), greeter().wasm());
}

#[test]
fn an_unknown_name_fails_and_lists_the_plugins() {
    let lib = fixture("test-plugin-smoke");
    let e = err(host().load_path(
        lib.dylib_path(),
        Some("Nope"),
        &calculator(),
        LoadOptions::new(),
    ));
    assert!(matches!(&e, LoadError::PluginNotInPackage { name, .. } if name == "Nope"));
    assert!(e.to_string().contains("BasicCalculator"), "{e}");
}

#[test]
fn a_wrong_interface_fails_with_the_hash_error() {
    let lib = fixture("test-plugin-smoke");
    let e = err(host().load_path(
        lib.dylib_path(),
        Some("BasicCalculator"),
        &greeter(),
        LoadOptions::new(),
    ));
    assert!(matches!(e, LoadError::InterfaceHashMismatch { .. }), "{e}");
}

/// The host has a search path with the library. A path to nothing, a bare file
/// name, and a folder must not make it use that library.
#[test]
fn never_searches_for_another_library() {
    let lib = fixture("test-plugin-smoke");
    let host = PluginHost::builder()
        .search_path(lib.dir())
        .build()
        .unwrap();
    let load = |path: PathBuf| {
        err(host.load_path(
            &path,
            Some("BasicCalculator"),
            &calculator(),
            LoadOptions::new(),
        ))
    };
    let file_name = PathBuf::from(lib.dylib_path().file_name().unwrap());
    let empty = tempfile::TempDir::new().unwrap();
    for path in [file_name.clone(), empty.path().join(&file_name)] {
        let e = load(path);
        assert!(matches!(e, LoadError::LibraryNotFound { .. }), "{e}");
    }
    // A name that the system loader finds on its own.
    let system = if cfg!(target_os = "macos") {
        "libSystem.B.dylib"
    } else {
        "libc.so.6"
    };
    let e = load(system.into());
    assert!(matches!(e, LoadError::LibraryNotFound { .. }), "{e}");
    let e = load(lib.dir().to_path_buf());
    assert!(matches!(e, LoadError::NotLoadable { .. }), "{e}");
}

/// Two different libraries with one file name are two libraries.
#[test]
fn the_same_file_name_in_two_folders_gives_two_libraries() {
    let tmp = tempfile::TempDir::new().unwrap();
    let stage = |dir: &str, from: &DylibFixture| {
        let dir = tmp.path().join(dir);
        std::fs::create_dir(&dir).unwrap();
        let to = dir.join("plugin.lib");
        std::fs::copy(from.dylib_path(), &to).unwrap();
        to
    };
    let a = stage("a", &fixture("test-plugin-smoke"));
    let b = stage("b", &fixture("test-plugin-hostcall"));
    let first = host()
        .load_path(
            &a,
            Some("BasicCalculator"),
            &calculator(),
            LoadOptions::new(),
        )
        .unwrap();
    let e = err(host().load_path(
        &b,
        Some("BasicCalculator"),
        &calculator(),
        LoadOptions::new(),
    ));
    assert!(e.to_string().contains("HookedPlugin"), "{e}");
    assert_eq!(first.info().name, "BasicCalculator");
}

#[test]
fn a_rust_source_package_is_refused() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-smoke");
    let e = err(host().load_path(&dir, None, &calculator(), LoadOptions::new()));
    assert!(e.to_string().contains("built library"), "{e}");
}

#[test]
fn config_is_bound_at_load() {
    let lib = fixture("test-plugin-smoke");
    let load = |greeting: &str| {
        let config = GreetConfig {
            greeting: greeting.into(),
        };
        host()
            .load_path(
                lib.dylib_path(),
                Some("ConfiguredGreeter"),
                &greeter(),
                LoadOptions::new().config(&config),
            )
            .unwrap()
    };
    let (a, b) = (load("Hej"), load("Hello"));
    let a: String = a.call_method(0, &("Ada".to_string(),)).unwrap();
    let b: String = b.call_method(0, &("Ada".to_string(),)).unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("Hej, Ada!", "Hello, Ada!"));
}

#[test]
fn a_missing_config_fails_the_load() {
    let lib = fixture("test-plugin-smoke");
    let e = err(host().load_path(
        lib.dylib_path(),
        Some("ConfiguredGreeter"),
        &greeter(),
        LoadOptions::new(),
    ));
    assert!(
        matches!(&e, LoadError::ConfigRefused { name } if name == "ConfiguredGreeter"),
        "{e}"
    );
}

#[test]
fn grants_are_refused() {
    let lib = fixture("test-plugin-smoke");
    // Also an empty list: the caller expects a sandbox that is not there.
    for grants in [vec![], vec!["http"]] {
        let e = err(host().load_path(
            lib.dylib_path(),
            Some("BasicCalculator"),
            &calculator(),
            LoadOptions::new().grants(grants),
        ));
        assert!(
            matches!(
                e,
                LoadError::UnsupportedOption {
                    option: "grants",
                    runtime: "native"
                }
            ),
            "{e}"
        );
    }
}

#[cfg(feature = "wasm")]
#[test]
fn egress_is_refused() {
    struct Deny;
    impl fidius_host::EgressPolicy for Deny {
        fn authorize(&self, _: &mut http::request::Parts) -> Result<(), fidius_host::EgressDenied> {
            Err(fidius_host::EgressDenied::new("no"))
        }
    }
    let lib = fixture("test-plugin-smoke");
    let e = err(host().load_path(
        lib.dylib_path(),
        Some("BasicCalculator"),
        &calculator(),
        LoadOptions::new().egress(Deny),
    ));
    assert!(
        matches!(
            e,
            LoadError::UnsupportedOption {
                option: "egress",
                ..
            }
        ),
        "{e}"
    );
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
    host().load_path(
        fixture("test-plugin-hostcall").dylib_path(),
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
    let e = err(load_hooked(
        TestHostBinding::functions(Arc::new(Values)),
        "c",
    ));
    assert!(matches!(e, LoadError::HostBindFailed { .. }), "{e}");
    let again: String = a.call_method(0, &()).unwrap();
    assert_eq!(again, "value-of-a");
}

#[test]
fn does_not_verify_signatures() {
    let lib = fixture("test-plugin-smoke");
    let host = PluginHost::builder()
        .require_signature(true)
        .build()
        .unwrap();
    host.load_path(
        lib.dylib_path(),
        Some("BasicCalculator"),
        &calculator(),
        LoadOptions::new(),
    )
    .expect("the caller verifies");
}

#[test]
fn the_buffer_strategy_of_the_host_applies() {
    let lib = fixture("test-plugin-smoke");
    let host = PluginHost::builder()
        .buffer_strategy(fidius_core::descriptor::BufferStrategyKind::Arena)
        .build()
        .unwrap();
    let e = err(host.load_path(
        lib.dylib_path(),
        Some("BasicCalculator"),
        &calculator(),
        LoadOptions::new(),
    ));
    assert!(matches!(e, LoadError::BufferStrategyMismatch { .. }), "{e}");
}

#[cfg(not(feature = "python"))]
#[test]
fn a_runtime_that_is_off_names_its_feature() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-py-greeter");
    let e = err(host().load_path(&dir, None, &calculator(), LoadOptions::new()));
    assert!(
        matches!(
            e,
            LoadError::RuntimeNotEnabled {
                feature: "python",
                ..
            }
        ),
        "{e}"
    );
}
