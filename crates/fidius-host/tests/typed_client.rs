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

use fidius_host::{LoadError, LoadOptions, PluginHost, TypedClient};
use fidius_test::dylib_fixture;
use test_plugin_smoke::{
    __fidius_Calculator, AddInput, BytePipeClient, CalculatorClient, GreetConfig, GreeterClient,
};

fn load<C: TypedClient>(plugin: &str, options: LoadOptions) -> Result<C, LoadError> {
    let lib = dylib_fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-smoke"),
    )
    .build();
    let host = PluginHost::builder().build()?;
    let handle = host.load_path(lib.dylib_path(), Some(plugin), &C::interface(), options)?;
    Ok(C::from_handle(handle))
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
