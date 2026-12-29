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

//! The file backend: the suite, crashes and damaged files.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use fidius_catalog::{
    testing, BlobRef, BlobStore, CatalogError, CatalogIndex, Digest, Entry, FileBlobStore,
    FileIndex, Manifest, Name,
};

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn entry(package: &str, version: &str) -> Entry {
    let manifest: Manifest = toml::from_str(&format!(
        "[package]\nname = \"{package}\"\nversion = \"{version}\"\ninterface = \"i\"\n\
         interface_version = 1\n[metadata]\n"
    ))
    .unwrap();
    Entry::new(
        name("ns"),
        manifest,
        Digest::of(version.as_bytes()),
        BlobRef::of(package.as_bytes()),
    )
    .unwrap()
}

/// Each file under `dir`.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for item in std::fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn passes_the_blob_store_suite() {
    let tmp = tempfile::TempDir::new().unwrap();
    let store = || Arc::new(FileBlobStore::new(tmp.path().join("blobs")));
    testing::test_blob_store(store(), store()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn passes_the_index_suite() {
    let tmp = tempfile::TempDir::new().unwrap();
    let index = || Arc::new(FileIndex::new(tmp.path().join("index")));
    testing::test_catalog_index(index(), index()).await;
}

#[tokio::test]
async fn changed_bytes_are_found_and_a_put_repairs_them() {
    let tmp = tempfile::TempDir::new().unwrap();
    let store = FileBlobStore::new(tmp.path());
    let bytes = Bytes::from_static(b"plugin");
    let digest = Digest::of(&bytes);
    store.put(&digest, bytes.clone()).await.unwrap();
    let file = files(tmp.path())
        .into_iter()
        .find(|f| f.ends_with(digest.to_hex()))
        .unwrap();
    std::fs::write(&file, b"evil").unwrap();
    let e = store.get(&digest).await.unwrap_err();
    assert!(matches!(e, CatalogError::DigestMismatch { .. }), "{e}");
    store.put(&digest, bytes.clone()).await.unwrap();
    assert_eq!(store.get(&digest).await.unwrap(), bytes);
}

/// What a crash can leave: a temporary file with a part of the bytes.
#[tokio::test]
async fn a_leftover_temporary_file_is_not_seen() {
    let tmp = tempfile::TempDir::new().unwrap();
    let index = FileIndex::new(tmp.path().join("index"));
    let store = FileBlobStore::new(tmp.path().join("blobs"));
    index.publish(&entry("blur", "1.0.0")).await.unwrap();
    let digest = Digest::of(b"x");
    store.put(&digest, Bytes::from_static(b"x")).await.unwrap();
    for file in files(tmp.path()) {
        let dir = file.parent().unwrap();
        std::fs::write(dir.join(".tmp-crash"), b"{\"form").unwrap();
    }
    let list = index.list(&name("ns")).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].entry.is_ok());
    index.blobs_in_use().await.unwrap();
    assert_eq!(store.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_broken_entry_does_not_hide_the_others() {
    let tmp = tempfile::TempDir::new().unwrap();
    let index = FileIndex::new(tmp.path());
    for (package, version) in [
        ("a", "1.0.0"),
        ("b", "1.0.0"),
        ("b", "2.0.0"),
        ("c", "1.0.0"),
    ] {
        index.publish(&entry(package, version)).await.unwrap();
    }
    let ns = tmp.path().join("ns");
    // All of `a`, and one version of `b`. `c` has the entry of a different
    // package. `Z.json` is not a name that the index writes.
    std::fs::write(ns.join("a.json"), "{").unwrap();
    let b = std::fs::read_to_string(ns.join("b.json")).unwrap();
    std::fs::write(ns.join("b.json"), b.replacen("archive", "gone", 1)).unwrap();
    let c = std::fs::read_to_string(ns.join("c.json")).unwrap();
    std::fs::write(ns.join("c.json"), c.replace("\"c\"", "\"b\"")).unwrap();
    std::fs::write(ns.join("Z.json"), "{}").unwrap();

    let list = index.list(&name("ns")).await.unwrap();
    let seen: Vec<_> = list
        .iter()
        .map(|l| (l.name.as_str(), l.version.as_deref(), l.entry.is_ok()))
        .collect();
    assert_eq!(
        seen,
        [
            ("Z.json", None, false),
            ("a", None, false),
            ("b", Some("1.0.0"), false),
            ("b", Some("2.0.0"), true),
            ("c", Some("1.0.0"), false),
        ]
    );
    let reason = list[4].entry.as_ref().unwrap_err();
    assert!(reason.contains("the entry of b@1"), "{reason}");

    // A broken entry fails, and nothing replaces it or its blobs.
    for (package, version) in [("a", "1.0.0"), ("b", "1.0.0"), ("c", "1.0.0")] {
        let e = index
            .resolve(&name("ns"), &name(package), Some(&name(version)))
            .await
            .unwrap_err();
        assert!(matches!(e, CatalogError::BrokenEntry { .. }), "{e}");
        let e = index.publish(&entry(package, version)).await.unwrap_err();
        assert!(matches!(e, CatalogError::BrokenEntry { .. }), "{e}");
    }
    let e = index.blobs_in_use().await.unwrap_err();
    assert!(matches!(e, CatalogError::BrokenEntry { .. }), "{e}");
    // The good version still works.
    index
        .resolve(&name("ns"), &name("b"), Some(&name("2.0.0")))
        .await
        .unwrap();
}

const CRASH_DIR: &str = "FIDIUS_CATALOG_CRASH_DIR";

/// Not a test: `a_killed_writer_leaves_no_broken_entry` runs it in a process
/// that it kills.
#[tokio::test]
#[ignore = "a helper process"]
async fn crash_writer() {
    let Some(dir) = std::env::var_os(CRASH_DIR).map(PathBuf::from) else {
        return;
    };
    let index = FileIndex::new(dir.join("index"));
    let store = FileBlobStore::new(dir.join("blobs"));
    // An end, for when the test process dies before it kills this one.
    for i in 0..10_000u32 {
        let bytes = Bytes::from(vec![i as u8; 1 << 16]);
        store.put(&Digest::of(&bytes), bytes).await.unwrap();
        let version = format!("{}.{i}.0", std::process::id());
        let entry = entry("blur", &version);
        index.publish(&entry).await.unwrap();
        index.activate(&entry.id).await.unwrap();
    }
}

#[tokio::test]
async fn a_killed_writer_leaves_no_broken_entry() {
    let tmp = tempfile::TempDir::new().unwrap();
    let index = FileIndex::new(tmp.path().join("index"));
    let store = FileBlobStore::new(tmp.path().join("blobs"));
    let mut versions = 0;
    for round in 0..8 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_writer", "--ignored"])
            .env(CRASH_DIR, tmp.path())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // Until it has written something, then for a different time each round.
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while index.list(&name("ns")).await.unwrap().len() <= versions {
            assert!(std::time::Instant::now() < deadline, "the writer is stuck");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::time::sleep(Duration::from_micros(700 * round)).await;
        child.kill().unwrap();
        child.wait().unwrap();

        let list = index.list(&name("ns")).await.unwrap();
        for listed in &list {
            assert!(listed.entry.is_ok(), "{listed:?}");
        }
        assert!(list.len() > versions);
        versions = list.len();
        index.resolve(&name("ns"), &name("blur"), None).await.ok();
        for blob in store.list().await.unwrap() {
            store.get(&blob.digest).await.unwrap();
        }
    }
    // The lock of a killed process is free.
    index.publish(&entry("blur", "0.0.1")).await.unwrap();
}
