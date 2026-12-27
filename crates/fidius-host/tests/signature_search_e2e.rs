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

//! With signatures required, a library that does not verify does not stop the
//! search for a plugin in another library (FIDIUS-T-0224).

use std::path::{Path, PathBuf};

use ed25519_dalek::{SigningKey, VerifyingKey};
use fidius_host::{LoadError, PluginHost};
use fidius_test::{dylib_fixture, fixture_keypair_with_seed, sign_dylib};
use tempfile::TempDir;

/// The built smoke plugin library.
fn smoke() -> &'static Path {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let source =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-smoke");
        dylib_fixture(source).build().dylib_path().to_path_buf()
    })
}

/// Copy the smoke library to `dir/<name>.<ext>`, signed with `key` if given.
fn place(dir: &Path, name: &str, key: Option<&SigningKey>) -> PathBuf {
    let path = dir.join(name).with_extension(smoke().extension().unwrap());
    std::fs::copy(smoke(), &path).unwrap();
    if let Some(key) = key {
        sign_dylib(&path, key).unwrap();
    }
    path
}

fn host(dirs: &[&Path], key: VerifyingKey) -> PluginHost {
    let mut builder = PluginHost::builder()
        .require_signature(true)
        .trusted_keys(&[key]);
    for dir in dirs {
        builder = builder.search_path(*dir);
    }
    builder.build().unwrap()
}

#[test]
fn an_unverified_library_does_not_stop_the_search() {
    let (sk, pk) = fixture_keypair_with_seed(21);
    let (other, _) = fixture_keypair_with_seed(22);
    let (good, bad) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let signed = place(good.path(), "signed", Some(&sk));
    // Both have the plugin too: the host must not take it from them.
    place(bad.path(), "unsigned", None);
    place(bad.path(), "other_key", Some(&other));

    // The order of the search paths is fixed; the order in a folder is not.
    for dirs in [[good.path(), bad.path()], [bad.path(), good.path()]] {
        let loaded = host(&dirs, pk).load("BasicCalculator").unwrap();
        let library = format!("{:?}", loaded.library);
        assert!(
            library.contains(signed.to_str().unwrap()),
            "loaded from {library}"
        );
    }
}

#[test]
fn a_signed_plugin_loads_beside_unsigned_libraries() {
    let (sk, pk) = fixture_keypair_with_seed(23);
    let dir = TempDir::new().unwrap();
    for name in ["a", "b", "y", "z"] {
        place(dir.path(), name, None);
    }
    place(dir.path(), "m", Some(&sk));

    host(&[dir.path()], pk).load("BasicCalculator").unwrap();
}

#[test]
fn the_error_names_each_skipped_library() {
    let (_, pk) = fixture_keypair_with_seed(24);
    let (other, _) = fixture_keypair_with_seed(25);
    let dir = TempDir::new().unwrap();
    let unsigned = place(dir.path(), "unsigned", None);
    let other_key = place(dir.path(), "other_key", Some(&other));

    let err = host(&[dir.path()], pk).load("BasicCalculator").unwrap_err();
    let message = err.to_string();
    let LoadError::PluginNotVerified { name, skipped } = err else {
        panic!("expected PluginNotVerified, got {err:?}");
    };
    assert_eq!(name, "BasicCalculator");
    assert_eq!(skipped.len(), 2);
    assert!(skipped.iter().any(
        |e| matches!(e, LoadError::SignatureRequired { path } if Path::new(path) == unsigned)
    ));
    assert!(skipped.iter().any(
        |e| matches!(e, LoadError::SignatureInvalid { path } if Path::new(path) == other_key)
    ));
    for path in [unsigned, other_key] {
        assert!(message.contains(path.to_str().unwrap()), "got: {message}");
    }
}

#[test]
fn a_wrong_name_with_nothing_skipped_is_not_found() {
    let (sk, pk) = fixture_keypair_with_seed(26);
    let dir = TempDir::new().unwrap();
    place(dir.path(), "signed", Some(&sk));

    let err = host(&[dir.path()], pk).load("NoSuchPlugin").unwrap_err();
    assert!(matches!(err, LoadError::PluginNotFound { .. }), "{err:?}");
}

#[test]
fn an_unreadable_signature_is_skipped_and_named() {
    let (sk, pk) = fixture_keypair_with_seed(27);
    let (good, bad) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let library = place(bad.path(), "unreadable", None);
    // A folder in place of the signature file: the read fails.
    std::fs::create_dir(fidius_host::signing::sig_path_for(&library)).unwrap();

    let err = host(&[bad.path()], pk).load("BasicCalculator").unwrap_err();
    let message = err.to_string();
    assert!(
        matches!(&err, LoadError::PluginNotVerified { skipped, .. } if skipped.len() == 1),
        "{err:?}"
    );
    assert!(message.contains(library.to_str().unwrap()), "{message}");

    place(good.path(), "signed", Some(&sk));
    host(&[bad.path(), good.path()], pk)
        .load("BasicCalculator")
        .unwrap();
}
