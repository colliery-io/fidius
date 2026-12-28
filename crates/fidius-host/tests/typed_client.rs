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

//! One generic load makes the client of any interface (FIDIUS-T-0229).

use std::path::PathBuf;

use fidius_host::{LoadError, LoadOptions, PluginHandle, PluginHost, PluginInterface, TypedClient};
use fidius_test::dylib_fixture;
use test_plugin_smoke::{
    __fidius_Calculator, AddInput, BytePipeClient, CalculatorClient, GreetConfig, GreeterClient,
};

fn load_handle(
    plugin: &str,
    interface: &PluginInterface,
    options: LoadOptions,
) -> Result<PluginHandle, LoadError> {
    let lib = dylib_fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-smoke"),
    )
    .build();
    let host = PluginHost::builder().build()?;
    host.load_path(lib.dylib_path(), Some(plugin), interface, options)
}

fn load<C: TypedClient>(plugin: &str, options: LoadOptions) -> Result<C, LoadError> {
    C::from_handle(load_handle(plugin, &C::interface(), options)?)
}

#[test]
fn one_generic_function_makes_two_clients() {
    let calculator: CalculatorClient = load("BasicCalculator", LoadOptions::new()).unwrap();
    assert_eq!(calculator.add(&AddInput { a: 2, b: 3 }).unwrap().result, 5);

    let config = GreetConfig {
        greeting: "Hej".into(),
    };
    let greeter: GreeterClient =
        load("ConfiguredGreeter", LoadOptions::new().config(&config)).unwrap();
    assert_eq!(greeter.greet(&"Ada".to_string()).unwrap(), "Hej, Ada!");
}

#[test]
fn a_client_of_another_interface_fails() {
    let result = load::<BytePipeClient>("BasicCalculator", LoadOptions::new());
    assert!(matches!(
        result.err(),
        Some(LoadError::InterfaceHashMismatch { .. })
    ));
}

/// The hash does not see the order of the methods, and `load_path` does: a call
/// would run another method.
#[test]
fn a_built_library_with_moved_methods_does_not_load() {
    #[allow(dead_code, unexpected_cfgs)]
    mod moved {
        use test_plugin_smoke::{AddInput, AddOutput, MulInput, MulOutput};

        #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
        pub trait Calculator: Send + Sync {
            fn add_direct(&self, a: i64, b: i64) -> i64;
            fn add(&self, input: AddInput) -> AddOutput;
            fn version(&self) -> String;
            #[optional(since = 2)]
            fn multiply(&self, input: MulInput) -> MulOutput;
        }
    }
    use moved::__fidius_Calculator as api;
    assert_eq!(
        api::Calculator_INTERFACE_HASH,
        CalculatorClient::interface().hash()
    );
    let interface = PluginInterface::new(
        &api::Calculator_LAYOUT,
        &api::Calculator_PYTHON_DESCRIPTOR,
        &api::Calculator_WASM_DESCRIPTOR,
    );
    let e = load_handle("BasicCalculator", &interface, LoadOptions::new())
        .err()
        .expect("the load must fail");
    assert!(
        matches!(&e, LoadError::MethodMoved { method, .. } if method == "add_direct"),
        "{e}"
    );
}

/// A handle that did not come from the interface of the client.
#[test]
fn a_client_checks_the_handle() {
    let interface = CalculatorClient::interface();
    let handle = load_handle("BasicCalculator", &interface, LoadOptions::new()).unwrap();
    let client = <BytePipeClient as TypedClient>::from_handle(handle);
    assert!(matches!(
        client.err(),
        Some(LoadError::InterfaceNameMismatch { .. })
    ));
}

#[test]
fn the_interface_has_the_parts_that_the_macro_generates() {
    let interface = CalculatorClient::interface();
    assert_eq!(interface.name(), "Calculator");
    assert_eq!(
        interface.hash(),
        __fidius_Calculator::Calculator_INTERFACE_HASH
    );
    assert!(std::ptr::eq(
        interface.python(),
        &__fidius_Calculator::Calculator_PYTHON_DESCRIPTOR
    ));
    assert!(std::ptr::eq(
        interface.wasm(),
        &__fidius_Calculator::Calculator_WASM_DESCRIPTOR
    ));
}
