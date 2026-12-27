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
//! Optional methods of Python plugins through the generated typed client
//! (FIDIUS-T-0227): a plugin that has one can be called, and a plugin that
//! does not have one still loads and gives `NotImplemented`.
//!
//! Runs only with `--features python`.

#![cfg(feature = "python")]

use std::path::Path;

use fidius_host::{CallError, LoadError, PluginHandle, PluginHost};
use test_plugin_smoke::__fidius_Speaker::{Speaker_INTERFACE_HASH, Speaker_PYTHON_DESCRIPTOR};
use test_plugin_smoke::SpeakerClient;

const REQUIRED: &str = "
def say(text):
    return text

def name():
    return 'py-speaker'
";
const WHISPER: &str = "
def whisper(text):
    return text.lower()
";
const REPEAT: &str = "
def repeat(text, times):
    return text * times
";

/// Load a Python `Speaker` whose module body is `body`. Each test gives its
/// own `module` name: the interpreter's module cache is shared by the process.
fn load(root: &Path, module: &str, body: &str) -> Result<PluginHandle, LoadError> {
    let dir = root.join(module);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("package.toml"),
        format!(
            "[package]\nname = \"{module}\"\nversion = \"0.1.0\"\ninterface = \"speaker\"\n\
             interface_version = 1\nruntime = \"python\"\n\n[metadata]\n\n\
             [python]\nentry_module = \"{module}\"\n"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join(format!("{module}.py")),
        format!("__interface_hash__ = {Speaker_INTERFACE_HASH}\n{body}"),
    )
    .unwrap();
    PluginHost::builder()
        .search_path(root)
        .build()
        .unwrap()
        .load_python(module, &Speaker_PYTHON_DESCRIPTOR)
}

fn text(s: &str) -> String {
    s.to_string()
}

#[test]
fn a_plugin_with_the_optional_methods_can_be_called() {
    let tmp = tempfile::TempDir::new().unwrap();
    let body = format!("{REQUIRED}{WHISPER}{REPEAT}");
    let client =
        SpeakerClient::from_handle(load(tmp.path(), "speaker_all", &body).unwrap()).unwrap();

    assert_eq!(client.handle().info().capabilities, 0b11);
    assert_eq!(client.whisper(&text("Hey")).unwrap(), "hey");
    assert_eq!(client.repeat(&text("ab"), &3).unwrap(), "ababab");
    assert_eq!(client.name().unwrap(), "py-speaker");
}

#[test]
fn a_plugin_without_the_optional_methods_loads() {
    let tmp = tempfile::TempDir::new().unwrap();
    let client = SpeakerClient::from_handle(
        load(tmp.path(), "speaker_v1", REQUIRED).expect("a plugin from before the methods loads"),
    )
    .unwrap();

    assert_eq!(client.handle().info().capabilities, 0);
    assert_eq!(client.say(&text("Hey")).unwrap(), "Hey");
    assert!(matches!(
        client.whisper(&text("Hey")),
        Err(CallError::NotImplemented { bit: 0 })
    ));
    // A call by index, with no check of the capability, is a clean error too.
    let raw: Result<String, _> = client.handle().call_method(3, &("a", 1));
    assert!(matches!(raw, Err(CallError::NotImplemented { bit: 1 })));
}

#[test]
fn each_optional_method_has_its_own_bit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let body = format!("{REQUIRED}{REPEAT}");
    let client =
        SpeakerClient::from_handle(load(tmp.path(), "speaker_repeat", &body).unwrap()).unwrap();

    assert_eq!(client.handle().info().capabilities, 0b10);
    assert_eq!(client.repeat(&text("ab"), &2).unwrap(), "abab");
    assert!(matches!(
        client.whisper(&text("Hey")),
        Err(CallError::NotImplemented { bit: 0 })
    ));
}

#[test]
fn a_configured_plugin_reports_the_methods_of_its_instance() {
    let tmp = tempfile::TempDir::new().unwrap();
    let body = "
class Speaker:
    def __init__(self, suffix):
        self.suffix = suffix
    def say(self, text):
        return text + self.suffix
    def name(self):
        return 'configured'
    def whisper(self, text):
        return text.lower() + self.suffix

def __fidius_configure__(config):
    return Speaker(config)
";
    // The first load writes the package and fails: `say` is on the instance.
    assert!(load(tmp.path(), "speaker_conf", body).is_err());
    let handle = PluginHost::builder()
        .search_path(tmp.path())
        .build()
        .unwrap()
        .load_python_configured("speaker_conf", &Speaker_PYTHON_DESCRIPTOR, &"!")
        .unwrap();
    let client = SpeakerClient::from_handle(handle).unwrap();

    assert_eq!(client.handle().info().capabilities, 0b01);
    assert_eq!(client.whisper(&text("Hey")).unwrap(), "hey!");
}

#[test]
fn a_plugin_without_a_required_method_does_not_load() {
    let tmp = tempfile::TempDir::new().unwrap();
    let body = format!("def say(text):\n    return text\n{WHISPER}{REPEAT}");
    let Err(err) = load(tmp.path(), "speaker_broken", &body) else {
        panic!("a plugin without `name` must not load");
    };
    assert!(err.to_string().contains("name"), "got: {err}");
}

#[cfg(feature = "async")]
#[tokio::test]
async fn the_async_client_calls_optional_methods() {
    let tmp = tempfile::TempDir::new().unwrap();
    let body = format!("{REQUIRED}{WHISPER}");
    let client =
        SpeakerClient::from_handle(load(tmp.path(), "speaker_async", &body).unwrap()).unwrap();

    assert_eq!(client.whisper_async(&text("Hey")).await.unwrap(), "hey");
    assert!(matches!(
        client.repeat_async(&text("a"), &1).await,
        Err(CallError::NotImplemented { bit: 1 })
    ));
}
