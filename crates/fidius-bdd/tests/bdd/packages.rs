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

//! The steps of `packages.feature`. The author uses the command `fidius`, and the
//! host uses the library, as each one does.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cucumber::{given, then, when};
use ed25519_dalek::VerifyingKey;
use fidius_bdd::Runtime;
use fidius_host::package::{build_package, unpack_fid, verify_package};
use fidius_host::{PluginHandle, PluginHost};
use marked::MarkedClient;
use speaker::SpeakerClient;
use tempfile::TempDir;

use crate::driver::{
    cli, interface, load_from, package, put, python_module, python_package_with, repository, Plugin,
};
use crate::trust::{INTERFACE, INTRUDER, TRUSTED};
use crate::Host;

/// The author's folder, with the package, and the host's.
pub struct Work {
    tmp: TempDir,
    package: PathBuf,
}

#[derive(Default)]
pub struct State {
    work: Option<Work>,
    /// What the error of the pack or the unpack must say.
    advice: &'static str,
    /// What the package had before the pack.
    before: BTreeMap<PathBuf, Vec<u8>>,
    pack: Option<Output>,
    unpacked: Option<Result<PathBuf, String>>,
    plugin: Option<PluginHandle>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("pack", &self.pack)
            .field("unpacked", &self.unpacked)
            .finish_non_exhaustive()
    }
}

impl State {
    pub fn is_ready(&self) -> bool {
        self.work.is_some()
    }

    fn work(&self) -> &Work {
        self.work.as_ref().expect("a package")
    }
}

impl Work {
    /// The package of the plugin, as its author has it: with no dependencies yet.
    fn new(runtime: Runtime) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let author = tmp.path().join("author");
        std::fs::create_dir(&author).unwrap();
        let package = match runtime {
            Runtime::Native => source_package(&author),
            Runtime::Python => {
                let package = put(&TRUSTED, runtime, &author);
                // The SDK is a dependency.
                std::fs::remove_dir_all(package.join("vendor")).unwrap();
                std::fs::write(package.join("requirements.txt"), "fidius\n").unwrap();
                package
            }
            Runtime::Wasm => put(&TRUSTED, runtime, &author),
        };
        let work = Self { tmp, package };
        work.stand_in_for_pip();
        work.must(&["keygen", "--out", &work.path("key")]);
        work
    }

    fn path(&self, name: &str) -> String {
        self.tmp.path().join(name).display().to_string()
    }

    fn package(&self) -> &str {
        self.package.to_str().unwrap()
    }

    /// `python3 -m pip install -r FILE --target FOLDER --quiet` installs the SDK
    /// of this repository. The tests need no network.
    fn stand_in_for_pip(&self) {
        let bin = self.tmp.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let sdk = repository().join("python/fidius");
        let script = format!(
            "#!/bin/sh\nmkdir -p \"$7\" && cp -R '{}' \"$7/fidius\"\n",
            sdk.display()
        );
        let python = bin.join("python3");
        std::fs::write(&python, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// Run `fidius` in the author's folder.
    fn fidius(&self, args: &[&str]) -> Output {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut folders = vec![self.tmp.path().join("bin")];
        folders.extend(std::env::split_paths(&path));
        Command::new(cli())
            .args(args)
            .current_dir(self.tmp.path().join("author"))
            .env("PATH", std::env::join_paths(folders).unwrap())
            .output()
            .expect("run fidius")
    }

    fn must(&self, args: &[&str]) {
        let output = self.fidius(args);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "fidius {args:?}: {error}");
    }

    fn pack(&self, more: &[&str]) -> Output {
        let archive = self.path("plugin.fid");
        let mut args = vec!["package", "pack", self.package(), "--output", &archive];
        args.extend(more);
        self.fidius(&args)
    }

    fn sign(&self) {
        let key = self.path("key.secret");
        self.must(&["package", "sign", "--key", &key, self.package()]);
    }

    fn trusted(&self) -> VerifyingKey {
        let key = std::fs::read(self.path("key.public")).unwrap();
        VerifyingKey::from_bytes(&key.try_into().unwrap()).unwrap()
    }

    /// Each file of the package, with its content.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn add(folder: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    add(&path, files);
                } else {
                    let content = std::fs::read(&path).unwrap();
                    files.insert(path, content);
                }
            }
        }
        let mut files = BTreeMap::new();
        add(&self.package, &mut files);
        files
    }
}

/// A native plugin travels as source, and the host builds it.
fn source_package(author: &Path) -> PathBuf {
    let package = package(author, "trusted", "rust", "");
    let source = repository().join("tests/bdd").join(TRUSTED.krate);
    let manifest = std::fs::read_to_string(source.join("Cargo.toml")).unwrap();
    // The paths of the dependencies must work from another folder.
    let crates = format!("{}/crates", repository().display());
    let manifest = manifest.replace("../../../crates", &crates);
    std::fs::write(package.join("Cargo.toml"), manifest + "\n[workspace]\n").unwrap();
    std::fs::create_dir(package.join("src")).unwrap();
    std::fs::copy(source.join("src/lib.rs"), package.join("src/lib.rs")).unwrap();
    package
}

#[given("an author who prepares, signs and packs a plugin on every runtime")]
fn an_author(host: &mut Host) {
    let work = Work::new(host.runtime);
    // The first pack adds what the package needs. Its archive is not used.
    let archive = work.path("unsigned.fid");
    work.must(&["package", "pack", work.package(), "--output", &archive]);
    work.sign();
    let pack = work.pack(&[]);
    assert!(pack.status.success(), "{pack:?}");
    host.packages.work = Some(work);
}

#[when("a host unpacks it")]
fn a_host_unpacks_it(host: &mut Host) {
    let work = host.packages.work();
    let archive = PathBuf::from(work.path("plugin.fid"));
    let package = unpack_fid(&archive, Path::new(&work.path("host"))).unwrap();
    host.packages.unpacked = Some(Ok(package));
}

#[then("the signature is valid")]
fn the_signature_is_valid(host: &mut Host) {
    let Some(Ok(package)) = &host.packages.unpacked else {
        panic!("not unpacked");
    };
    verify_package(package, &[host.packages.work().trusted()]).unwrap();
}

#[then("the plugin works")]
fn the_plugin_works(host: &mut Host) {
    let work = host.packages.work();
    let Some(Ok(package)) = &host.packages.unpacked else {
        panic!("not unpacked");
    };
    let handle = if host.runtime == Runtime::Native {
        let library = build_package(package, false).unwrap();
        let host = PluginHost::builder().search_path(library.parent().unwrap());
        load_from(host, &TRUSTED, INTERFACE, Runtime::Native)
    } else {
        let strict = PluginHost::builder()
            .search_path(work.path("host"))
            .require_signature(true)
            .trusted_keys(&[work.trusted()]);
        load_from(strict, &TRUSTED, INTERFACE, host.runtime)
    };
    let client = MarkedClient::from_handle(handle.unwrap()).unwrap();
    assert_eq!(client.who().unwrap(), "trusted");
}

#[given(regex = r"^a signed package that (.+)$")]
fn a_signed_package_that(host: &mut Host, change: String) {
    let runtime = match change.as_str() {
        "does not have its Python dependencies yet" => Runtime::Python,
        "is packed with precompile" => Runtime::Wasm,
        "is packed into its own folder" => Runtime::Wasm,
        other => panic!("no such change: {other:?}"),
    };
    let work = Work::new(runtime);
    work.sign();
    host.packages.before = work.files();
    host.packages.advice = match change.as_str() {
        "does not have its Python dependencies yet" => "sign the package and pack again.",
        "is packed with precompile" => "pack again without --precompile",
        _ => "choose an output outside",
    };
    host.packages.pack = Some(match change.as_str() {
        "is packed with precompile" => work.pack(&["--precompile"]),
        "is packed into its own folder" => {
            let inside = work.package.join("plugin.fid").display().to_string();
            work.fidius(&["package", "pack", work.package(), "--output", &inside])
        }
        _ => work.pack(&[]),
    });
    host.packages.work = Some(work);
}

#[when("the author packs it")]
fn the_author_packs_it(host: &mut Host) {
    assert!(host.packages.pack.is_some(), "not packed");
}

#[then("the pack fails and says what to do")]
fn the_pack_fails(host: &mut Host) {
    let pack = host.packages.pack.as_ref().expect("the author packed it");
    let error = String::from_utf8_lossy(&pack.stderr);
    assert!(!pack.status.success(), "the pack did not fail");
    let advice = host.packages.advice.trim_end_matches('.');
    assert!(!advice.is_empty() && error.contains(advice), "{error}");
}

#[then("the package did not change")]
fn the_package_did_not_change(host: &mut Host) {
    assert!(!host.packages.before.is_empty());
    let after = host.packages.work().files();
    let names = |files: &BTreeMap<PathBuf, Vec<u8>>| files.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(&host.packages.before), names(&after));
    assert!(host.packages.before == after, "the content changed");
}

/// A `tar.bz2` with a good manifest, and then the hostile entry.
fn hostile_archive(attack: &str, outside: &Path) -> Vec<u8> {
    let encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    let mut tar = tar::Builder::new(encoder);
    let mut add = |name: &str, kind: tar::EntryType, content: &[u8]| {
        let mut header = tar::Header::new_ustar();
        // The name goes in as it is: `set_path` refuses a hostile one.
        header.as_ustar_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(0o644);
        header.set_size(content.len() as u64);
        if kind.is_symlink() {
            header.set_link_name("/etc/hosts").unwrap();
        }
        header.set_cksum();
        tar.append(&header, content).unwrap();
    };
    let file = tar::EntryType::Regular;
    let manifest = "[package]\nname = \"evil\"\nversion = \"1.0.0\"\ninterface = \"evil\"\n\
                    interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\n\n\
                    [wasm]\ncomponent = \"plugin.wasm\"\n";
    add("evil-1.0.0/package.toml", file, manifest.as_bytes());
    match attack {
        "has a path that leaves the folder" => add("evil-1.0.0/../../escaped", file, b"x"),
        "has an absolute path" => add(outside.join("escaped").to_str().unwrap(), file, b"x"),
        "has a link" => add("evil-1.0.0/link", tar::EntryType::Symlink, b""),
        "grows to more than the size limit" => add("evil-1.0.0/big", file, &vec![0; 20_000_000]),
        "is good" => add("evil-1.0.0/plugin.wasm", file, b"x"),
        other => panic!("no such attack: {other:?}"),
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[when(regex = r"^a host unpacks an archive that (.+)$")]
fn a_host_unpacks_a_hostile_archive(host: &mut Host, attack: String) {
    // An absolute path in a tar entry has at most 100 bytes: a short folder.
    let tmp = tempfile::Builder::new()
        .prefix("bdd")
        .tempdir_in(if cfg!(unix) { "/tmp" } else { "." })
        .unwrap();
    // The archive of this test is good without the attack.
    let good = tmp.path().join("good.fid");
    std::fs::write(&good, hostile_archive("is good", tmp.path())).unwrap();
    unpack_fid(&good, tempfile::tempdir().unwrap().path()).unwrap();
    std::fs::remove_file(good).unwrap();

    let archive = tmp.path().join("evil.fid");
    std::fs::write(&archive, hostile_archive(&attack, tmp.path())).unwrap();
    let target = tmp.path().join("a/b/target");
    std::fs::create_dir_all(&target).unwrap();
    let result = unpack_fid(&archive, &target).map_err(|e| e.to_string());
    host.packages.unpacked = Some(result);
    host.packages.advice = match attack.as_str() {
        "has a path that leaves the folder" => "..",
        "has an absolute path" => "absolute path",
        "has a link" => "symlink",
        _ => "exceeds limit",
    };
    host.packages.work = Some(Work {
        tmp,
        package: target,
    });
}

#[then("the unpack fails")]
fn the_unpack_fails(host: &mut Host) {
    match host.packages.unpacked.as_ref().expect("the host tried") {
        Ok(_) => panic!("the host accepted the archive"),
        Err(error) => assert!(error.contains(host.packages.advice), "{error}"),
    }
}

#[then("nothing was written outside the target folder")]
fn nothing_outside(host: &mut Host) {
    let names = |folder: PathBuf| {
        let entries = std::fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let root = host.packages.work().tmp.path().to_path_buf();
    assert_eq!(names(root.clone()), ["a", "evil.fid"]);
    assert_eq!(names(root.join("a")), ["b"]);
    assert_eq!(names(root.join("a/b")), ["target"]);
}

#[then("nothing is left in the target folder")]
fn nothing_is_left(host: &mut Host) {
    let left = std::fs::read_dir(&host.packages.work().package).unwrap();
    assert_eq!(left.count(), 0);
}

#[given("a Python stub that the CLI made from the interface")]
fn a_stub(host: &mut Host) {
    let work = Work::new(Runtime::Python);
    let source = repository().join("tests/bdd/speaker/src/lib.rs");
    let stub = python_module(&work.package);
    let (source, stub) = (source.to_str().unwrap(), stub.to_str().unwrap());
    let trait_name = ["--trait-name", "Speaker"];
    work.must(
        &[
            &["python-stub", "--interface", source, "--out", stub],
            &trait_name[..],
        ]
        .concat(),
    );
    let archive = work.path("plugin.fid");
    work.must(&["package", "pack", work.package(), "--output", &archive]);
    host.packages.work = Some(work);
}

/// Each method that takes a value gives it back, and `name` gives a name.
#[when("the author fills in the methods")]
fn the_author_fills_in_the_methods(host: &mut Host) {
    let module = python_module(&host.packages.work().package);
    let mut code = String::new();
    let mut value = String::new();
    for line in std::fs::read_to_string(&module).unwrap().lines() {
        if let Some(def) = line.strip_prefix("def ") {
            let argument = def.split(['(', ':', ')']).nth(1).unwrap_or_default();
            value = match argument.trim() {
                "" => "\"speaker\"".to_string(),
                argument => argument.to_string(),
            };
        }
        code += &line.replace("raise NotImplementedError", &format!("return {value}"));
        code.push('\n');
    }
    std::fs::write(&module, code).unwrap();
}

pub fn the_host_loads_it(host: &mut Host) {
    let author = PluginHost::builder().search_path(host.packages.work().path("author"));
    let interface = interface!(
        speaker::__fidius_Speaker,
        Speaker_PYTHON_DESCRIPTOR,
        Speaker_WASM_DESCRIPTOR
    );
    let plugin = Plugin {
        krate: "speaker",
        ..TRUSTED
    };
    host.packages.plugin = Some(load_from(author, &plugin, interface, host.runtime).unwrap());
}

#[then("the host loads the plugin")]
fn the_host_loads_the_plugin(host: &mut Host) {
    the_host_loads_it(host);
    let client = SpeakerClient::from_handle(host.packages.plugin.take().unwrap()).unwrap();
    assert_eq!(client.name().unwrap(), "speaker");
    assert_eq!(client.echo_text(&"text".to_string()).unwrap(), "text");
    let map = std::collections::HashMap::from([("key".to_string(), 1)]);
    assert_eq!(client.echo_map(&map).unwrap(), map);
}

/// The two packages of the scenario, in their own folders.
#[given("two packages whose modules have the same name")]
fn two_packages(host: &mut Host) {
    let tmp = tempfile::tempdir().unwrap();
    for (folder, plugin) in [("first", &TRUSTED), ("second", &INTRUDER)] {
        std::fs::create_dir(tmp.path().join(folder)).unwrap();
        python_package_with(plugin, &tmp.path().join(folder), "same_name");
    }
    let package = tmp.path().to_path_buf();
    host.packages.work = Some(Work { tmp, package });
}

#[when("the host loads both")]
fn the_host_loads_both(host: &mut Host) {
    let work = host.packages.work();
    let load = |folder: &str, plugin: &Plugin| {
        let host = PluginHost::builder().search_path(work.path(folder));
        load_from(host, plugin, INTERFACE, Runtime::Python)
    };
    let first = load("first", &TRUSTED).unwrap();
    let second = load("second", &INTRUDER);
    host.packages.plugin = Some(first);
    host.packages.unpacked = Some(match second {
        Ok(_) => Ok(PathBuf::new()),
        Err(error) => Err(error.to_string()),
    });
}

#[then("the host refuses the second one, and the error names the module")]
fn the_host_refuses_the_second(host: &mut Host) {
    match host.packages.unpacked.as_ref().expect("the host tried") {
        Err(error) => assert!(error.contains("same_name"), "{error}"),
        Ok(_) => panic!("the host accepted the second one"),
    }
}

#[then("the first one works")]
fn the_first_one_works(host: &mut Host) {
    let client = MarkedClient::from_handle(host.packages.plugin.take().unwrap()).unwrap();
    assert_eq!(client.who().unwrap(), "trusted");
}
