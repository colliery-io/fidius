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

//! The object store backend, on a store in memory: no cloud account.

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use fidius_catalog::object::{ObjectBlobStore, ObjectIndex};
use fidius_catalog::{
    testing, BlobRef, BlobStore, Catalog, CatalogError, CatalogIndex, Digest, Entry, FileIndex,
    ListFilter, Manifest, Name, Published,
};
use futures::stream::BoxStream;
use futures::StreamExt;
use object_store::memory::InMemory;
use object_store::path::Path;
use object_store::prefix::PrefixStore;
use object_store::throttle::{ThrottleConfig, ThrottledStore};
use object_store::{
    CopyOptions, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    ObjectStoreExt, PutMode, PutMultipartOptions, PutOptions, PutPayload, PutResult,
};

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn entry(package: &str, version: &str, content: &str) -> Entry {
    let manifest: Manifest = toml::from_str(&format!(
        "[package]\nname = \"{package}\"\nversion = \"{version}\"\ninterface = \"i\"\n\
         interface_version = 1\n[metadata]\n"
    ))
    .unwrap();
    let archive = BlobRef::of(content.as_bytes());
    Entry::new(name("ns"), manifest, archive.digest, archive).unwrap()
}

/// A store in memory that can go wrong.
#[derive(Debug, Default)]
struct Faulty {
    inner: InMemory,
    /// Overwrite, whatever the condition is.
    ignores_conditions: bool,
    /// Say that the condition failed for this many writes of a package.
    conflicts: AtomicU32,
    /// Do this many conditional writes, and say that the condition failed. A
    /// client sees this when the answer was lost and it sent the write again.
    lost_answers: AtomicU32,
    /// Refuse each delete.
    no_deletes: bool,
}

/// Count down. Gives `false` at zero.
fn take_one(left: &AtomicU32) -> bool {
    left.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

fn conflict(location: &Path) -> object_store::Error {
    object_store::Error::Precondition {
        path: location.to_string(),
        source: "a test".into(),
    }
}

impl fmt::Display for Faulty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Faulty")
    }
}

#[async_trait]
impl ObjectStore for Faulty {
    async fn put_opts(
        &self,
        location: &Path,
        payload: PutPayload,
        mut options: PutOptions,
    ) -> object_store::Result<PutResult> {
        if self.ignores_conditions {
            options.mode = PutMode::Overwrite;
        }
        if location.as_ref().ends_with(".json") && take_one(&self.conflicts) {
            return Err(conflict(location));
        }
        let conditional = !matches!(options.mode, PutMode::Overwrite);
        let done = self.inner.put_opts(location, payload, options).await?;
        if conditional && take_one(&self.lost_answers) {
            return Err(conflict(location));
        }
        Ok(done)
    }

    async fn put_multipart_opts(
        &self,
        location: &Path,
        options: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.inner.put_multipart_opts(location, options).await
    }

    async fn get_opts(&self, location: &Path, o: GetOptions) -> object_store::Result<GetResult> {
        self.inner.get_opts(location, o).await
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<Path>>,
    ) -> BoxStream<'static, object_store::Result<Path>> {
        if self.no_deletes {
            let refuse = |location: object_store::Result<Path>| {
                Err(object_store::Error::PermissionDenied {
                    path: location?.to_string(),
                    source: "a test".into(),
                })
            };
            return locations.map(refuse).boxed();
        }
        self.inner.delete_stream(locations)
    }

    fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> object_store::Result<ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &Path,
        to: &Path,
        options: CopyOptions,
    ) -> object_store::Result<()> {
        self.inner.copy_opts(from, to, options).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn passes_the_blob_store_suite() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let client = || Arc::new(ObjectBlobStore::new(store.clone(), "a/b"));
    testing::test_blob_store(client(), client()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn passes_the_index_suite() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let client = || Arc::new(ObjectIndex::new(store.clone(), "a/b"));
    testing::test_catalog_index(client(), client()).await;
}

/// With some time for each request, the clients meet in the middle of a
/// change much more often.
#[tokio::test(flavor = "multi_thread")]
async fn passes_the_index_suite_on_a_slow_store() {
    let slow = ThrottleConfig {
        wait_get_per_call: Duration::from_millis(2),
        wait_put_per_call: Duration::from_millis(2),
        ..ThrottleConfig::default()
    };
    let store: Arc<dyn ObjectStore> = Arc::new(ThrottledStore::new(InMemory::new(), slow));
    let client = || Arc::new(ObjectIndex::new(store.clone(), ""));
    testing::test_catalog_index(client(), client()).await;
}

#[tokio::test]
async fn the_blob_store_works_with_the_file_index() {
    let tmp = tempfile::TempDir::new().unwrap();
    // Also on a store with no conditional writes.
    let store = Arc::new(Faulty {
        ignores_conditions: true,
        ..Faulty::default()
    });
    let blobs = ObjectBlobStore::new(store, "plugins");
    let index = FileIndex::new(tmp.path().join("index"));
    for (version, content) in [("1.0.0", "one"), ("2.0.0", "two")] {
        let entry = entry("blur", version, content);
        blobs
            .put(&entry.archive.digest, Bytes::from(content))
            .await
            .unwrap();
        index.publish(&entry).await.unwrap();
    }
    let catalog = Catalog::builder()
        .namespace("ns")
        .index(index)
        .blobs(blobs.clone())
        .cache(tmp.path().join("cache"))
        .allow_unsigned()
        .build()
        .unwrap();
    catalog.activate("blur", "2.0.0").await.unwrap();
    catalog.remove("blur", "1.0.0").await.unwrap();
    assert_eq!(catalog.list(&ListFilter::default()).await.unwrap().len(), 1);
    let pruned = catalog.prune(Duration::ZERO).await.unwrap();
    assert_eq!(pruned, [BlobRef::of(b"one")]);
    assert_eq!(blobs.get(&Digest::of(b"two")).await.unwrap(), "two");
}

#[tokio::test]
async fn a_store_that_ignores_conditions_is_refused() {
    let store = Arc::new(Faulty {
        ignores_conditions: true,
        ..Faulty::default()
    });
    let index = ObjectIndex::new(store.clone(), "");
    for _ in 0..2 {
        let e = index
            .publish(&entry("blur", "1.0.0", "one"))
            .await
            .unwrap_err();
        assert!(matches!(e, CatalogError::NoConditionalWrites), "{e}");
    }
    // Nothing is left of the test, and a read still works.
    let left = store.list_with_delimiter(None).await.unwrap();
    assert!(left.objects.is_empty() && left.common_prefixes.is_empty());
    assert!(index.list(&name("ns")).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_reader_writes_nothing() {
    let store = Arc::new(InMemory::new());
    let index = ObjectIndex::new(store.clone(), "p");
    index.list(&name("ns")).await.unwrap();
    let e = index.resolve(&name("ns"), &name("blur"), None).await;
    assert!(matches!(e, Err(CatalogError::PackageNotFound { .. })));
    let all = store.list_with_delimiter(None).await.unwrap();
    assert!(all.objects.is_empty() && all.common_prefixes.is_empty());
}

#[tokio::test]
async fn a_change_is_tried_again_and_then_gives_an_error() {
    let store = Arc::new(Faulty {
        conflicts: AtomicU32::new(3),
        ..Faulty::default()
    });
    let index = ObjectIndex::new(store.clone(), "");
    let one = entry("blur", "1.0.0", "one");
    assert_eq!(index.publish(&one).await.unwrap(), Published::New);

    store.conflicts.store(u32::MAX, Ordering::SeqCst);
    let e = index.activate(&one.id).await.unwrap_err();
    assert!(matches!(e, CatalogError::Busy { .. }), "{e}");
    store.conflicts.store(0, Ordering::SeqCst);
    let e = index.resolve(&name("ns"), &name("blur"), None).await;
    assert!(matches!(e, Err(CatalogError::NoActiveVersion { .. })));
}

/// The store did the change, and the answer was lost. The change must not run
/// twice, and its result must be right.
#[tokio::test]
async fn a_lost_answer_does_not_repeat_a_change() {
    let store = Arc::new(Faulty::default());
    let index = ObjectIndex::new(store.clone(), "");
    let (one, two) = (entry("blur", "1.0.0", "one"), entry("blur", "2.0.0", "two"));
    // Also in the test of the conditional writes: it has two good writes.
    store.lost_answers.store(3, Ordering::SeqCst);
    assert_eq!(index.publish(&one).await.unwrap(), Published::New);
    assert_eq!(store.lost_answers.load(Ordering::SeqCst), 0);
    index.publish(&two).await.unwrap();

    store.lost_answers.store(1, Ordering::SeqCst);
    index.activate(&one.id).await.unwrap();
    store.lost_answers.store(1, Ordering::SeqCst);
    index.remove(&two.id).await.unwrap();
    assert_eq!(store.lost_answers.load(Ordering::SeqCst), 0);
    let e = index.remove(&two.id).await.unwrap_err();
    assert!(matches!(e, CatalogError::VersionNotFound { .. }), "{e}");
    let active = index.resolve(&name("ns"), &name("blur"), None).await;
    assert_eq!(active.unwrap().id, one.id);
}

/// An index under a wrong prefix must not look like an empty one: a prune would
/// delete each blob.
#[tokio::test]
async fn a_prune_with_a_wrong_prefix_deletes_nothing() {
    let store = Arc::new(InMemory::new());
    let tmp = tempfile::TempDir::new().unwrap();
    let blobs = ObjectBlobStore::new(store.clone(), "right");
    let one = entry("blur", "1.0.0", "one");
    let digest = one.archive.digest;
    blobs
        .put(&digest, Bytes::from_static(b"one"))
        .await
        .unwrap();
    let index = ObjectIndex::new(store.clone(), "right");
    index.publish(&one).await.unwrap();
    let catalog = |prefix: &str| {
        Catalog::builder()
            .namespace("ns")
            .index(ObjectIndex::new(store.clone(), prefix))
            .blobs(blobs.clone())
            .cache(tmp.path().join("cache"))
            .allow_unsigned()
            .build()
            .unwrap()
    };
    let e = catalog("wrong").prune(Duration::ZERO).await.unwrap_err();
    assert!(e.to_string().contains("ever published"), "{e}");
    blobs.get(&digest).await.unwrap();
    // After the last remove, the index is empty, and it is still there.
    index.remove(&one.id).await.unwrap();
    let pruned = catalog("right").prune(Duration::ZERO).await.unwrap();
    assert_eq!(pruned, [one.archive]);
}

#[tokio::test]
async fn a_change_needs_no_right_to_delete() {
    let store = Arc::new(Faulty {
        no_deletes: true,
        ..Faulty::default()
    });
    let index = ObjectIndex::new(store, "");
    let one = entry("blur", "1.0.0", "one");
    index.publish(&one).await.unwrap();
    index.remove(&one.id).await.unwrap();
    // The object of the test is still there, and nothing sees it.
    assert!(index.list(&name("ns")).await.unwrap().is_empty());
    assert!(index.blobs_in_use().await.unwrap().is_empty());
}

#[tokio::test]
async fn everything_is_under_the_prefix() {
    let root = Arc::new(InMemory::new());
    for prefix in ["", "one", "two/three"] {
        let index = ObjectIndex::new(root.clone(), prefix);
        let blobs = ObjectBlobStore::new(root.clone(), prefix);
        assert!(index.list(&name("ns")).await.unwrap().is_empty());
        index.publish(&entry("Blur", "1.0.0", "one")).await.unwrap();
        blobs
            .put(&Digest::of(b"one"), Bytes::from_static(b"one"))
            .await
            .unwrap();
        // The keys are the ones that the docs of the module give.
        let in_prefix = PrefixStore::new(root.clone(), prefix);
        in_prefix
            .head(&Path::parse("index/ns/%42lur.json").unwrap())
            .await
            .unwrap();
        let blob = format!("blobs/{}", Digest::of(b"one").to_hex());
        in_prefix.head(&Path::from(blob)).await.unwrap();
        // The bytes under a longer prefix are not in the list.
        assert_eq!(blobs.list().await.unwrap(), [BlobRef::of(b"one")]);
        assert_eq!(index.blobs_in_use().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn damaged_objects_are_found() {
    let store = Arc::new(InMemory::new());
    let index = ObjectIndex::new(store.clone(), "");
    let blobs = ObjectBlobStore::new(store.clone(), "");
    for package in ["a", "b"] {
        index
            .publish(&entry(package, "1.0.0", package))
            .await
            .unwrap();
    }
    let digest = Digest::of(b"x");
    blobs.put(&digest, Bytes::from_static(b"x")).await.unwrap();
    let damage = |key: String| {
        let store = store.clone();
        async move { store.put(&Path::from(key), "{".into()).await.unwrap() }
    };
    damage("index/ns/a.json".into()).await;
    damage("index/ns/README".into()).await;
    damage(format!("blobs/{}", digest.to_hex())).await;

    let list = index.list(&name("ns")).await.unwrap();
    let seen: Vec<_> = list
        .iter()
        .map(|l| (l.name.as_str(), l.entry.is_ok()))
        .collect();
    assert_eq!(seen, [("README", false), ("a", false), ("b", true)]);
    let e = index.blobs_in_use().await.unwrap_err();
    assert!(matches!(e, CatalogError::BrokenEntry { .. }), "{e}");
    let e = index
        .publish(&entry("a", "2.0.0", "new"))
        .await
        .unwrap_err();
    assert!(matches!(e, CatalogError::BrokenEntry { .. }), "{e}");
    let e = blobs.get(&digest).await.unwrap_err();
    assert!(matches!(e, CatalogError::DigestMismatch { .. }), "{e}");
}

/// The time of a list, for the docs of the module. Run it with `--ignored
/// --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement"]
async fn measure_a_list() {
    let memory = Arc::new(InMemory::new());
    let index = ObjectIndex::new(memory.clone(), "");
    let mut packages = 0;
    for target in [100, 1000] {
        while packages < target {
            let package = format!("package-{packages}");
            index
                .publish(&entry(&package, "1.0.0", &package))
                .await
                .unwrap();
            packages += 1;
        }
        let slow = ThrottleConfig {
            wait_get_per_call: Duration::from_millis(50),
            wait_list_with_delimiter_per_call: Duration::from_millis(50),
            ..ThrottleConfig::default()
        };
        let slow = Arc::new(ThrottledStore::new(memory.clone(), slow));
        let start = Instant::now();
        let list = ObjectIndex::new(slow, "").list(&name("ns")).await.unwrap();
        println!("{} packages: {:?}", list.len(), start.elapsed());
    }
}
