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

//! A signed package that goes through `fidius package pack` still verifies, or
//! `pack` refuses it (FIDIUS-T-0223).

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

struct Fixture {
    tmp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let f = Self {
            tmp: TempDir::new().unwrap(),
        };
        fs::create_dir(f.pkg()).unwrap();
        f.cmd(&["keygen", "--out", &f.path("key")]).success();
        f
    }

    fn pkg(&self) -> PathBuf {
        self.tmp.path().join("pkg")
    }

    fn path(&self, name: &str) -> String {
        self.tmp.path().join(name).display().to_string()
    }

    fn cmd(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = vec![self.tmp.path().join("bin")];
        dirs.extend(std::env::split_paths(&path));
        Command::cargo_bin("fidius")
            .unwrap()
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .args(args)
            .assert()
    }

    fn sign(&self) {
        let (key, pkg) = (self.path("key.secret"), self.path("pkg"));
        self.cmd(&["package", "sign", "--key", &key, &pkg])
            .success();
    }

    fn pack(&self, extra: &[&str]) -> assert_cmd::assert::Assert {
        let (pkg, out) = (self.path("pkg"), self.path("out.fid"));
        let mut args = vec!["package", "pack", &pkg, "--output", &out];
        args.extend(extra);
        self.cmd(&args)
    }

    /// Unpack the archive and verify the signature of the result.
    fn unpack_and_verify(&self) -> PathBuf {
        let dest = self.path("unpacked");
        self.cmd(&["package", "unpack", &self.path("out.fid"), "--dest", &dest])
            .success();
        let dir = fs::read_dir(&dest).unwrap().next().unwrap().unwrap().path();
        let key = self.path("key.public");
        self.cmd(&["package", "verify", "--key", &key, dir.to_str().unwrap()])
            .success();
        dir
    }
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Python packages. A stand-in `python3` takes the place of pip, so the tests
/// need no network.
#[cfg(unix)]
mod python {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture(requirements: &str) -> Fixture {
        let f = Fixture::new();
        fs::write(
            f.pkg().join("package.toml"),
            "[package]\nname = \"greeter\"\nversion = \"1.0.0\"\ninterface = \"greeter\"\n\
             interface_version = 1\nruntime = \"python\"\n\n[metadata]\n\n\
             [python]\nentry_module = \"greeter\"\n",
        )
        .unwrap();
        fs::write(f.pkg().join("greeter.py"), "def greet(n):\n    return n\n").unwrap();
        fs::write(f.pkg().join("requirements.txt"), requirements).unwrap();
        // `python3 -m pip install -r <requirements> --target <dir> --quiet`
        fake_pip(
            &f,
            r#"mkdir -p "$7"; if grep -q '^[a-z]' "$5"; then echo 'x = 1' > "$7/dep.py"; fi"#,
        );
        f
    }

    fn fake_pip(f: &Fixture, body: &str) {
        let bin = f.tmp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let python = bin.join("python3");
        fs::write(&python, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_signed_package_that_needs_its_dependencies_is_refused() {
        let f = fixture("dep==1.0\n");
        f.sign();
        let before = files(&f.pkg());

        f.pack(&[])
            .failure()
            .stderr(predicate::str::contains("package.sig"))
            .stderr(predicate::str::contains("sign the package"));

        assert!(!Path::new(&f.path("out.fid")).exists());
        assert_eq!(files(&f.pkg()), before, "a refused pack changes nothing");
    }

    #[test]
    fn a_package_signed_after_its_dependencies_verifies() {
        let f = fixture("dep==1.0\n");
        // The first pack adds `vendor/`.
        f.pack(&[]).success();
        assert!(f.pkg().join("vendor/dep.py").exists());
        f.sign();
        f.pack(&[]).success();

        let dir = f.unpack_and_verify();
        assert!(dir.join("vendor/dep.py").exists());
    }

    #[test]
    fn a_signed_package_with_nothing_to_install_packs() {
        let f = fixture("# no dependencies\n");
        f.sign();
        f.pack(&[]).success();
        f.unpack_and_verify();
    }

    #[test]
    fn a_failed_install_leaves_no_partial_vendor() {
        let f = fixture("dep==1.0\n");
        fake_pip(&f, r#"mkdir -p "$7"; echo partial > "$7/dep.py"; exit 1"#);
        f.pack(&[])
            .failure()
            .stderr(predicate::str::contains("pip install failed"));
        assert_eq!(
            files(&f.pkg()),
            ["greeter.py", "package.toml", "requirements.txt"]
        );
    }
}

mod wasm {
    use super::*;

    /// `cd <package> && fidius package pack .` writes to the package itself.
    #[test]
    fn an_output_inside_the_package_is_refused() {
        let f = fixture();
        f.sign();
        let before = files(&f.pkg());

        Command::cargo_bin("fidius")
            .unwrap()
            .current_dir(f.pkg())
            .args(["package", "pack", "."])
            .assert()
            .failure()
            .stderr(predicate::str::contains("inside the package"));
        assert_eq!(files(&f.pkg()), before);

        // `target/` is not in the archive or the signature.
        let target = f.pkg().join("target");
        fs::create_dir(&target).unwrap();
        let (pkg, out) = (f.path("pkg"), target.join("out.fid"));
        f.cmd(&["package", "pack", &pkg, "--output", out.to_str().unwrap()])
            .success();
        fs::rename(out, f.path("out.fid")).unwrap();
        f.unpack_and_verify();
    }

    fn fixture() -> Fixture {
        let f = Fixture::new();
        fs::write(
            f.pkg().join("package.toml"),
            "[package]\nname = \"wp\"\nversion = \"0.1.0\"\ninterface = \"greeter\"\n\
             interface_version = 1\nruntime = \"wasm\"\n\n[metadata]\n\n\
             [wasm]\ncomponent = \"plugin.wasm\"\n",
        )
        .unwrap();
        // The smallest valid component: the header and nothing else.
        fs::write(f.pkg().join("plugin.wasm"), b"\0asm\x0d\x00\x01\x00").unwrap();
        // Bytes that do not compress. Without them, this small archive exceeds
        // the compression ratio that `unpack` allows.
        let mut state = 1u32;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .take(16 * 1024)
        .collect();
        fs::write(f.pkg().join("noise.bin"), noise).unwrap();
        f
    }

    #[test]
    fn precompile_of_a_signed_package_is_refused() {
        let f = fixture();
        f.sign();
        let manifest = fs::read(f.pkg().join("package.toml")).unwrap();

        f.pack(&["--precompile"])
            .failure()
            .stderr(predicate::str::contains("package.sig"))
            .stderr(predicate::str::contains("without --precompile"));

        assert!(!Path::new(&f.path("out.fid")).exists());
        assert!(!f.pkg().join("plugin.cwasm").exists());
        assert_eq!(fs::read(f.pkg().join("package.toml")).unwrap(), manifest);
    }

    #[test]
    fn a_signed_package_without_precompile_verifies() {
        let f = fixture();
        f.sign();
        f.pack(&[]).success();
        f.unpack_and_verify();
    }

    #[cfg(feature = "wasm")]
    #[test]
    fn a_package_signed_after_precompile_verifies() {
        let f = fixture();
        f.pack(&["--precompile"]).success();
        f.sign();
        f.pack(&[]).success();

        let dir = f.unpack_and_verify();
        assert!(dir.join("plugin.cwasm").exists());
    }
}
