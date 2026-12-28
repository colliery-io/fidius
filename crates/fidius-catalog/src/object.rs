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

//! The index and the bytes in an object store: S3, Google Cloud Storage, Azure
//! or another one that the `object_store` crate supports.
//!
//! The host makes and configures the client, and gives a key prefix. The host
//! must use the same `object_store` (0.14) as this crate: with another one, its
//! client is a different type. The `aws`, `gcp` or `azure` feature of that crate
//! is for the host to turn on; this crate adds no cloud client.
//!
//! # Keys
//!
//! `<prefix>/index/<namespace>/<package>.json` has all versions of a package,
//! and `<prefix>/blobs/<hex>` has bytes, by their SHA-256 digest. In a name,
//! each byte that is not a lowercase letter, a digit, `-`, `_` or an inner dot
//! is `%XX`.
//!
//! # Conditional writes
//!
//! A change of the index reads the object of the package, and writes it only if
//! no other client changed it since. So the index needs a store with
//! conditional writes. Before its first change, each [`ObjectIndex`] tests this
//! with a small object, `<prefix>/index/.test-<random>`, and refuses a store
//! that ignores the condition ([`CatalogError::NoConditionalWrites`]). It then
//! deletes the object. If it cannot, the object stays, and does no harm.
//!
//! The [`ObjectBlobStore`] needs no conditional writes, so it also works with a
//! store that has none, and a different index.
//!
//! # Rights
//!
//! A host that only loads needs to read and to list; it writes nothing. A host
//! that changes the catalog also needs to write. A host that prunes also needs
//! to delete.
//!
//! # Limits
//!
//! - A list reads one object for each package, 16 at a time. With 50 ms for
//!   each read, a list of 1000 packages takes about 3.5 s. For a large
//!   catalog, use the Postgres index with this blob store. A prune reads each
//!   namespace like this, one after the other.
//! - When a change fails with a network error, the store can have done it. Look
//!   before you do it again.
//! - No object store checks the age of an object and deletes it in one step.
//!   So a put between the two can lose its bytes. The gap is the time of one
//!   request.
//! - The age of the bytes is the time of the store against the clock of the
//!   host. A clock that is wrong by some minutes does not matter for a prune
//!   with an age of hours.

use std::collections::BTreeSet;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use object_store::path::Path;
use object_store::{
    Error as StoreError, ObjectStore, ObjectStoreExt, PutMode, PutOptions, UpdateVersion,
};
use tokio::sync::OnceCell;

use crate::record::{
    blobs_of_packages, decode_name, decode_namespace, encode_name, list_packages, PackageRecord,
    StoredPackage,
};
use crate::{
    BlobRef, BlobStore, Build, CatalogError, CatalogIndex, Digest, Entry, Listed, Name, Package,
    PackageId, Published, Versioning,
};

/// How many objects a list reads at the same time.
const READS_AT_ONCE: usize = 16;

/// How many times a change is tried when other clients change the same package.
const TRIES: u32 = 30;

fn failed(action: &str, path: &Path) -> impl FnOnce(StoreError) -> CatalogError {
    let action = format!("{action} the object {path}");
    move |e| CatalogError::storage(action, e)
}

/// The path of `parts` under the prefix of the host. The parts are encoded
/// already.
fn object_path(prefix: &Path, parts: &[&str]) -> Result<Path, CatalogError> {
    let mut key = prefix.to_string();
    for part in parts {
        if !key.is_empty() {
            key.push('/');
        }
        key.push_str(part);
    }
    Path::parse(&key).map_err(|e| CatalogError::storage(format!("use the key {key}"), e))
}

/// Read an object. `None` when it does not exist.
async fn read(
    store: &dyn ObjectStore,
    path: &Path,
) -> Result<Option<(Bytes, UpdateVersion)>, CatalogError> {
    let result = match store.get(path).await {
        Ok(result) => result,
        Err(StoreError::NotFound { .. }) => return Ok(None),
        Err(e) => return Err(failed("read", path)(e)),
    };
    let version = UpdateVersion {
        e_tag: result.meta.e_tag.clone(),
        version: result.meta.version.clone(),
    };
    let bytes = result.bytes().await.map_err(failed("read", path))?;
    Ok(Some((bytes, version)))
}

/// Write an object if it is still at `version`, or if it does not exist when
/// that is `None`. Gives whether it wrote.
async fn write_if(
    store: &dyn ObjectStore,
    path: &Path,
    bytes: Vec<u8>,
    version: Option<UpdateVersion>,
) -> Result<bool, CatalogError> {
    if matches!(&version, Some(v) if v.e_tag.is_none() && v.version.is_none()) {
        // The store does not tell one state of an object from the next.
        return Err(CatalogError::NoConditionalWrites);
    }
    let options = PutOptions::from(version.map_or(PutMode::Create, PutMode::Update));
    match store.put_opts(path, bytes.into(), options).await {
        Ok(_) => Ok(true),
        Err(StoreError::AlreadyExists { .. } | StoreError::Precondition { .. }) => Ok(false),
        Err(StoreError::NotImplemented { .. } | StoreError::NotSupported { .. }) => {
            Err(CatalogError::NoConditionalWrites)
        }
        Err(e) => Err(failed("write", path)(e)),
    }
}

/// Wait before try number `n`, for a time that is different for each client.
async fn back_off(n: u32) {
    let limit = 5u64 << n.min(6);
    tokio::time::sleep(Duration::from_millis(random() % limit)).await;
}

fn random() -> u64 {
    // The keys of a new `RandomState` are random.
    RandomState::new().hash_one(())
}

/// Delete an object that can be gone already.
async fn delete(store: &dyn ObjectStore, path: &Path) -> Result<(), CatalogError> {
    match store.delete(path).await {
        Ok(()) | Err(StoreError::NotFound { .. }) => Ok(()),
        Err(e) => Err(failed("delete", path)(e)),
    }
}

/// A [`CatalogIndex`] in an object store.
#[derive(Debug, Clone)]
pub struct ObjectIndex {
    store: Arc<dyn ObjectStore>,
    prefix: Path,
    /// Set when the store has passed the test of its conditional writes.
    tested: Arc<OnceCell<()>>,
}

impl ObjectIndex {
    /// Keep the index under `prefix` in `store`. An empty prefix is the root.
    /// `/` separates its parts. [`Path`] encodes some characters of a text, so
    /// use letters, digits, `-`, `_` and `.` only.
    pub fn new(store: Arc<dyn ObjectStore>, prefix: impl Into<Path>) -> Self {
        Self {
            store,
            prefix: prefix.into(),
            tested: Arc::default(),
        }
    }

    fn path(&self, namespace: &Name, name: &Name) -> Result<Path, CatalogError> {
        let file = format!("{}.json", encode_name(name));
        object_path(&self.prefix, &["index", &encode_name(namespace), &file])
    }

    /// Fail when the store does not keep to the conditions of a write. Some
    /// stores with the interface of S3 ignore them, and a change would then
    /// be lost with no error.
    async fn test_conditional_writes(&self) -> Result<(), CatalogError> {
        let name = format!(".test-{:016x}", random());
        let path = object_path(&self.prefix, &["index", &name])?;
        let store = &*self.store;
        // The answer to a good write can be lost, and the client then tries
        // again and sees a conflict. So look at the content, not at the answer.
        let test = async {
            write_if(store, &path, b"1".to_vec(), None).await?;
            let refused = !write_if(store, &path, b"2".to_vec(), None).await?;
            let Some((first, version)) = read(store, &path).await? else {
                return Ok(false);
            };
            write_if(store, &path, b"3".to_vec(), Some(version.clone())).await?;
            let stale_refused = !write_if(store, &path, b"4".to_vec(), Some(version)).await?;
            let last = read(store, &path).await?;
            Ok(refused
                && stale_refused
                && first == "1"
                && last.is_some_and(|(last, _)| last == "3"))
        };
        let passed: Result<bool, CatalogError> = test.await;
        // Without the right to delete, the object stays.
        let _ = delete(store, &path).await;
        if passed? {
            Ok(())
        } else {
            Err(CatalogError::NoConditionalWrites)
        }
    }

    /// The record of a package, or an empty one, and its version in the store.
    async fn read(
        &self,
        namespace: &Name,
        name: &Name,
    ) -> Result<(PackageRecord, Option<UpdateVersion>), CatalogError> {
        let path = self.path(namespace, name)?;
        let Some((json, version)) = read(&*self.store, &path).await? else {
            return Ok((PackageRecord::new(), None));
        };
        let record =
            PackageRecord::from_json(&json).map_err(|reason| CatalogError::BrokenEntry {
                namespace: namespace.to_string(),
                name: name.to_string(),
                reason: format!("{path}: {reason}"),
            })?;
        Ok((record, Some(version)))
    }

    /// Change the record of a package. `change` gives its result, and whether
    /// it changed the record. It runs again when another client was faster.
    async fn update<T>(
        &self,
        namespace: &Name,
        name: &Name,
        change: impl Fn(&mut PackageRecord) -> Result<(T, bool), CatalogError> + Send,
    ) -> Result<T, CatalogError> {
        self.tested
            .get_or_try_init(|| self.test_conditional_writes())
            .await?;
        let path = self.path(namespace, name)?;
        // The last write of this change, and its result.
        let mut written: Option<(String, T)> = None;
        for n in 0..TRIES {
            let (mut record, version) = self.read(namespace, name).await?;
            // The store did the write, and its answer was lost.
            if let Some((_, result)) = written.take_if(|(id, _)| record.has_write(id)) {
                return Ok(result);
            }
            let (result, changed) = change(&mut record)?;
            if !changed {
                return Ok(result);
            }
            let id = format!("{:016x}", random());
            record.mark_write(&id);
            if write_if(&*self.store, &path, record.to_json()?, version).await? {
                return Ok(result);
            }
            written = Some((id, result));
            back_off(n).await;
        }
        Err(CatalogError::Busy {
            name: name.to_string(),
        })
    }

    /// The names of the packages in a namespace. An object that is not of the
    /// index gives its file name.
    async fn package_names(
        &self,
        namespace: &str,
    ) -> Result<Vec<Result<Name, String>>, CatalogError> {
        let dir = object_path(&self.prefix, &["index", namespace])?;
        let found = self.store.list_with_delimiter(Some(&dir)).await;
        let found = found.map_err(failed("list", &dir))?;
        Ok(found
            .objects
            .iter()
            .filter_map(|o| o.location.filename())
            .filter(|file| !file.starts_with('.'))
            .map(|file| {
                let name = file.strip_suffix(".json").and_then(decode_name);
                name.ok_or_else(|| file.to_string())
            })
            .collect())
    }

    /// Read the record of each package.
    async fn records(&self, namespace: &Name) -> Result<Vec<StoredPackage>, CatalogError> {
        let packages = self.package_names(&encode_name(namespace)).await?;
        futures::stream::iter(packages)
            .map(|package| async {
                let name = match package {
                    Ok(name) => name,
                    Err(file) => {
                        let reason = format!("{file} is not of the index");
                        return Ok(StoredPackage {
                            name: file,
                            record: Err(reason),
                        });
                    }
                };
                let record = match self.read(namespace, &name).await {
                    Ok((record, _)) => Ok(record),
                    Err(CatalogError::BrokenEntry { reason, .. }) => Err(reason),
                    Err(e) => return Err(e),
                };
                Ok(StoredPackage {
                    name: name.to_string(),
                    record: record.map(|record| (name, record)),
                })
            })
            .buffer_unordered(READS_AT_ONCE)
            .try_collect()
            .await
    }
}

#[async_trait]
impl CatalogIndex for ObjectIndex {
    async fn publish(&self, entry: &Entry) -> Result<Published, CatalogError> {
        self.update(&entry.id.namespace, &entry.id.name, |record| {
            let published = record.publish(entry)?;
            Ok((published, published == Published::New))
        })
        .await
    }

    async fn add_build(&self, id: &PackageId, build: &Build) -> Result<(), CatalogError> {
        self.update(&id.namespace, &id.name, |record| {
            Ok(((), record.add_build(id, build)?))
        })
        .await
    }

    async fn list(&self, namespace: &Name) -> Result<Vec<Listed>, CatalogError> {
        Ok(list_packages(self.records(namespace).await?, namespace))
    }

    async fn resolve(
        &self,
        namespace: &Name,
        name: &Name,
        version: Option<&Name>,
    ) -> Result<Entry, CatalogError> {
        let (record, _) = self.read(namespace, name).await?;
        record.resolve(namespace, name, version)
    }

    async fn activate(&self, id: &PackageId) -> Result<(), CatalogError> {
        self.update(&id.namespace, &id.name, |record| {
            Ok((record.activate(id)?, true))
        })
        .await
    }

    async fn deactivate(&self, namespace: &Name, name: &Name) -> Result<(), CatalogError> {
        self.update(namespace, name, |record| {
            Ok((record.deactivate(name)?, true))
        })
        .await
    }

    async fn remove(&self, id: &PackageId) -> Result<(), CatalogError> {
        self.update(&id.namespace, &id.name, |record| {
            Ok((record.remove(id)?, true))
        })
        .await
    }

    async fn package(&self, namespace: &Name, name: &Name) -> Result<Package, CatalogError> {
        let (record, _) = self.read(namespace, name).await?;
        Ok(record.package(namespace, name))
    }

    async fn set_versioning(
        &self,
        namespace: &Name,
        name: &Name,
        versioning: Versioning,
    ) -> Result<(), CatalogError> {
        self.update(namespace, name, |record| {
            Ok((record.set_versioning(name, versioning)?, true))
        })
        .await
    }

    async fn blobs_in_use(&self) -> Result<BTreeSet<Digest>, CatalogError> {
        let dir = object_path(&self.prefix, &["index"])?;
        let found = self.store.list_with_delimiter(Some(&dir)).await;
        let found = found.map_err(failed("list", &dir))?;
        // No change deletes the object of a package. So an index with none was
        // never used: a wrong prefix must not look like an empty index.
        if found.common_prefixes.is_empty() {
            let missing = format!("no package was ever published under {dir}");
            return Err(CatalogError::storage("read the index", missing));
        }
        let mut blobs = BTreeSet::new();
        for path in &found.common_prefixes {
            let folder = path.filename().unwrap_or_default();
            let namespace = decode_namespace(folder, path.as_ref())?;
            blobs_of_packages(self.records(&namespace).await?, &namespace, &mut blobs)?;
        }
        Ok(blobs)
    }
}

/// A [`BlobStore`] in an object store: one object for each blob.
#[derive(Debug, Clone)]
pub struct ObjectBlobStore {
    store: Arc<dyn ObjectStore>,
    prefix: Path,
}

impl ObjectBlobStore {
    /// Keep the bytes under `prefix` in `store`. An empty prefix is the root.
    /// It can be the prefix of an [`ObjectIndex`].
    pub fn new(store: Arc<dyn ObjectStore>, prefix: impl Into<Path>) -> Self {
        Self {
            store,
            prefix: prefix.into(),
        }
    }

    fn path(&self, digest: &Digest) -> Result<Path, CatalogError> {
        object_path(&self.prefix, &["blobs", &digest.to_hex()])
    }
}

/// Check bytes off the async threads.
async fn check(digest: &Digest, bytes: &Bytes) -> Result<(), CatalogError> {
    let (digest, bytes) = (*digest, bytes.clone());
    crate::files::blocking(move || digest.check(&bytes)).await
}

#[async_trait]
impl BlobStore for ObjectBlobStore {
    async fn put(&self, digest: &Digest, bytes: Bytes) -> Result<(), CatalogError> {
        check(digest, &bytes).await?;
        let path = self.path(digest)?;
        // Also when the object is there: it gets a new time for `delete_older`.
        let put = self.store.put(&path, bytes.into()).await;
        put.map_err(failed("write", &path))?;
        Ok(())
    }

    async fn get(&self, digest: &Digest) -> Result<Bytes, CatalogError> {
        let object = read(&*self.store, &self.path(digest)?).await?;
        let (bytes, _) = object.ok_or(CatalogError::BlobNotFound(*digest))?;
        check(digest, &bytes).await?;
        Ok(bytes)
    }

    async fn delete(&self, digest: &Digest) -> Result<(), CatalogError> {
        delete(&*self.store, &self.path(digest)?).await
    }

    async fn delete_older(&self, digest: &Digest, min_age: Duration) -> Result<bool, CatalogError> {
        let path = self.path(digest)?;
        let meta = match self.store.head(&path).await {
            Ok(meta) => meta,
            Err(StoreError::NotFound { .. }) => return Ok(false),
            Err(e) => return Err(failed("read", &path)(e)),
        };
        // A time in the future is not old.
        let modified = SystemTime::from(meta.last_modified);
        let age = modified.elapsed().unwrap_or_default();
        if age < min_age {
            return Ok(false);
        }
        delete(&*self.store, &path).await?;
        Ok(true)
    }

    async fn list(&self) -> Result<Vec<BlobRef>, CatalogError> {
        let dir = object_path(&self.prefix, &["blobs"])?;
        let objects: Vec<_> = self
            .store
            .list(Some(&dir))
            .try_collect()
            .await
            .map_err(failed("list", &dir))?;
        Ok(objects
            .iter()
            .filter_map(|object| {
                Some(BlobRef {
                    digest: Digest::from_hex(object.location.filename()?)?,
                    size: object.size,
                })
            })
            .collect())
    }
}
