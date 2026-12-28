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

//! The typed client refuses a native plugin that it cannot call safely
//! (FIDIUS-T-0243). The host sets nothing for it.
#![cfg(feature = "host")]
#![allow(dead_code)]

use fidius::{LoadError, PluginDescriptor, PluginHandle};
use std::mem::offset_of;

/// The interface that the plugins of this file have.
pub mod v1 {
    #[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
        fn city(&self) -> String;
    }

    pub struct Plain;
    #[fidius::plugin_impl(Speaker)]
    impl Speaker for Plain {
        fn say(&self) -> String {
            "say".into()
        }
        fn name(&self) -> String {
            "name".into()
        }
        fn city(&self) -> String {
            "city".into()
        }
    }

    pub struct Configured(String);
    #[fidius::plugin_impl(Speaker, config = String)]
    impl Speaker for Configured {
        fn say(&self) -> String {
            self.0.clone()
        }
        fn name(&self) -> String {
            "name".into()
        }
        fn city(&self) -> String {
            "city".into()
        }
    }
    impl Configured {
        fn configure(config: String) -> Self {
            Self(config)
        }
    }
}

/// `whisper` came at the end.
pub mod appended {
    #[fidius::plugin_interface(version = 2, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
        fn city(&self) -> String;
        #[optional(since = 2)]
        fn whisper(&self) -> String;
    }

    pub struct Whisperer;
    #[fidius::plugin_impl(Speaker)]
    impl Speaker for Whisperer {
        fn say(&self) -> String {
            "say".into()
        }
        fn name(&self) -> String {
            "name".into()
        }
        fn city(&self) -> String {
            "city".into()
        }
        fn whisper(&self) -> String {
            "whisper".into()
        }
    }
}

/// `whisper` came after `say`.
pub mod inserted {
    #[fidius::plugin_interface(version = 2, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        #[optional(since = 2)]
        fn whisper(&self) -> String;
        fn name(&self) -> String;
        fn city(&self) -> String;
    }
}

/// `whisper` at the end, with another signature.
pub mod changed {
    #[fidius::plugin_interface(version = 3, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
        fn city(&self) -> String;
        #[optional(since = 2)]
        fn whisper(&self, volume: u32) -> String;
    }
}

/// `say` and `name` changed places.
pub mod swapped {
    #[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn name(&self) -> String;
        fn say(&self) -> String;
        fn city(&self) -> String;
    }
}

/// A new required method.
pub mod required {
    #[fidius::plugin_interface(version = 2, buffer = PluginAllocated)]
    pub trait Speaker: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
        fn city(&self) -> String;
        fn age(&self) -> u32;
    }
}

/// The same methods, in an interface with another name.
pub mod other {
    #[fidius::plugin_interface(version = 1, buffer = PluginAllocated)]
    pub trait Eraser: Send + Sync {
        fn say(&self) -> String;
        fn name(&self) -> String;
        fn city(&self) -> String;
    }
}

fidius::fidius_plugin_registry!();

fn descriptor(plugin: &str) -> &'static PluginDescriptor {
    PluginHandle::find_in_process_descriptor(plugin).unwrap()
}

fn handle(plugin: &str) -> PluginHandle {
    PluginHandle::from_descriptor(descriptor(plugin)).unwrap()
}

fn configured() -> PluginHandle {
    PluginHandle::configure_in_process(descriptor("Configured"), &"hello").unwrap()
}

/// `plugin`, as fidius 0.6.1 built it: its descriptor ends before `method_ids`.
fn from_0_6_1(plugin: &str) -> PluginHandle {
    // SAFETY: the descriptor is plain data with pointers to statics.
    let mut old = unsafe { std::ptr::read(descriptor(plugin)) };
    old.descriptor_size = offset_of!(PluginDescriptor, method_ids) as u32;
    // What is after the end of an old descriptor is not a pointer.
    old.method_ids = 1 as *const u64;
    PluginHandle::from_descriptor(Box::leak(Box::new(old))).unwrap()
}

#[track_caller]
fn assert_moved<T>(result: Result<T, LoadError>, name: &str, at: usize) {
    match result.map(|_| ()) {
        Err(LoadError::MethodMoved { method, index, .. }) => {
            assert_eq!((method.as_str(), index), (name, at))
        }
        other => panic!("expected MethodMoved, got {other:?}"),
    }
}

#[test]
fn the_same_interface_is_accepted() {
    let client = v1::SpeakerClient::from_handle(handle("Plain")).unwrap();
    assert_eq!(client.say().unwrap(), "say");
    assert_eq!(client.name().unwrap(), "name");
    let client = v1::SpeakerClient::from_handle(configured()).unwrap();
    assert_eq!(client.say().unwrap(), "hello");
}

#[test]
fn another_interface_is_refused() {
    let error = other::EraserClient::from_handle(handle("Plain"))
        .err()
        .unwrap();
    assert!(matches!(error, LoadError::InterfaceNameMismatch { .. }));
    let text = error.to_string();
    assert!(
        text.contains("Speaker") && text.contains("Eraser"),
        "{text}"
    );
}

#[test]
fn a_change_of_the_required_methods_is_refused() {
    assert!(matches!(
        required::SpeakerClient::from_handle(handle("Plain")),
        Err(LoadError::InterfaceHashMismatch { .. })
    ));
}

#[test]
fn moved_methods_are_refused_and_named() {
    let result = swapped::SpeakerClient::from_handle(handle("Plain"));
    assert_moved(result, "name", 0);
    let result = inserted::SpeakerClient::from_handle(handle("Plain"));
    assert_moved(result, "whisper", 1);
    let result = swapped::SpeakerClient::from_handle(configured());
    assert_moved(result, "name", 0);
    let result = swapped::SpeakerClient::in_process("Plain");
    assert_moved(result, "name", 0);
}

#[test]
fn an_optional_method_with_another_signature_is_refused() {
    let result = changed::SpeakerClient::from_handle(handle("Whisperer"));
    assert_moved(result, "whisper", 3);
}

#[test]
fn an_optional_method_at_the_end_breaks_nothing() {
    // An old plugin in a new host.
    let client = appended::SpeakerClient::from_handle(handle("Plain")).unwrap();
    assert_eq!(client.city().unwrap(), "city");
    assert!(client.whisper().is_err());
    // A new plugin in an old host.
    let client = v1::SpeakerClient::from_handle(handle("Whisperer")).unwrap();
    assert_eq!(client.city().unwrap(), "city");
}

#[test]
fn a_host_that_calls_by_index_can_check() {
    let handle = handle("Plain");
    handle
        .check_interface(&v1::__fidius_Speaker::Speaker_LAYOUT)
        .unwrap();
    let result = handle.check_interface(&swapped::__fidius_Speaker::Speaker_LAYOUT);
    assert_moved(result, "name", 0);
}

/// Such a plugin does not say where its methods are, so only its name and its
/// hash are checked.
#[test]
fn a_plugin_from_0_6_1_still_loads() {
    let client = v1::SpeakerClient::from_handle(from_0_6_1("Plain")).unwrap();
    assert_eq!(client.name().unwrap(), "name");
    assert!(swapped::SpeakerClient::from_handle(from_0_6_1("Plain")).is_ok());
    assert!(other::EraserClient::from_handle(from_0_6_1("Plain")).is_err());
    assert!(required::SpeakerClient::from_handle(from_0_6_1("Plain")).is_err());
}
