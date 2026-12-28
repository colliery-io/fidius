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

//! A native plugin built against an interface can leave out its optional
//! methods (FIDIUS-T-0240): it builds, loads, and gives `NotImplemented`.

use fidius_host::{CallError, LoadError, PluginHandle, PluginHost};
use fidius_test::dylib_fixture;
use test_plugin_smoke::{CalculatorClient, SpeakerClient};

/// The interface of `LoudSpeaker`, with `name` moved to the front.
mod moved {
    #[fidius_macro::plugin_interface(version = 2, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait Speaker: Send + Sync {
        fn name(&self) -> String;
        fn say(&self, text: String) -> String;
        #[optional(since = 2)]
        fn whisper(&self, text: String) -> String;
        #[optional(since = 2)]
        fn repeat(&self, text: String, times: u32) -> String;
    }
}

/// `LoudSpeaker` has `say`, `name` and `repeat`, and not `whisper`.
fn loud_speaker() -> SpeakerClient {
    SpeakerClient::from_handle(loud_speaker_handle()).unwrap()
}

fn loud_speaker_handle() -> PluginHandle {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/test-plugin-smoke");
    let fixture = dylib_fixture(source).build();
    let host = PluginHost::builder()
        .search_path(fixture.dir())
        .build()
        .unwrap();
    let plugin = host.load("LoudSpeaker").unwrap();
    PluginHandle::from_loaded(plugin).unwrap()
}

/// A built library says which method is in each slot (FIDIUS-T-0243).
#[test]
fn a_built_library_of_another_interface_is_refused() {
    let handle = loud_speaker_handle();
    let moved = handle.check_interface(&moved::__fidius_Speaker::Speaker_LAYOUT);
    assert!(
        matches!(&moved, Err(LoadError::MethodMoved { method, index: 0, .. }) if method == "name"),
        "{moved:?}"
    );
    assert!(matches!(
        CalculatorClient::from_handle(handle),
        Err(LoadError::InterfaceNameMismatch { .. })
    ));
}

fn text(s: &str) -> String {
    s.to_string()
}

#[test]
fn a_native_plugin_can_leave_out_an_optional_method() {
    let client = loud_speaker();
    assert_eq!(client.handle().info().capabilities, 0b10);
    assert!(matches!(
        client.whisper(&text("Hey")),
        Err(CallError::NotImplemented { bit: 0 })
    ));
    // By index, with no check of the capability: the empty slot is an error too.
    let raw: Result<String, _> = client.handle().call_method(1, &("Hey",));
    assert!(
        matches!(raw, Err(CallError::NotImplemented { .. })),
        "{raw:?}"
    );
}

/// The methods around the one that is not there keep their place.
#[test]
fn the_other_methods_of_the_plugin_work() {
    let client = loud_speaker();
    assert_eq!(client.say(&text("Hey")).unwrap(), "HEY");
    assert_eq!(client.name().unwrap(), "loud-speaker");
    assert_eq!(client.repeat(&text("ab"), &2).unwrap(), "abab");
}

#[cfg(feature = "async")]
#[tokio::test]
async fn the_async_client_agrees() {
    let client = loud_speaker();
    assert_eq!(client.repeat_async(&text("ab"), &2).await.unwrap(), "abab");
    assert!(matches!(
        client.whisper_async(&text("Hey")).await,
        Err(CallError::NotImplemented { bit: 0 })
    ));
}
