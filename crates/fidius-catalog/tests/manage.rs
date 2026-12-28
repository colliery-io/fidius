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

//! List, activate, remove and prune (FIDIUS-T-0234), on the file backend.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use fidius_catalog::{
    BlobRef, BlobStore, Build, Catalog, CatalogError, CatalogIndex, Digest, Entry, FileBlobStore,
    FileIndex, ListFilter, Listed, Manifest, Name, Package, PackageId, Published, Versioning,
};
use fidius_core::package::PackageRuntime;

const HOUR: Duration = Duration::from_secs(3600);

struct Fixture {
    tmp: tempfile::TempDir,
    index: FileIndex,
    blobs: FileBlobStore,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        Self {
            index: FileIndex::new(tmp.path().join("index")),
            blobs: FileBlobStore::new(tmp.path().join("blobs")),
            tmp,
        }
    }

    fn catalog(&self, namespace: &str) -> Catalog {
        Catalog::builder()
            .namespace(namespace)
            .index(self.index.clone())
            .blobs(self.blobs.clone())
            .cache(self.tmp.path().join("cache"))
            .allow_unsigned()
            .build()
            .unwrap()
    }

    /// Store the bytes of a package, and then its entry.
    async fn publish(&self, namespace: &str, package: &str, version: &str, runtime: &str) -> Entry {
        let bytes = Bytes::from(format!("{namespace} {package} {version}"));
        let entry = entry(namespace, package, version, runtime, &bytes);
        self.blobs.put(&entry.archive.digest, bytes).await.unwrap();
        self.index.publish(&entry).await.unwrap();
        entry
    }

    fn blob_file(&self, digest: &Digest) -> PathBuf {
        let hex = digest.to_hex();
        self.tmp.path().join("blobs").join(&hex[..2]).join(hex)
    }

    /// Make a blob look as if it was stored two hours ago.
    fn make_old(&self, digest: &Digest) {
        set_old(&self.blob_file(digest));
    }

    async fn has(&self, digest: &Digest) -> bool {
        match self.blobs.get(digest).await {
            Ok(_) => true,
            Err(CatalogError::BlobNotFound(_)) => false,
            Err(e) => panic!("{e}"),
        }
    }
}

fn set_old(path: &Path) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - 2 * HOUR).unwrap();
}

fn entry(namespace: &str, package: &str, version: &str, runtime: &str, bytes: &[u8]) -> Entry {
    let section = match runtime {
        "python" => "[python]\nentry_module = \"m\"\n",
        "wasm" => "[wasm]\ncomponent = \"m.wasm\"\n",
        _ => "",
    };
    let manifest: Manifest = toml::from_str(&format!(
        "[package]\nname = \"{package}\"\nversion = \"{version}\"\ninterface = \"{runtime}-filter\"\n\
         interface_version = 1\nruntime = \"{runtime}\"\n[metadata]\ncategory = \"image\"\nrank = 3\n\
         {section}"
    ))
    .unwrap();
    Entry::new(
        Name::new(namespace).unwrap(),
        manifest,
        Digest::of(bytes),
        BlobRef::of(bytes),
    )
    .unwrap()
}

fn names(list: &[Listed]) -> Vec<String> {
    list.iter()
        .map(|l| format!("{}@{}", l.name, l.version.as_deref().unwrap_or("?")))
        .collect()
}

#[test]
fn each_setting_is_required() {
    let e = Catalog::builder().build().err().unwrap();
    assert!(matches!(e, CatalogError::NoKeys), "{e}");
    let e = Catalog::builder().allow_unsigned().build().err().unwrap();
    assert!(
        matches!(
            e,
            CatalogError::MissingSetting {
                setting: "namespace"
            }
        ),
        "{e}"
    );
    let e = Catalog::builder()
        .namespace("a/b")
        .index(FileIndex::new("i"))
        .blobs(FileBlobStore::new("b"))
        .cache("c")
        .allow_unsigned()
        .build()
        .err()
        .unwrap();
    assert!(matches!(e, CatalogError::InvalidName { .. }), "{e}");
}

#[tokio::test]
async fn a_list_has_what_a_host_shows() {
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Metadata {
        category: String,
        rank: u32,
    }
    let f = Fixture::new();
    let entry = f.publish("a", "blur", "1.0.0", "rust").await;
    f.publish("a", "blur", "2.0.0", "rust").await;
    f.publish("b", "other", "1.0.0", "rust").await;
    let blob = BlobRef::of(b"x");
    let build = Build {
        platform: "aarch64-apple-darwin".into(),
        abi_version: 600,
        library: blob,
        statement: blob,
        signature: None,
    };
    f.index.add_build(&entry.id, &build).await.unwrap();
    let catalog = f.catalog("a");
    catalog.activate("blur", "1.0.0").await.unwrap();

    let list = catalog.list(&ListFilter::default()).await.unwrap();
    assert_eq!(names(&list), ["blur@1.0.0", "blur@2.0.0"]);
    assert_eq!([list[0].active, list[1].active], [true, false]);
    let entry = list[0].entry.as_ref().unwrap();
    assert_eq!(entry.runtime(), PackageRuntime::Rust);
    assert_eq!(entry.builds, [build]);
    let expected = Metadata {
        category: "image".into(),
        rank: 3,
    };
    assert_eq!(entry.metadata::<Metadata>().unwrap(), expected);
}

#[tokio::test]
async fn a_list_filters_by_name_interface_and_runtime() {
    let f = Fixture::new();
    for (package, runtime) in [("a", "rust"), ("b", "python"), ("c", "wasm")] {
        f.publish("ns", package, "1.0.0", runtime).await;
    }
    f.publish("ns", "a", "2.0.0", "wasm").await;
    std::fs::write(f.tmp.path().join("index/ns/d.json"), "{").unwrap();
    let catalog = f.catalog("ns");
    let filter = |name: Option<&str>, interface: Option<&str>, runtime| ListFilter {
        name: name.map(Into::into),
        interface: interface.map(Into::into),
        runtime,
    };
    for (filter, expected) in [
        (
            filter(None, None, None),
            vec!["a@1.0.0", "a@2.0.0", "b@1.0.0", "c@1.0.0", "d@?"],
        ),
        (filter(Some("a"), None, None), vec!["a@1.0.0", "a@2.0.0"]),
        // A broken entry can match.
        (
            filter(None, Some("python-filter"), None),
            vec!["b@1.0.0", "d@?"],
        ),
        (
            filter(None, None, Some(PackageRuntime::Wasm)),
            vec!["a@2.0.0", "c@1.0.0", "d@?"],
        ),
        (
            filter(Some("a"), Some("rust-filter"), Some(PackageRuntime::Rust)),
            vec!["a@1.0.0"],
        ),
        (filter(Some("nope"), None, None), vec![]),
    ] {
        assert_eq!(names(&catalog.list(&filter).await.unwrap()), expected);
    }
}

#[tokio::test]
async fn activate_and_remove() {
    let f = Fixture::new();
    let catalog = f.catalog("ns");
    let one = f.publish("ns", "blur", "1.0.0", "rust").await;
    f.publish("ns", "blur", "2.0.0", "rust").await;
    let active = || async {
        let list = catalog.list(&ListFilter::default()).await.unwrap();
        let active: Vec<_> = list.into_iter().filter(|l| l.active).collect();
        names(&active)
    };
    catalog.activate("blur", "1.0.0").await.unwrap();
    let e = catalog.activate("blur", "3.0.0").await.unwrap_err();
    assert!(matches!(e, CatalogError::VersionNotFound { .. }), "{e}");
    let e = catalog.activate("nope", "1.0.0").await.unwrap_err();
    assert!(matches!(e, CatalogError::PackageNotFound { .. }), "{e}");
    assert_eq!(active().await, ["blur@1.0.0"]);

    let e = catalog.remove("blur", "1.0.0").await.unwrap_err();
    assert!(
        e.to_string().contains("activate a different version"),
        "{e}"
    );
    catalog.activate("blur", "2.0.0").await.unwrap();
    catalog.remove("blur", "1.0.0").await.unwrap();
    assert_eq!(active().await, ["blur@2.0.0"]);
    // The bytes stay, and nothing prunes them on its own.
    f.make_old(&one.archive.digest);
    catalog.list(&ListFilter::default()).await.unwrap();
    assert!(f.has(&one.archive.digest).await);

    catalog.deactivate("blur").await.unwrap();
    catalog.remove("blur", "2.0.0").await.unwrap();
    assert!(catalog
        .list(&ListFilter::default())
        .await
        .unwrap()
        .is_empty());
}

/// The rules are in the storage, for each host and each package.
#[tokio::test]
async fn a_package_has_version_rules() {
    let f = Fixture::new();
    let catalog = f.catalog("ns");
    let default = catalog.versioning("blur").await.unwrap();
    assert_eq!(default, Versioning::semver());
    let rules = Versioning::increasing().strict();
    catalog.set_versioning("blur", rules).await.unwrap();
    assert_eq!(f.catalog("ns").versioning("blur").await.unwrap(), rules);
    assert_eq!(catalog.versioning("other").await.unwrap(), default);
    assert_eq!(f.catalog("b").versioning("blur").await.unwrap(), default);
    f.publish("ns", "blur", "42", "rust").await;
    let e = catalog.set_versioning("blur", default).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "version '42' of 'blur' does not fit the version scheme 'semver'"
    );
    let e = catalog.versioning("a/b").await.unwrap_err();
    assert!(matches!(e, CatalogError::InvalidName { .. }), "{e}");
}

/// Version rules make a document in the index. With a wrong path, that must not
/// look like an index that uses no bytes.
#[tokio::test]
async fn a_prune_of_an_index_with_only_version_rules_fails() {
    let f = Fixture::new();
    let (digest, bytes) = (Digest::of(b"used"), Bytes::from_static(b"used"));
    f.blobs.put(&digest, bytes).await.unwrap();
    f.make_old(&digest);
    let catalog = f.catalog("ns");
    let rules = Versioning::increasing();
    catalog.set_versioning("blur", rules).await.unwrap();
    let e = catalog.prune(HOUR).await.unwrap_err();
    assert!(e.to_string().contains("ever published"), "{e}");
    assert!(f.has(&digest).await);
}

#[tokio::test]
async fn a_prune_deletes_only_what_no_namespace_uses() {
    let f = Fixture::new();
    let catalog = f.catalog("a");
    let kept = f.publish("a", "blur", "2.0.0", "rust").await;
    let removed = f.publish("a", "blur", "1.0.0", "rust").await;
    let elsewhere = f.publish("b", "blur", "1.0.0", "rust").await;
    let orphan = Digest::of(b"orphan");
    f.blobs
        .put(&orphan, Bytes::from_static(b"orphan"))
        .await
        .unwrap();
    let young = Digest::of(b"young");
    f.blobs
        .put(&young, Bytes::from_static(b"young"))
        .await
        .unwrap();
    catalog.remove("blur", "1.0.0").await.unwrap();
    for digest in [
        &kept.archive.digest,
        &removed.archive.digest,
        &elsewhere.archive.digest,
        &orphan,
    ] {
        f.make_old(digest);
    }

    let mut deleted = catalog.prune(HOUR).await.unwrap();
    deleted.sort_by_key(|b| b.digest);
    let mut expected = vec![removed.archive, BlobRef::of(b"orphan")];
    expected.sort_by_key(|b| b.digest);
    assert_eq!(deleted, expected);
    for (digest, there) in [
        (&kept.archive.digest, true),
        (&elsewhere.archive.digest, true),
        (&young, true),
        (&removed.archive.digest, false),
        (&orphan, false),
    ] {
        assert_eq!(f.has(digest).await, there);
    }
    assert!(catalog.prune(HOUR).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_prune_with_a_broken_entry_deletes_nothing() {
    let f = Fixture::new();
    let orphan = Digest::of(b"orphan");
    f.blobs
        .put(&orphan, Bytes::from_static(b"orphan"))
        .await
        .unwrap();
    f.publish("b", "blur", "1.0.0", "rust").await;
    std::fs::write(f.tmp.path().join("index/b/blur.json"), "{").unwrap();
    // Also when the broken entry is in a different namespace.
    let e = f.catalog("a").prune(Duration::ZERO).await.unwrap_err();
    assert!(
        matches!(&e, CatalogError::BrokenEntry { namespace, name, .. } if namespace == "b" && name == "blur"),
        "{e}"
    );
    assert!(f.has(&orphan).await);
}

/// An index that is not there must not look like an empty one.
#[tokio::test]
async fn a_prune_with_no_index_folder_deletes_nothing() {
    let f = Fixture::new();
    // Before the first publish there is nothing to do.
    assert!(f.catalog("ns").prune(HOUR).await.unwrap().is_empty());
    let entry = f.publish("ns", "blur", "1.0.0", "rust").await;
    f.make_old(&entry.archive.digest);
    let index = f.tmp.path().join("index");
    std::fs::rename(&index, f.tmp.path().join("moved")).unwrap();
    let e = f.catalog("ns").prune(HOUR).await.unwrap_err();
    assert!(matches!(e, CatalogError::Storage { .. }), "{e}");
    assert!(f.has(&entry.archive.digest).await);
}

/// The read of the index takes longer than the minimum age. A publish that ends
/// in that time is shorter than the age, so its bytes stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_prune_does_not_take_the_bytes_of_a_short_publish() {
    /// Waits after it has read what is in use.
    struct SlowIndex(FileIndex);
    #[async_trait::async_trait]
    impl CatalogIndex for SlowIndex {
        async fn blobs_in_use(&self) -> Result<BTreeSet<Digest>, CatalogError> {
            let blobs = self.0.blobs_in_use().await;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            blobs
        }
        async fn publish(&self, entry: &Entry) -> Result<Published, CatalogError> {
            self.0.publish(entry).await
        }
        async fn add_build(&self, id: &PackageId, build: &Build) -> Result<(), CatalogError> {
            self.0.add_build(id, build).await
        }
        async fn list(&self, namespace: &Name) -> Result<Vec<Listed>, CatalogError> {
            self.0.list(namespace).await
        }
        async fn resolve(
            &self,
            namespace: &Name,
            name: &Name,
            version: Option<&Name>,
        ) -> Result<Entry, CatalogError> {
            self.0.resolve(namespace, name, version).await
        }
        async fn activate(&self, id: &PackageId) -> Result<(), CatalogError> {
            self.0.activate(id).await
        }
        async fn deactivate(&self, namespace: &Name, name: &Name) -> Result<(), CatalogError> {
            self.0.deactivate(namespace, name).await
        }
        async fn remove(&self, id: &PackageId) -> Result<(), CatalogError> {
            self.0.remove(id).await
        }
        async fn package(&self, namespace: &Name, name: &Name) -> Result<Package, CatalogError> {
            self.0.package(namespace, name).await
        }
        async fn set_versioning(
            &self,
            namespace: &Name,
            name: &Name,
            versioning: Versioning,
        ) -> Result<(), CatalogError> {
            self.0.set_versioning(namespace, name, versioning).await
        }
    }

    let f = Fixture::new();
    f.publish("ns", "other", "1.0.0", "rust").await;
    let slow = Catalog::builder()
        .namespace("ns")
        .index(SlowIndex(f.index.clone()))
        .blobs(f.blobs.clone())
        .cache(f.tmp.path().join("cache"))
        .allow_unsigned()
        .build()
        .unwrap();
    // The bytes are in the store when the prune starts, and the entry comes
    // after its read of the index.
    let bytes = Bytes::from_static(b"short publish");
    let entry = entry("ns", "blur", "1.0.0", "rust", &bytes);
    f.blobs.put(&entry.archive.digest, bytes).await.unwrap();
    let prune = tokio::spawn(async move { slow.prune(Duration::from_secs(1)).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    f.index.publish(&entry).await.unwrap();
    prune.await.unwrap().unwrap();
    assert!(f.has(&entry.archive.digest).await);
}

#[tokio::test]
async fn a_prune_deletes_old_temporary_files() {
    let f = Fixture::new();
    let digest = f
        .publish("ns", "blur", "1.0.0", "rust")
        .await
        .archive
        .digest;
    let dir = f.tmp.path().join("blobs").join(&digest.to_hex()[..2]);
    let (old, young) = (dir.join(".tmp-old"), dir.join(".tmp-young"));
    std::fs::write(&old, "part").unwrap();
    std::fs::write(&young, "part").unwrap();
    set_old(&old);
    f.catalog("ns").prune(HOUR).await.unwrap();
    assert!(!old.exists());
    assert!(young.exists(), "a write can be in progress");
}

/// Publishes run while another host prunes all the time. Each publish finds its
/// bytes in the store already, old and unused, as after a remove.
#[tokio::test(flavor = "multi_thread")]
async fn a_prune_does_not_take_the_bytes_of_a_publish() {
    let f = Arc::new(Fixture::new());
    let stop = Arc::new(AtomicBool::new(false));
    f.publish("ns", "first", "1.0.0", "rust").await;
    let pruner = tokio::spawn({
        let (catalog, stop) = (f.catalog("ns"), stop.clone());
        async move {
            let mut deleted = 0;
            while !stop.load(Ordering::Relaxed) {
                deleted += catalog.prune(HOUR).await.unwrap().len();
            }
            deleted
        }
    });
    let mut published = Vec::new();
    for i in 0..60 {
        let version = format!("1.0.{i}");
        // Bytes that no publish uses: the prune takes them. And the bytes of
        // this publish, as an earlier version left them.
        let unused = Bytes::from(format!("unused {i}"));
        let left = Bytes::from(format!("ns blur {version}"));
        for bytes in [unused, left] {
            let (digest, file) = (Digest::of(&bytes), f.blob_file(&Digest::of(&bytes)));
            f.blobs.put(&digest, bytes).await.unwrap();
            // The prune can take them only after this.
            set_old(&file);
        }
        published.push(f.publish("ns", "blur", &version, "rust").await);
    }
    while f.blobs.list().await.unwrap().len() > published.len() + 1 {
        assert!(!pruner.is_finished(), "the prune failed");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop.store(true, Ordering::Relaxed);
    let deleted = pruner.await.unwrap();
    assert!(deleted >= 60, "the prune ran at the same time: {deleted}");
    for entry in published {
        assert!(f.has(&entry.archive.digest).await, "{} lost", entry.id);
    }
}

#[tokio::test]
async fn a_prune_of_an_empty_cache_is_fine() {
    let f = Fixture::new();
    let pruned = f.catalog("ns").prune_cache(Duration::ZERO).await.unwrap();
    assert!(pruned.is_empty());
}
