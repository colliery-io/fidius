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

//! The steps of `trust.feature`. The plugins are in `tests/bdd/marked`: they
//! leave a mark when any of their code runs.

use std::path::{Path, PathBuf};

use cucumber::{given, then, when};
use ed25519_dalek::{Signer, SigningKey};
use fidius_bdd::Runtime;
use fidius_host::{LoadError, PluginHandle, PluginHost, PluginHostBuilder};
use fidius_test::fixture_keypair_with_seed;
use marked::MarkedClient;
use tempfile::TempDir;

use crate::driver::{interface, load_from, put, python_module, Interface, Plugin};
use crate::Host;

pub static TRUSTED: Plugin = Plugin {
    krate: "marked",
    feature: Some("trusted"),
    native: "MarkedPlugin",
    hash: marked::__fidius_Marked::Marked_INTERFACE_HASH,
};
pub static INTRUDER: Plugin = Plugin {
    feature: Some("intruder"),
    ..TRUSTED
};
pub static INTERFACE: Interface = interface!(
    marked::__fidius_Marked,
    Marked_PYTHON_DESCRIPTOR,
    Marked_WASM_DESCRIPTOR
);

/// The seeds of the key that the host trusts, and of another one.
const TRUSTED_KEY: u8 = 1;
const OTHER_KEY: u8 = 2;

#[derive(Default)]
pub struct State {
    /// Whether the host requires a signature.
    strict: bool,
    plugins: Option<TempDir>,
    /// The plugins in the folder that have no signature.
    unsigned: Vec<PathBuf>,
    result: Option<Result<PluginHandle, LoadError>>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let error = self.result.as_ref().and_then(|r| r.as_ref().err());
        f.debug_struct("State")
            .field("error", &error)
            .finish_non_exhaustive()
    }
}

impl State {
    pub fn is_ready(&self) -> bool {
        self.plugins.is_some()
    }

    /// An empty folder for plugins, and no mark.
    fn start(&mut self) -> PathBuf {
        for mark in std::fs::read_dir(marks()).unwrap() {
            std::fs::remove_file(mark.unwrap().path()).unwrap();
        }
        let plugins = self.plugins.insert(tempfile::tempdir().unwrap());
        plugins.path().to_path_buf()
    }

    fn host(&self) -> PluginHostBuilder {
        let folder = self.plugins.as_ref().expect("a folder of plugins");
        let host = PluginHost::builder().search_path(folder.path());
        if self.strict {
            let (_, trusted) = fixture_keypair_with_seed(TRUSTED_KEY);
            host.require_signature(true).trusted_keys(&[trusted])
        } else {
            host
        }
    }

    fn load(&mut self, plugin: &Plugin, runtime: Runtime) {
        self.result = Some(load_from(self.host(), plugin, INTERFACE, runtime));
    }

    fn error(&self) -> &LoadError {
        match self.result.as_ref().expect("the host loaded a plugin") {
            Err(error) => error,
            Ok(_) => panic!("the host accepted the plugin"),
        }
    }

    /// Call the plugin. It must be the trusted one.
    fn check_works(&mut self) {
        let handle = self.result.take().expect("the host loaded a plugin");
        let client = MarkedClient::from_handle(handle.unwrap()).unwrap();
        assert_eq!(client.who().unwrap(), "trusted");
    }
}

/// The folder for the marks. It is one for the whole run: Python reads the
/// environment once, when it starts.
fn marks() -> PathBuf {
    std::env::var_os("FIDIUS_BDD_MARKS")
        .expect("main sets it")
        .into()
}

fn has_mark(plugin: &Plugin) -> bool {
    marks().join(plugin.name()).exists()
}

/// Sign a library or a package, as `fidius sign` and `fidius package sign` do.
fn sign(plugin: &Path, seed: u8) {
    let (key, _): (SigningKey, _) = fixture_keypair_with_seed(seed);
    if plugin.is_dir() {
        let digest = fidius_core::package::package_digest(plugin).unwrap();
        let signature = key.sign(&digest).to_bytes();
        std::fs::write(plugin.join("package.sig"), signature).unwrap();
    } else {
        fidius_test::sign_dylib(plugin, &key).unwrap();
    }
}

/// Change one byte of the code of the plugin.
fn change(plugin: &Path, runtime: Runtime) {
    let file = match runtime {
        Runtime::Native => plugin.to_path_buf(),
        Runtime::Python => python_module(plugin),
        Runtime::Wasm => plugin.join("plugin.wasm"),
    };
    let mut code = std::fs::read(&file).unwrap();
    code.push(b'\n');
    std::fs::write(&file, code).unwrap();
}

#[given("a host that requires signatures and trusts one key")]
fn a_strict_host(host: &mut Host) {
    host.trust.strict = true;
}

#[given(
    regex = r"^a plugin on every runtime that (has no signature|is signed with another key|was changed after it was signed)$"
)]
fn a_plugin_with_a_fault(host: &mut Host, fault: String) {
    let plugin = put(&TRUSTED, host.runtime, &host.trust.start());
    match fault.as_str() {
        "has no signature" => {}
        "is signed with another key" => sign(&plugin, OTHER_KEY),
        "was changed after it was signed" => {
            sign(&plugin, TRUSTED_KEY);
            change(&plugin, host.runtime);
        }
        other => panic!("no such fault: {other:?}"),
    }
}

#[given("a signed package with one more file")]
fn a_package_with_one_more_file(host: &mut Host) {
    let plugin = put(&TRUSTED, host.runtime, &host.trust.start());
    sign(&plugin, TRUSTED_KEY);
    std::fs::write(plugin.join("more.txt"), "more").unwrap();
}

#[given("a folder with a signed plugin and an unsigned plugin")]
fn a_mixed_folder(host: &mut Host) {
    let folder = host.trust.start();
    // The two libraries have the same file name.
    let (first, second) = match host.runtime {
        Runtime::Native => (folder.join("a"), folder.join("b")),
        _ => (folder.clone(), folder.clone()),
    };
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let mut unsigned = put(&INTRUDER, host.runtime, &first);
    let mut signed = put(&TRUSTED, host.runtime, &second);
    if host.runtime == Runtime::Native {
        unsigned = rename(&unsigned, &folder, "a_unsigned");
        signed = rename(&signed, &folder, "b_signed");
    }
    sign(&signed, TRUSTED_KEY);
    host.trust.unsigned = vec![unsigned];
}

#[given("a folder where no plugin is signed")]
fn an_unsigned_folder(host: &mut Host) {
    let folder = host.trust.start();
    let plugin = put(&TRUSTED, host.runtime, &folder);
    host.trust.unsigned = match host.runtime {
        // The host looks for a native plugin in each library.
        Runtime::Native => {
            let copy = folder
                .join("copy")
                .with_extension(plugin.extension().unwrap());
            std::fs::copy(&plugin, &copy).unwrap();
            vec![plugin, copy]
        }
        _ => vec![plugin],
    };
}

/// Move a library to `folder/<name>.<extension>`.
fn rename(library: &Path, folder: &Path, name: &str) -> PathBuf {
    let to = folder
        .join(name)
        .with_extension(library.extension().unwrap());
    std::fs::rename(library, &to).unwrap();
    to
}

#[given("a host with no signature setting")]
fn a_default_host(host: &mut Host) {
    host.trust.strict = false;
    put(&TRUSTED, host.runtime, &host.trust.start());
}

#[when("the host loads the signed plugin")]
#[when("the host loads a plugin by name")]
pub fn the_host_loads_it(host: &mut Host) {
    host.trust.load(&TRUSTED, host.runtime);
}

#[then("the host refuses it and says why")]
fn the_host_refuses_it(host: &mut Host) {
    let error = host.trust.error();
    assert!(error.to_string().contains("signature"), "{error}");
}

#[then("no code of the plugin ran")]
fn no_code_ran(host: &mut Host) {
    assert!(!has_mark(&TRUSTED));
    if host.runtime == Runtime::Wasm {
        // A component cannot leave a mark, because it runs in a sandbox. So put
        // something there that is not a component: the host must not find out.
        let folder = host.trust.plugins.as_ref().unwrap().path();
        std::fs::write(folder.join("trusted/plugin.wasm"), "no component").unwrap();
        the_host_loads_it(host);
        the_host_refuses_it(host);
        host.trust.strict = false;
        the_host_loads_it(host);
        let error = host.trust.error().to_string();
        assert!(!error.contains("signature"), "{error}");
    }
}

#[then("it works")]
fn it_works(host: &mut Host) {
    host.trust.check_works();
    // The mark works too, so that a missing one means something.
    if host.runtime != Runtime::Wasm {
        assert!(has_mark(&TRUSTED), "the plugin left no mark");
    }
}

#[then("no code of the unsigned one ran")]
fn no_code_of_the_intruder_ran(_: &mut Host) {
    assert!(!has_mark(&INTRUDER));
}

#[then("the error names each plugin that it skipped, and the reason")]
fn the_error_names_each_plugin(host: &mut Host) {
    let error = host.trust.error().to_string();
    assert!(!host.trust.unsigned.is_empty());
    for plugin in &host.trust.unsigned {
        assert!(error.contains(plugin.to_str().unwrap()), "{error}");
    }
    assert!(error.contains("signature"), "{error}");
}

#[then("an unsigned plugin loads")]
fn an_unsigned_plugin_loads(host: &mut Host) {
    host.trust.load(&TRUSTED, host.runtime);
    host.trust.check_works();
}
