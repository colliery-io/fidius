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

//! Configured cdylib plugin instances (FIDIUS-I-0029 / CI.2, ADR-0006): a
//! `#[plugin_impl(Trait, config = C)]` whose `configure` constructor binds the
//! config once; methods close over it without re-passing it across the boundary.
//! Proves config is bound at construct, used in methods, and that N
//! differently-configured instances coexist in one host.

use fidius_host::{LoadError, PluginHandle};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct GreetConfig {
    pub greeting: String,
}

#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Greeter: Send + Sync {
    fn greet(&self, name: String) -> String;
}

pub struct ConfiguredGreeter {
    cfg: GreetConfig,
}

#[fidius_macro::plugin_impl(Greeter, crate = "fidius_core", config = GreetConfig)]
impl Greeter for ConfiguredGreeter {
    fn greet(&self, name: String) -> String {
        // Uses the bound config — never re-passed by the caller.
        format!("{}, {}!", self.cfg.greeting, name)
    }
}

impl ConfiguredGreeter {
    fn configure(cfg: GreetConfig) -> Self {
        assert!(!cfg.greeting.is_empty(), "no greeting");
        Self { cfg }
    }
}

impl Drop for ConfiguredGreeter {
    fn drop(&mut self) {
        assert_ne!(self.cfg.greeting, "panic in drop");
    }
}

fidius_core::fidius_plugin_registry!();

#[test]
fn config_bound_once_and_used_in_methods() {
    let desc = PluginHandle::find_in_process_descriptor("ConfiguredGreeter").unwrap();
    let handle = PluginHandle::configure_in_process(
        desc,
        &GreetConfig {
            greeting: "Hej".into(),
        },
    )
    .expect("configure");
    // greet is method 0; the caller passes only `name`, not the config.
    let out: String = handle.call_method(0, &("Ada".to_string(),)).unwrap();
    assert_eq!(out, "Hej, Ada!");
}

#[test]
fn n_differently_configured_instances_coexist() {
    let desc = PluginHandle::find_in_process_descriptor("ConfiguredGreeter").unwrap();
    let a = PluginHandle::configure_in_process(
        desc,
        &GreetConfig {
            greeting: "Hej".into(),
        },
    )
    .unwrap();
    let b = PluginHandle::configure_in_process(
        desc,
        &GreetConfig {
            greeting: "Hi".into(),
        },
    )
    .unwrap();
    let oa: String = a.call_method(0, &("Ada".to_string(),)).unwrap();
    let ob: String = b.call_method(0, &("Bob".to_string(),)).unwrap();
    assert_eq!(oa, "Hej, Ada!");
    assert_eq!(ob, "Hi, Bob!");
}

#[track_caller]
fn assert_refused(result: Result<PluginHandle, LoadError>) {
    match result.map(|_| ()) {
        Err(LoadError::ConfigRefused { name }) => assert_eq!(name, "ConfiguredGreeter"),
        other => panic!("expected ConfigRefused, got {other:?}"),
    }
}

/// Each of these ended the host process at the first call, or at the configure
/// (FIDIUS-T-0242).
#[test]
fn a_plugin_that_makes_no_instance_is_refused() {
    let desc = PluginHandle::find_in_process_descriptor("ConfiguredGreeter").unwrap();
    // No config.
    assert_refused(PluginHandle::from_descriptor(desc));
    // A config of another type.
    assert_refused(PluginHandle::configure_in_process(desc, &1u8));
    // `configure` panics.
    let empty = GreetConfig {
        greeting: String::new(),
    };
    assert_refused(PluginHandle::configure_in_process(desc, &empty));

    // The host goes on, and the plugin works with a good config.
    config_bound_once_and_used_in_methods();
}

/// It ended the host process (FIDIUS-T-0242).
#[test]
fn a_panic_when_the_plugin_is_dropped_does_not_end_the_host() {
    let desc = PluginHandle::find_in_process_descriptor("ConfiguredGreeter").unwrap();
    let config = GreetConfig {
        greeting: "panic in drop".into(),
    };
    drop(PluginHandle::configure_in_process(desc, &config).unwrap());

    config_bound_once_and_used_in_methods();
}
