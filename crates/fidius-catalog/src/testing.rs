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

//! The tests that each storage backend must pass.
//!
//! Give each suite two clients of the same storage, for the tests of changes at
//! the same time. The two can be the same value, but two connections or two
//! processes test more.
//!
//! A storage that is not empty is fine: the suites use new namespaces. They
//! leave entries and bytes in it, so do not use the storage of a live host.
//! They must run on a tokio runtime.
//!
//! A suite cannot damage the storage from outside. So test three rules
//! yourself: a [`BlobStore::get`] of changed bytes fails, a broken entry is in
//! the list with its reason, and [`BlobStore::clean_up`] deletes what an
//! unfinished write left.
//!
//! ```ignore
//! #[tokio::test(flavor = "multi_thread")]
//! async fn my_backend_passes() {
//!     fidius_catalog::testing::test_blob_store(blobs_a, blobs_b).await;
//!     fidius_catalog::testing::test_catalog_index(index_a, index_b).await;
//! }
//! ```
//!
//! A suite panics at the first rule that the backend breaks.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;

use crate::{
    BlobRef, BlobStore, Build, CatalogError, CatalogIndex, Digest, Entry, Listed, Manifest, Name,
    PackageId, Published, Versioning,
};

/// A long time for `delete_older`.
const HOUR: Duration = Duration::from_secs(3600);

/// A text that no other call gives, also in a different process.
fn unique(label: &str) -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("{label}-{:x}-{nanos:x}-{count}", std::process::id())
}

fn name(text: &str) -> Name {
    Name::new(text).expect("a valid name")
}

/// Bytes that are in no store, and their digest.
fn blob(label: &str) -> (Digest, Bytes) {
    let bytes = Bytes::from(unique(label));
    (Digest::of(&bytes), bytes)
}

macro_rules! assert_error {
    ($result:expr, $pattern:pat) => {
        match $result {
            Err($pattern) => {}
            other => panic!(
                "expected {}, got {:?}",
                stringify!($pattern),
                other.map(|_| "a success")
            ),
        }
    };
}

/// Test a [`BlobStore`]. `store` and `other` are clients of one storage.
pub async fn test_blob_store(store: Arc<dyn BlobStore>, other: Arc<dyn BlobStore>) {
    // Put, get, delete.
    let (digest, bytes) = blob("blob");
    assert_error!(store.get(&digest).await, CatalogError::BlobNotFound(_));
    assert!(!store.contains(&digest).await.expect("contains"));
    store.put(&digest, bytes.clone()).await.expect("put");
    assert!(other.contains(&digest).await.expect("contains"));
    assert_eq!(store.get(&digest).await.expect("get"), bytes);
    assert_eq!(other.get(&digest).await.expect("get by the other"), bytes);

    // A second put of the same bytes changes nothing.
    store.put(&digest, bytes.clone()).await.expect("second put");
    assert_eq!(store.get(&digest).await.expect("get"), bytes);
    let listed = store.list().await.expect("list");
    let same: Vec<_> = listed.iter().filter(|b| b.digest == digest).collect();
    assert_eq!(same, [&BlobRef::of(&bytes)], "one blob, with its size");

    // Wrong bytes are refused, and not stored.
    let (absent, _) = blob("absent");
    for target in [&absent, &digest] {
        assert_error!(
            store.put(target, Bytes::from_static(b"wrong")).await,
            CatalogError::DigestMismatch { .. }
        );
    }
    assert_error!(store.get(&absent).await, CatalogError::BlobNotFound(_));
    assert_eq!(store.get(&digest).await.expect("get"), bytes);

    // Delete.
    store.delete(&digest).await.expect("delete");
    assert_error!(other.get(&digest).await, CatalogError::BlobNotFound(_));
    store.delete(&digest).await.expect("second delete");
    let listed = store.list().await.expect("list");
    assert!(!listed.iter().any(|b| b.digest == digest));

    // Empty bytes, and more than one network packet.
    for bytes in [Bytes::new(), Bytes::from(vec![7; 3 << 20])] {
        let digest = Digest::of(&bytes);
        store.put(&digest, bytes.clone()).await.expect("put");
        assert_eq!(store.get(&digest).await.expect("get"), bytes);
    }

    // Delete by age.
    let (old, old_bytes) = blob("old");
    let (again, again_bytes) = blob("again");
    store.put(&old, old_bytes).await.expect("put");
    store.put(&again, again_bytes.clone()).await.expect("put");
    assert!(!store.delete_older(&old, HOUR).await.expect("young"));
    store.get(&old).await.expect("a young blob stays");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    other.put(&again, again_bytes).await.expect("second put");
    let age = Duration::from_millis(1500);
    assert!(
        !store.delete_older(&again, age).await.expect("put again"),
        "a second put makes the bytes new"
    );
    store.get(&again).await.expect("a blob that was put again");
    assert!(store.delete_older(&old, age).await.expect("old"));
    assert_error!(store.get(&old).await, CatalogError::BlobNotFound(_));
    let absent = store.delete_older(&absent, Duration::ZERO).await;
    assert!(!absent.expect("absent"));

    // Many puts of the same bytes at once.
    let (digest, bytes) = blob("race");
    let puts: Vec<_> = (0..8usize)
        .map(|i| {
            let store = if i.is_multiple_of(2) { &store } else { &other }.clone();
            let bytes = bytes.clone();
            tokio::spawn(async move { store.put(&digest, bytes).await })
        })
        .collect();
    for put in puts {
        put.await.expect("task").expect("put at the same time");
    }
    assert_eq!(store.get(&digest).await.expect("get"), bytes);
}

/// An entry whose blobs are only names: an index does not read them.
fn entry(namespace: &Name, package: &str, version: &str, content: &str) -> Entry {
    let manifest: Manifest = serde_json::from_value(serde_json::json!({
        "package": {
            "name": package,
            "version": version,
            "interface": "test",
            "interface_version": 1,
        },
        "metadata": { "category": "test", "tags": ["a", "b"] },
    }))
    .expect("a valid manifest");
    let archive = BlobRef::of(unique(content).as_bytes());
    Entry::new(
        namespace.clone(),
        manifest,
        Digest::of(content.as_bytes()),
        archive,
    )
    .expect("valid names")
}

fn build(platform: &str, abi_version: u32, content: &str) -> Build {
    let blob = |part: &str| BlobRef::of(format!("{part} of {content}").as_bytes());
    Build {
        platform: platform.to_string(),
        abi_version,
        library: blob("library"),
        statement: blob("statement"),
        signature: Some(blob("signature")),
    }
}

/// The versions of a package in the list, each with if it is active.
fn versions(list: &[Listed], package: &str) -> Vec<(String, bool)> {
    list.iter()
        .filter(|l| l.name == package)
        .map(|l| (l.version.clone().expect("a version"), l.active))
        .collect()
}

/// Test a [`CatalogIndex`]. `index` and `other` are clients of one storage.
pub async fn test_catalog_index(index: Arc<dyn CatalogIndex>, other: Arc<dyn CatalogIndex>) {
    publish_and_resolve(&*index, &*other).await;
    builds(&*index, &*other).await;
    activate_and_remove(&*index, &*other).await;
    version_schemes(&*index, &*other).await;
    strict_versions(&*index, &*other).await;
    strict_at_the_same_time(&index, &other).await;
    scheme_against_publish(&index, &other).await;
    namespaces(&*index).await;
    names(&*index).await;
    changes_at_the_same_time(&index, &other).await;
    activate_against_remove(&index, &other).await;
}

async fn publish_and_resolve(index: &dyn CatalogIndex, other: &dyn CatalogIndex) {
    let ns = name(&unique("publish"));
    let (blur, v1, v2) = (name("blur"), name("1.0.0"), name("2.0.0"));
    assert!(index.list(&ns).await.expect("list").is_empty());
    for version in [None, Some(&v1)] {
        assert_error!(
            index.resolve(&ns, &blur, version).await,
            CatalogError::PackageNotFound { .. }
        );
    }

    let first = entry(&ns, "blur", "1.0.0", "one");
    let published = index.publish(&first).await.expect("publish");
    assert_eq!(published, Published::New);
    let got = other.resolve(&ns, &blur, Some(&v1)).await.expect("resolve");
    assert_eq!(got.id, first.id);
    assert_eq!(got.digest, first.digest);
    assert_eq!(got.archive, first.archive);
    assert_eq!(got.manifest.metadata, first.manifest.metadata);
    assert!(got.builds.is_empty());

    // A new version is not active.
    assert_error!(
        index.resolve(&ns, &blur, None).await,
        CatalogError::NoActiveVersion { .. }
    );
    assert_error!(
        index.resolve(&ns, &blur, Some(&v2)).await,
        CatalogError::VersionNotFound { .. }
    );

    // An entry that contradicts itself is not stored.
    let mut renamed = entry(&ns, "blur", "3.0.0", "three");
    renamed.id.version = name("4.0.0");
    let mut two_builds = entry(&ns, "blur", "3.0.0", "three");
    two_builds.builds = vec![build("mac", 600, "a"), build("mac", 600, "b")];
    for invalid in [renamed, two_builds] {
        assert_error!(
            index.publish(&invalid).await,
            CatalogError::InvalidEntry { .. }
        );
    }
    assert_eq!(index.list(&ns).await.expect("list").len(), 1);

    // The same digest again, also in a different archive: the first entry stays.
    let again = entry(&ns, "blur", "1.0.0", "one");
    assert_ne!(again.archive, first.archive);
    let published = other.publish(&again).await.expect("publish again");
    assert_eq!(published, Published::Existing);
    // A different digest.
    assert_error!(
        other.publish(&entry(&ns, "blur", "1.0.0", "changed")).await,
        CatalogError::VersionExists { .. }
    );
    let got = index.resolve(&ns, &blur, Some(&v1)).await.expect("resolve");
    assert_eq!((got.digest, got.archive), (first.digest, first.archive));
}

async fn builds(index: &dyn CatalogIndex, other: &dyn CatalogIndex) {
    let ns = name(&unique("builds"));
    let (blur, v1) = (name("blur"), name("1.0.0"));
    let published = entry(&ns, "blur", "1.0.0", "one");
    let linux = build("x86_64-unknown-linux-gnu", 600, "linux");
    assert_error!(
        index.add_build(&published.id, &linux).await,
        CatalogError::PackageNotFound { .. }
    );
    index.publish(&published).await.expect("publish");
    let missing = PackageId {
        version: name("9.0.0"),
        ..published.id.clone()
    };
    assert_error!(
        index.add_build(&missing, &linux).await,
        CatalogError::VersionNotFound { .. }
    );

    // One for each platform and ABI version.
    let newer = build("x86_64-unknown-linux-gnu", 700, "linux newer");
    let mac = build("aarch64-apple-darwin", 600, "mac");
    for build in [&linux, &newer, &mac, &linux] {
        index
            .add_build(&published.id, build)
            .await
            .expect("add a build");
    }
    assert_error!(
        other
            .add_build(
                &published.id,
                &build("aarch64-apple-darwin", 600, "changed")
            )
            .await,
        CatalogError::BuildExists { .. }
    );
    let got = other.resolve(&ns, &blur, Some(&v1)).await.expect("resolve");
    assert_eq!(got.builds.len(), 3);
    for build in [&linux, &newer, &mac] {
        assert_eq!(got.build(&build.platform, build.abi_version), Some(build));
    }
    // A publish of the same package keeps the builds.
    index
        .publish(&entry(&ns, "blur", "1.0.0", "one"))
        .await
        .expect("publish again");
    let got = index.resolve(&ns, &blur, Some(&v1)).await.expect("resolve");
    assert_eq!(got.builds.len(), 3);

    // The blobs of the entry and of its builds are in use, until its removal.
    let expected = got.blobs();
    assert_eq!(expected.len(), 1 + 3 * 3);
    let in_use = index.blobs_in_use().await.expect("blobs in use");
    assert!(expected.is_subset(&in_use));
    index.remove(&published.id).await.expect("remove");
    let in_use = index.blobs_in_use().await.expect("blobs in use");
    assert!(!in_use.contains(&published.archive.digest));
}

async fn activate_and_remove(index: &dyn CatalogIndex, other: &dyn CatalogIndex) {
    let ns = name(&unique("active"));
    let blur = name("blur");
    let (one, two) = (
        entry(&ns, "blur", "1.0.0", "one"),
        entry(&ns, "blur", "2.0.0", "two"),
    );
    assert_error!(
        index.activate(&one.id).await,
        CatalogError::PackageNotFound { .. }
    );
    index.publish(&one).await.expect("publish");
    index.activate(&one.id).await.expect("activate");
    let active = || async { index.resolve(&ns, &blur, None).await.expect("active").id };
    assert_eq!(active().await, one.id);

    // A failure leaves the old one active.
    assert_error!(
        index.activate(&two.id).await,
        CatalogError::VersionNotFound { .. }
    );
    assert_eq!(active().await, one.id);

    // A publish does not change it. An activate does.
    index.publish(&two).await.expect("publish");
    assert_eq!(active().await, one.id);
    other.activate(&two.id).await.expect("activate");
    assert_eq!(active().await, two.id);
    let list = index.list(&ns).await.expect("list");
    assert_eq!(
        versions(&list, "blur"),
        [("1.0.0".into(), false), ("2.0.0".into(), true)]
    );

    // Remove.
    assert_error!(
        index.remove(&two.id).await,
        CatalogError::VersionActive { .. }
    );
    assert_eq!(active().await, two.id);
    index.remove(&one.id).await.expect("remove");
    assert_error!(
        index.remove(&one.id).await,
        CatalogError::VersionNotFound { .. }
    );
    assert_error!(
        index.activate(&one.id).await,
        CatalogError::VersionNotFound { .. }
    );
    index.deactivate(&ns, &blur).await.expect("deactivate");
    assert_error!(
        index.resolve(&ns, &blur, None).await,
        CatalogError::NoActiveVersion { .. }
    );
    index.remove(&two.id).await.expect("remove the last one");
    assert!(index.list(&ns).await.expect("list").is_empty());
    assert_error!(
        index.resolve(&ns, &blur, None).await,
        CatalogError::PackageNotFound { .. }
    );
    assert_error!(
        index.deactivate(&ns, &blur).await,
        CatalogError::PackageNotFound { .. }
    );
    // A removed version stays used, also for the same content.
    for content in ["new", "two"] {
        assert_error!(
            other.publish(&entry(&ns, "blur", "2.0.0", content)).await,
            CatalogError::VersionRemoved { .. }
        );
    }
    let three = entry(&ns, "blur", "3.0.0", "three");
    index.publish(&three).await.expect("a different version");
}

/// Publish `package@version`, with its version as the content.
async fn publish(
    index: &dyn CatalogIndex,
    namespace: &Name,
    package: &Name,
    version: &str,
) -> Result<Published, CatalogError> {
    let entry = entry(namespace, package.as_str(), version, version);
    index.publish(&entry).await
}

async fn rules(index: &dyn CatalogIndex, namespace: &Name, package: &Name) -> Versioning {
    let package = index.package(namespace, package).await.expect("package");
    package.versioning
}

async fn version_schemes(index: &dyn CatalogIndex, other: &dyn CatalogIndex) {
    let ns = name(&unique("schemes"));
    let (blur, count) = (name("blur"), name("count"));

    // Semver is the default. A lower version after a higher one is fine.
    assert_eq!(rules(other, &ns, &blur).await, Versioning::default());
    assert_error!(
        publish(index, &ns, &blur, "1").await,
        CatalogError::VersionScheme { .. }
    );
    for version in ["2.0.0", "1.2.5"] {
        let published = publish(index, &ns, &blur, version).await;
        published.expect("publish");
    }
    let package = other.package(&ns, &blur).await.expect("package");
    assert_eq!(
        versions(&package.versions, "blur"),
        [("1.2.5".into(), false), ("2.0.0".into(), false)]
    );

    // Before the first publish. The package does not exist yet.
    let increasing = Versioning::increasing();
    let set = index.set_versioning(&ns, &count, increasing).await;
    set.expect("set the rules");
    assert_eq!(rules(other, &ns, &count).await, increasing);
    let list = index.list(&ns).await.expect("list");
    assert!(versions(&list, "count").is_empty());
    assert_error!(
        index.resolve(&ns, &count, None).await,
        CatalogError::PackageNotFound { .. }
    );
    for version in ["1.0.0", "01"] {
        assert_error!(
            publish(index, &ns, &count, version).await,
            CatalogError::VersionScheme { .. }
        );
    }
    for version in ["10", "9"] {
        let published = publish(index, &ns, &count, version).await;
        published.expect("publish");
    }

    // A new scheme must fit the published versions. A failure changes nothing.
    assert_error!(
        index
            .set_versioning(&ns, &count, Versioning::semver())
            .await,
        CatalogError::VersionScheme { .. }
    );
    assert_eq!(rules(other, &ns, &count).await, increasing);

    // A different package and a different namespace have their own rules.
    assert_eq!(rules(other, &ns, &blur).await, Versioning::default());
    let elsewhere = name(&unique("schemes"));
    let default = rules(other, &elsewhere, &count).await;
    assert_eq!(default, Versioning::default());
}

async fn strict_versions(index: &dyn CatalogIndex, other: &dyn CatalogIndex) {
    let ns = name(&unique("strict"));
    let count = name("count");
    let id = |version: &str| PackageId {
        namespace: ns.clone(),
        name: count.clone(),
        version: name(version),
    };
    // Not strict at first.
    let set = index.set_versioning(&ns, &count, Versioning::increasing());
    set.await.expect("set the rules");
    for version in ["10", "9"] {
        let published = publish(index, &ns, &count, version).await;
        published.expect("publish");
    }
    let strict = Versioning::increasing().strict();
    let set = other.set_versioning(&ns, &count, strict).await;
    set.expect("set the rules");
    assert_eq!(rules(index, &ns, &count).await, strict);
    assert_error!(
        publish(index, &ns, &count, "8").await,
        CatalogError::VersionNotHigher { .. }
    );
    let again = publish(index, &ns, &count, "9").await;
    assert_eq!(again.expect("the same version again"), Published::Existing);

    // A removed version counts.
    let published = publish(index, &ns, &count, "12").await;
    published.expect("publish");
    index.remove(&id("12")).await.expect("remove");
    assert_error!(
        publish(other, &ns, &count, "11").await,
        CatalogError::VersionNotHigher { .. }
    );
    assert_error!(
        publish(other, &ns, &count, "12").await,
        CatalogError::VersionRemoved { .. }
    );
    let published = publish(index, &ns, &count, "13").await;
    published.expect("publish");

    // The rules stay when no version is left. Then the scheme can change.
    for version in ["9", "10", "13"] {
        index.remove(&id(version)).await.expect("remove");
    }
    assert_eq!(rules(other, &ns, &count).await, strict);
    let semver = Versioning::semver().strict();
    let set = index.set_versioning(&ns, &count, semver).await;
    set.expect("set the rules");
    let published = publish(index, &ns, &count, "1.0.0").await;
    published.expect("publish");
    assert_error!(
        publish(index, &ns, &count, "1.0.0-rc.1").await,
        CatalogError::VersionNotHigher { .. }
    );
}

/// Publishes of many versions at the same time, to a strict package. A client
/// that looks all the time never sees a version appear below one that it saw
/// before.
async fn strict_at_the_same_time(index: &Arc<dyn CatalogIndex>, other: &Arc<dyn CatalogIndex>) {
    const VERSIONS: u32 = 16;
    let ns = name(&unique("strict-race"));
    let strict = Versioning::increasing().strict();
    for round in 0..5 {
        let package = name(&format!("blur-{round}"));
        let set = index.set_versioning(&ns, &package, strict).await;
        set.expect("set the rules");
        let publishes: Vec<_> = (1..=VERSIONS)
            .map(|version| {
                let client = if version.is_multiple_of(2) {
                    index
                } else {
                    other
                }
                .clone();
                let (ns, package) = (ns.clone(), package.clone());
                tokio::spawn(
                    async move { publish(&*client, &ns, &package, &version.to_string()).await },
                )
            })
            .collect();
        let mut seen = BTreeSet::new();
        loop {
            let ended = publishes.iter().all(|publish| publish.is_finished());
            let now = index.package(&ns, &package).await.expect("package");
            let now: BTreeSet<u32> = versions(&now.versions, package.as_str())
                .iter()
                .map(|(version, _)| version.parse().expect("a number"))
                .collect();
            let highest = seen.last().copied().unwrap_or(0);
            for version in now.difference(&seen) {
                assert!(*version > highest, "{version} came after {highest}");
            }
            seen = now;
            if ended {
                break;
            }
        }
        let mut published = BTreeSet::new();
        for (version, publish) in (1..).zip(publishes) {
            match publish.await.expect("task") {
                Ok(_) => {
                    published.insert(version);
                }
                Err(CatalogError::VersionNotHigher { .. }) => {}
                Err(e) => panic!("publish {version}: {e}"),
            }
        }
        assert_eq!(seen, published);
        assert!(seen.contains(&VERSIONS), "nothing is higher than the last");
    }
}

/// A new scheme and a publish that does not fit it, at the same time: one of
/// the two fails.
async fn scheme_against_publish(index: &Arc<dyn CatalogIndex>, other: &Arc<dyn CatalogIndex>) {
    let ns = name(&unique("scheme-race"));
    for round in 0..20 {
        let package = name(&format!("blur-{round}"));
        let (client, target) = (index.clone(), (ns.clone(), package.clone()));
        let set = tokio::spawn(async move {
            let increasing = Versioning::increasing();
            client
                .set_versioning(&target.0, &target.1, increasing)
                .await
        });
        let (client, target) = (other.clone(), (ns.clone(), package.clone()));
        let publish =
            tokio::spawn(async move { publish(&*client, &target.0, &target.1, "1.0.0").await });
        match (set.await.expect("task"), publish.await.expect("task")) {
            (Ok(()), Err(CatalogError::VersionScheme { .. }))
            | (Err(CatalogError::VersionScheme { .. }), Ok(_)) => {}
            other => panic!("expected one of the two to win, got {other:?}"),
        }
    }
}

/// An activate and a remove of one version at the same time: the active version
/// always exists.
async fn activate_against_remove(index: &Arc<dyn CatalogIndex>, other: &Arc<dyn CatalogIndex>) {
    let ns = name(&unique("active-race"));
    let blur = name("blur");
    let old = entry(&ns, "blur", "1.0.0", "old");
    index.publish(&old).await.expect("publish");
    for round in 0..20 {
        index.activate(&old.id).await.expect("activate the old one");
        let new = entry(&ns, "blur", &format!("2.{round}.0"), "new");
        index.publish(&new).await.expect("publish");
        let (activator, id) = (index.clone(), new.id.clone());
        let activate = tokio::spawn(async move { activator.activate(&id).await });
        let (remover, id) = (other.clone(), new.id.clone());
        let remove = tokio::spawn(async move { remover.remove(&id).await });
        let results = (activate.await.expect("task"), remove.await.expect("task"));
        let expected = match results {
            (Ok(()), Err(CatalogError::VersionActive { .. })) => &new.id,
            (Err(CatalogError::VersionNotFound { .. }), Ok(())) => &old.id,
            other => panic!("expected one of the two to win, got {other:?}"),
        };
        let active = index.resolve(&ns, &blur, None).await.expect("active");
        assert_eq!(active.id, *expected);
    }
}

async fn namespaces(index: &dyn CatalogIndex) {
    let (a, b) = (name(&unique("tenant-a")), name(&unique("tenant-b")));
    let blur = name("blur");
    let in_a = entry(&a, "blur", "1.0.0", "of a");
    let in_b = entry(&b, "blur", "1.0.0", "of b");
    index.publish(&in_a).await.expect("publish in a");
    index.activate(&in_a.id).await.expect("activate in a");
    assert!(index.list(&b).await.expect("list b").is_empty());
    assert_error!(
        index.resolve(&b, &blur, None).await,
        CatalogError::PackageNotFound { .. }
    );
    index.publish(&in_b).await.expect("publish in b");
    assert_error!(
        index.resolve(&b, &blur, None).await,
        CatalogError::NoActiveVersion { .. }
    );
    index.remove(&in_b.id).await.expect("remove in b");
    let got = index.resolve(&a, &blur, None).await.expect("a is the same");
    assert_eq!(got.digest, in_a.digest);
    // In use, whatever its namespace is.
    let in_use = index.blobs_in_use().await.expect("blobs in use");
    assert!(in_use.contains(&in_a.archive.digest));
}

/// Names that a storage can mix up stay different.
async fn names(index: &dyn CatalogIndex) {
    let ns = name(&unique("Names"));
    let packages = [
        "blur",
        "Blur",
        "b%6Cur",
        "b_ur",
        "blur.json",
        "é",
        "e\u{301}",
    ];
    let versions = ["1.0.0", "1.0.0-RC.1", "1.0.0-rc.1", "1.0.0+b.1", "1.0.1"];
    for package in packages {
        for version in versions {
            let content = format!("{package} {version}");
            let published = index
                .publish(&entry(&ns, package, version, &content))
                .await
                .expect("publish");
            assert_eq!(published, Published::New, "{content}");
        }
    }
    let list = index.list(&ns).await.expect("list");
    assert_eq!(list.len(), packages.len() * versions.len());
    for package in packages {
        for version in versions {
            let got = index
                .resolve(&ns, &name(package), Some(&name(version)))
                .await
                .expect("resolve");
            let content = format!("{package} {version}");
            assert_eq!(got.digest, Digest::of(content.as_bytes()));
        }
    }
}

async fn changes_at_the_same_time(index: &Arc<dyn CatalogIndex>, other: &Arc<dyn CatalogIndex>) {
    const CLIENTS: usize = 8;
    let ns = name(&unique("race"));
    let client = |i: usize| if i.is_multiple_of(2) { index } else { other }.clone();

    // One version, different content: one wins.
    let publishes: Vec<_> = (0..CLIENTS)
        .map(|i| {
            let (index, entry) = (client(i), entry(&ns, "blur", "1.0.0", &format!("by {i}")));
            tokio::spawn(async move { (index.publish(&entry).await, entry.digest) })
        })
        .collect();
    let mut winners = Vec::new();
    for publish in publishes {
        match publish.await.expect("task") {
            (Ok(Published::New), digest) => winners.push(digest),
            (Err(CatalogError::VersionExists { .. }), _) => {}
            (other, _) => panic!("expected one winner, got {other:?}"),
        }
    }
    assert_eq!(winners.len(), 1, "one publish wins");
    let id = PackageId {
        namespace: ns.clone(),
        name: name("blur"),
        version: name("1.0.0"),
    };
    let got = index
        .resolve(&ns, &id.name, Some(&id.version))
        .await
        .expect("resolve");
    assert_eq!(got.digest, winners[0]);

    // Different versions, and different builds of one version: none is lost.
    let changes: Vec<_> = (0..CLIENTS)
        .map(|i| {
            let (index, id) = (client(i), id.clone());
            let version = entry(&ns, "blur", &format!("2.{i}.0"), "x");
            tokio::spawn(async move {
                index.publish(&version).await?;
                let build = build(&format!("platform-{i}"), 600, "x");
                index.add_build(&id, &build).await?;
                index.activate(&version.id).await
            })
        })
        .collect();
    for change in changes {
        change
            .await
            .expect("task")
            .expect("a change at the same time");
    }
    let list = index.list(&ns).await.expect("list");
    let versions = versions(&list, "blur");
    assert_eq!(versions.len(), 1 + CLIENTS, "no version is lost");
    assert_eq!(versions.iter().filter(|(_, active)| *active).count(), 1);
    let got = index
        .resolve(&ns, &id.name, Some(&id.version))
        .await
        .expect("resolve");
    let platforms: BTreeSet<_> = got.builds.iter().map(|b| &b.platform).collect();
    assert_eq!(platforms.len(), CLIENTS, "no build is lost");
}
