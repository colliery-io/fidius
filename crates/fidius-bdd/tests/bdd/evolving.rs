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

//! The steps of `evolving.feature`. The plugins are in `tests/bdd/evolving`. The
//! hosts are here: each module has the interface of one host.

use cucumber::{given, then, when};
use fidius_bdd::Runtime;
use fidius_host::{CallError, LoadError, PluginHandle};

use crate::driver::{interface, load, try_build, try_load, Interface, Plugin};
use crate::Host;

/// The interface of a host, with a function that makes its client and calls the
/// methods it has of `say`, `name` and `whisper`.
macro_rules! host_interface {
    ($module:ident, $trait:ident, $client:ident, [$($call:ident),*], { $($body:tt)* }) => {
        // The host uses the client that the macro makes, not the trait.
        #[allow(dead_code)]
        mod $module {
            #[fidius::plugin_interface(version = 2, buffer = PluginAllocated)]
            pub trait $trait: Send + Sync { $($body)* }

            pub fn call(handle: super::PluginHandle) -> Result<super::Calls, super::LoadError> {
                let client = $client::from_handle(handle)?;
                Ok(vec![$((stringify!($call), client.$call())),*])
            }
        }
    };
}

type Calls = Vec<(&'static str, Result<String, CallError>)>;

host_interface!(before, Speaker, SpeakerClient, [say, name], {
    fn say(&self) -> String;
    fn name(&self) -> String;
});
host_interface!(at_the_end, Speaker, SpeakerClient, [say, name, whisper], {
    fn say(&self) -> String;
    fn name(&self) -> String;
    #[optional(since = 2)]
    fn whisper(&self) -> String;
});
host_interface!(between, Speaker, SpeakerClient, [say, name, whisper], {
    fn say(&self) -> String;
    #[optional(since = 2)]
    fn whisper(&self) -> String;
    fn name(&self) -> String;
});
host_interface!(moved, Speaker, SpeakerClient, [say, name], {
    fn name(&self) -> String;
    fn say(&self) -> String;
});
host_interface!(added, Speaker, SpeakerClient, [say, name, age], {
    fn say(&self) -> String;
    fn name(&self) -> String;
    fn age(&self) -> String;
});
host_interface!(removed, Speaker, SpeakerClient, [say], {
    fn say(&self) -> String;
});
host_interface!(argument, Speaker, SpeakerClient, [name], {
    fn say(&self, volume: u32) -> String;
    fn name(&self) -> String;
});
host_interface!(result, Speaker, SpeakerClient, [say], {
    fn say(&self) -> String;
    fn name(&self) -> u64;
});
host_interface!(other, Eraser, EraserClient, [erase], {
    fn erase(&self) -> String;
});
host_interface!(three, Speaker, SpeakerClient, [say, one, two, three], {
    fn say(&self) -> String;
    #[optional(since = 2)]
    fn one(&self) -> String;
    #[optional(since = 2)]
    fn two(&self) -> String;
    #[optional(since = 2)]
    fn three(&self) -> String;
});

#[allow(dead_code)]
mod record {
    #[derive(serde::Serialize, serde::Deserialize)]
    pub struct Size {
        pub depth: u32,
        pub width: u32,
        pub height: u32,
    }

    #[fidius::plugin_interface(version = 2, buffer = PluginAllocated)]
    pub trait Painter: Send + Sync {
        fn width(&self, size: Size) -> u32;
    }

    pub fn call(handle: super::PluginHandle) -> Result<super::Calls, super::LoadError> {
        let client = PainterClient::from_handle(handle)?;
        let size = Size {
            depth: 1,
            width: 2,
            height: 3,
        };
        Ok(vec![("width", client.width(&size).map(|w| w.to_string()))])
    }
}

/// A host: its interface, and how it makes a client and calls the methods.
#[derive(Clone, Copy)]
struct NewHost {
    interface: Interface,
    call: fn(PluginHandle) -> Result<Calls, LoadError>,
}

macro_rules! new_host {
    ($module:ident :: $companion:ident, $python:ident, $wasm:ident) => {
        NewHost {
            interface: interface!($module::$companion, $python, $wasm),
            call: $module::call,
        }
    };
    ($module:ident) => {
        new_host!(
            $module::__fidius_Speaker,
            Speaker_PYTHON_DESCRIPTOR,
            Speaker_WASM_DESCRIPTOR
        )
    };
}

const BEFORE: Plugin = Plugin {
    krate: "evolving",
    feature: Some("before"),
    native: "Plugin",
    hash: before::__fidius_Speaker::Speaker_INTERFACE_HASH,
};

#[derive(Default)]
pub struct State {
    plugin: Option<Plugin>,
    host: Option<NewHost>,
    handle: Option<PluginHandle>,
    /// What the calls gave, or the error of the load or of the client.
    outcome: Option<Result<Calls, String>>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("outcome", &self.outcome)
            .finish_non_exhaustive()
    }
}

impl State {
    fn given(&mut self, plugin: Plugin, host: NewHost) {
        self.plugin = Some(plugin);
        self.host = Some(host);
    }

    /// Load the plugin, make the client, and call each method.
    fn connect(&mut self, runtime: Runtime) {
        let host = self.host.expect("a host");
        let plugin = self.plugin.as_ref().expect("a plugin");
        let calls = try_load(plugin, host.interface, runtime).and_then(host.call);
        self.outcome = Some(calls.map_err(|e| e.to_string()));
    }

    /// Whether this feature called the methods.
    pub fn ran(&self) -> bool {
        self.outcome.is_some()
    }

    fn call(&self, method: &str) -> &Result<String, CallError> {
        let calls = match self.outcome.as_ref().expect("the host loaded the plugin") {
            Ok(calls) => calls,
            Err(error) => panic!("the host refused the plugin: {error}"),
        };
        let call = calls.iter().find(|(name, _)| *name == method);
        &call.expect("the host calls the method").1
    }

    /// Each method gives its own name.
    fn check(&self, methods: &[&str]) {
        for method in methods {
            assert_eq!(self.call(method).as_ref().unwrap(), method);
        }
    }

    fn refusal(&self) -> &str {
        match self.outcome.as_ref().expect("the host tried the plugin") {
            Err(error) => error,
            Ok(calls) => panic!("the host accepted the plugin: {calls:?}"),
        }
    }
}

#[given(r#"a plugin on every runtime from before "whisper" was added"#)]
#[given(r#"a native plugin from before "whisper" was added as the last method"#)]
fn a_plugin_from_before(host: &mut Host) {
    host.evolving.given(BEFORE, new_host!(at_the_end));
}

#[given(r#"a plugin on every runtime that is built without "whisper""#)]
fn a_new_plugin_without_whisper(host: &mut Host) {
    let plugin = Plugin {
        feature: Some("partial"),
        hash: at_the_end::__fidius_Speaker::Speaker_INTERFACE_HASH,
        ..BEFORE
    };
    host.evolving.given(plugin, new_host!(at_the_end));
}

#[given("an interface with three optional methods, and a plugin with the second")]
fn a_plugin_with_the_second(host: &mut Host) {
    let plugin = Plugin {
        feature: Some("second"),
        hash: three::__fidius_Speaker::Speaker_INTERFACE_HASH,
        ..BEFORE
    };
    host.evolving.given(plugin, new_host!(three));
}

#[given(r#"a plugin on every runtime that has no "name""#)]
fn an_incomplete_plugin(host: &mut Host) {
    let plugin = Plugin {
        feature: Some("incomplete"),
        ..BEFORE
    };
    host.evolving.given(plugin, new_host!(before));
}

#[given(regex = r"^a plugin on every runtime that was built before (.+)$")]
fn a_plugin_built_before(host: &mut Host, change: String) {
    let new = match change.as_str() {
        "a required method was added" => new_host!(added),
        "a required method was removed" => new_host!(removed),
        "an argument of a required method changed" => new_host!(argument),
        "the result of a required method changed" => new_host!(result),
        "the plugin was made for another interface" => new_host!(
            other::__fidius_Eraser,
            Eraser_PYTHON_DESCRIPTOR,
            Eraser_WASM_DESCRIPTOR
        ),
        other => panic!("no interface for {other:?}"),
    };
    host.evolving.given(BEFORE, new);
}

#[given(r#"a native plugin from before "whisper" was added after "say""#)]
fn a_plugin_before_an_insert(host: &mut Host) {
    host.evolving.given(BEFORE, new_host!(between));
}

#[given(r#"a native plugin from before "say" and "name" changed places"#)]
#[given(r#"a Python and a WASM plugin from before "say" and "name" changed places"#)]
fn a_plugin_before_a_move(host: &mut Host) {
    host.evolving.given(BEFORE, new_host!(moved));
}

#[given(r#"a native plugin from before a field was added to the record "Size""#)]
fn a_plugin_before_a_field(host: &mut Host) {
    let plugin = Plugin {
        feature: Some("record"),
        ..BEFORE
    };
    let new = new_host!(
        record::__fidius_Painter,
        Painter_PYTHON_DESCRIPTOR,
        Painter_WASM_DESCRIPTOR
    );
    host.evolving.given(plugin, new);
}

#[when("a host of the new interface loads it")]
#[when("a host of the new interface loads each one")]
#[when("a host of the new interface makes a client for it")]
pub fn the_host_loads_it(host: &mut Host) {
    host.evolving.connect(host.runtime);
}

#[when("the host asks which optional methods the plugin has")]
fn the_host_asks(host: &mut Host) {
    let state = &mut host.evolving;
    let interface = state.host.expect("a host").interface;
    let plugin = state.plugin.as_ref().expect("a plugin");
    state.handle = Some(load(plugin, interface, host.runtime));
    state.connect(host.runtime);
}

#[when("the author builds it, and the host loads it")]
fn the_author_builds_it(host: &mut Host) {
    let state = &mut host.evolving;
    let plugin = state.plugin.expect("a plugin");
    let target = match host.runtime {
        Runtime::Native => None,
        Runtime::Wasm => Some("wasm32-wasip2"),
        // There is no build.
        Runtime::Python => return state.connect(host.runtime),
    };
    match try_build(&plugin, target) {
        Ok(_) => state.connect(host.runtime),
        Err(error) => state.outcome = Some(Err(error)),
    }
}

#[then("the methods that the plugin has work")]
pub fn the_methods_work(host: &mut Host) {
    host.evolving.check(&["say", "name"]);
}

#[then(r#""whisper" says that it is not implemented"#)]
fn whisper_is_not_implemented(host: &mut Host) {
    let whisper = host.evolving.call("whisper");
    assert!(
        matches!(whisper, Err(CallError::NotImplemented { .. })),
        "{whisper:?}"
    );
}

#[then(r#"each method of the plugin runs, and "whisper" is not implemented"#)]
fn each_method_runs(host: &mut Host) {
    the_methods_work(host);
    whisper_is_not_implemented(host);
}

#[then("only the second one is there")]
fn only_the_second(host: &mut Host) {
    let state = &host.evolving;
    let handle = state.handle.as_ref().expect("the plugin is loaded");
    let has: Vec<bool> = (0..3).map(|bit| handle.has_capability(bit)).collect();
    assert_eq!(has, [false, true, false]);
    // The calls agree.
    state.check(&["say", "two"]);
    for method in ["one", "three"] {
        let call = state.call(method);
        assert!(
            matches!(call, Err(CallError::NotImplemented { .. })),
            "{call:?}"
        );
    }
}

#[then("one of the two fails, and the error names the method")]
fn the_author_learns_of_it(host: &mut Host) {
    let error = host.evolving.refusal();
    assert!(error.contains("name"), "{error}");
    // Not another fault of the build.
    let missing = ["not all trait items implemented", "not registered"];
    assert!(missing.iter().any(|m| error.contains(m)), "{error}");
}

#[then("the host gets an error before any call")]
fn an_error_before_any_call(host: &mut Host) {
    host.evolving.refusal();
}

#[then("the error says that the interface is different")]
fn the_interface_is_different(host: &mut Host) {
    let error = host.evolving.refusal();
    assert!(error.to_lowercase().contains("interface"), "{error}");
}

#[then("the error names the method")]
fn the_error_names_the_method(host: &mut Host) {
    let error = host.evolving.refusal();
    assert!(
        error.contains("'whisper'") || error.contains("'name'"),
        "{error}"
    );
    assert!(error.contains("moved"), "{error}");
}
