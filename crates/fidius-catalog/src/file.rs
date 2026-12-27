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

//! The index and the bytes in local folders.
//!
//! A write goes to a temporary file that is then renamed, so a crash leaves
//! the old file or the new one. A lock file makes changes by several threads
//! or processes wait for each other. A read does not wait.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;

use crate::files::{
    age, blocking, delete_file, failed, lock, make_dir, persist, read_dir, write_temporary,
    TEMPORARY,
};
use crate::record::{decode_name, encode_name, PackageRecord};
use crate::{
    BlobRef, BlobStore, Build, CatalogError, CatalogIndex, Digest, Entry, Listed, Name, PackageId,
    Published,
};

/// One file of the index.
struct StoredPackage {
    /// The name of the package, or the file name when it is not of a package.
    name: String,
    /// What the file has, or why it cannot be read.
    record: Result<(Name, PackageRecord), String>,
}

/// A [`CatalogIndex`] in a local folder: one JSON file for each package.
///
/// Hosts on one machine can share the folder. A network file system must
/// support file locks.
#[derive(Debug, Clone)]
pub struct FileIndex {
    dir: PathBuf,
}

impl FileIndex {
    /// Use `dir`. The first write makes it.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, namespace: &Name, name: &Name) -> PathBuf {
        self.dir
            .join(encode_name(namespace))
            .join(format!("{}.json", encode_name(name)))
    }

    /// The record of a package, or an empty one.
    fn read(&self, namespace: &Name, name: &Name) -> Result<PackageRecord, CatalogError> {
        let path = self.path(namespace, name);
        match fs::read(&path) {
            Ok(json) => {
                PackageRecord::from_json(&json).map_err(|reason| CatalogError::BrokenEntry {
                    namespace: namespace.to_string(),
                    name: name.to_string(),
                    reason: format!("{}: {reason}", path.display()),
                })
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(PackageRecord::new()),
            Err(e) => Err(failed("read", &path)(e)),
        }
    }

    /// Change the record of a package. `change` gives its result, and whether
    /// it changed the record.
    async fn update<T: Send + 'static>(
        &self,
        namespace: &Name,
        name: &Name,
        change: impl FnOnce(&mut PackageRecord) -> Result<(T, bool), CatalogError> + Send + 'static,
    ) -> Result<T, CatalogError> {
        let (index, namespace, name) = (self.clone(), namespace.clone(), name.clone());
        blocking(move || {
            let _lock = lock(&index.dir)?;
            let mut record = index.read(&namespace, &name)?;
            let (result, changed) = change(&mut record)?;
            if changed {
                let path = index.path(&namespace, &name);
                let dir = index.dir.join(encode_name(&namespace));
                make_dir(&dir)?;
                persist(write_temporary(&dir, &record.to_json()?)?, &path)?;
            }
            Ok(result)
        })
        .await
    }

    fn packages(&self, namespace: &Name) -> Result<Vec<StoredPackage>, CatalogError> {
        let files = read_dir(&self.dir.join(encode_name(namespace)))?;
        Ok(files
            .into_iter()
            .map(|(file, path)| {
                let Some(name) = file.strip_suffix(".json").and_then(decode_name) else {
                    return StoredPackage {
                        name: file,
                        record: Err(format!("{} is not of the index", path.display())),
                    };
                };
                let record = self.read(namespace, &name).map_err(|e| match e {
                    CatalogError::BrokenEntry { reason, .. } => reason,
                    e => e.to_string(),
                });
                StoredPackage {
                    name: name.to_string(),
                    record: record.map(|record| (name, record)),
                }
            })
            .collect())
    }
}

#[async_trait]
impl CatalogIndex for FileIndex {
    async fn publish(&self, entry: &Entry) -> Result<Published, CatalogError> {
        let new = entry.clone();
        self.update(&entry.id.namespace, &entry.id.name, move |record| {
            let published = record.publish(&new)?;
            Ok((published, published == Published::New))
        })
        .await
    }

    async fn add_build(&self, id: &PackageId, build: &Build) -> Result<(), CatalogError> {
        let (target, build) = (id.clone(), build.clone());
        self.update(&id.namespace, &id.name, move |record| {
            Ok(((), record.add_build(&target, &build)?))
        })
        .await
    }

    async fn list(&self, namespace: &Name) -> Result<Vec<Listed>, CatalogError> {
        let (index, namespace) = (self.clone(), namespace.clone());
        blocking(move || {
            let mut list = Vec::new();
            for StoredPackage { name, record } in index.packages(&namespace)? {
                match record {
                    Ok((name, record)) => list.extend(record.list(&namespace, &name)),
                    Err(reason) => list.push(Listed {
                        name,
                        version: None,
                        active: false,
                        entry: Err(reason),
                    }),
                }
            }
            list.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
            Ok(list)
        })
        .await
    }

    async fn resolve(
        &self,
        namespace: &Name,
        name: &Name,
        version: Option<&Name>,
    ) -> Result<Entry, CatalogError> {
        let index = self.clone();
        let (namespace, name, version) = (namespace.clone(), name.clone(), version.cloned());
        blocking(move || {
            index
                .read(&namespace, &name)?
                .resolve(&namespace, &name, version.as_ref())
        })
        .await
    }

    async fn activate(&self, id: &PackageId) -> Result<(), CatalogError> {
        let target = id.clone();
        self.update(&id.namespace, &id.name, move |record| {
            Ok((record.activate(&target)?, true))
        })
        .await
    }

    async fn deactivate(&self, namespace: &Name, name: &Name) -> Result<(), CatalogError> {
        let target = name.clone();
        self.update(namespace, name, move |record| {
            Ok((record.deactivate(&target)?, true))
        })
        .await
    }

    async fn remove(&self, id: &PackageId) -> Result<(), CatalogError> {
        let target = id.clone();
        self.update(&id.namespace, &id.name, move |record| {
            Ok((record.remove(&target)?, true))
        })
        .await
    }

    async fn blobs_in_use(&self) -> Result<BTreeSet<Digest>, CatalogError> {
        let index = self.clone();
        blocking(move || {
            // With no folder, each blob would look unused: a wrong path or a
            // volume that is not mounted must not empty the store.
            if !index.dir.is_dir() {
                let missing = std::io::Error::from(ErrorKind::NotFound);
                return Err(failed("read", &index.dir)(missing));
            }
            // A scan of a folder can miss a file that a write replaces.
            let _lock = lock(&index.dir)?;
            let mut blobs = BTreeSet::new();
            for (dir, path) in read_dir(&index.dir)? {
                let broken = |name, reason| CatalogError::BrokenEntry {
                    namespace: dir.clone(),
                    name,
                    reason,
                };
                let Some(namespace) = decode_name(&dir) else {
                    let reason = format!("{} is not of the index", path.display());
                    return Err(broken(String::new(), reason));
                };
                for StoredPackage { name, record } in index.packages(&namespace)? {
                    let (name, record) = record.map_err(|reason| broken(name, reason))?;
                    record.blobs(&namespace, &name, &mut blobs)?;
                }
            }
            Ok(blobs)
        })
        .await
    }
}

/// A [`BlobStore`] in a local folder: one file for each blob.
#[derive(Debug, Clone)]
pub struct FileBlobStore {
    dir: PathBuf,
}

impl FileBlobStore {
    /// Use `dir`. The first write makes it.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, digest: &Digest) -> PathBuf {
        let hex = digest.to_hex();
        self.dir.join(&hex[..2]).join(hex)
    }
}

#[async_trait]
impl BlobStore for FileBlobStore {
    async fn put(&self, digest: &Digest, bytes: Bytes) -> Result<(), CatalogError> {
        let (store, digest) = (self.clone(), *digest);
        blocking(move || {
            digest.check(&bytes)?;
            let path = store.path(&digest);
            let dir = path.parent().unwrap_or(&store.dir);
            make_dir(dir)?;
            // Also when the file is there: it can be damaged, and its time
            // must be new for `delete_older`.
            let file = write_temporary(dir, &bytes)?;
            let _lock = lock(&store.dir)?;
            file.as_file()
                .set_modified(SystemTime::now())
                .map_err(failed("write", &path))?;
            persist(file, &path)
        })
        .await
    }

    async fn get(&self, digest: &Digest) -> Result<Bytes, CatalogError> {
        let (path, digest) = (self.path(digest), *digest);
        blocking(move || {
            let bytes = fs::read(&path).map_err(|e| match e.kind() {
                ErrorKind::NotFound => CatalogError::BlobNotFound(digest),
                _ => failed("read", &path)(e),
            })?;
            digest.check(&bytes)?;
            Ok(bytes.into())
        })
        .await
    }

    async fn delete(&self, digest: &Digest) -> Result<(), CatalogError> {
        let (store, path) = (self.clone(), self.path(digest));
        blocking(move || {
            let _lock = lock(&store.dir)?;
            delete_file(&path).map(|_| ())
        })
        .await
    }

    async fn delete_older(&self, digest: &Digest, min_age: Duration) -> Result<bool, CatalogError> {
        let (store, path) = (self.clone(), self.path(digest));
        blocking(move || {
            // The lock keeps a put from giving the file a new time between the
            // check and the delete.
            let _lock = lock(&store.dir)?;
            if age(&path)?.is_none_or(|age| age < min_age) {
                return Ok(false);
            }
            delete_file(&path)
        })
        .await
    }

    async fn clean_up(&self, min_age: Duration) -> Result<(), CatalogError> {
        let store = self.clone();
        blocking(move || {
            for (_, dir) in read_dir(&store.dir)? {
                for item in fs::read_dir(&dir).map_err(failed("read", &dir))? {
                    let path = item.map_err(failed("read", &dir))?.path();
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    if name.starts_with(TEMPORARY) && age(&path)?.is_some_and(|a| a >= min_age) {
                        delete_file(&path)?;
                    }
                }
            }
            Ok(())
        })
        .await
    }

    async fn list(&self) -> Result<Vec<BlobRef>, CatalogError> {
        let store = self.clone();
        blocking(move || {
            let mut blobs = Vec::new();
            for (_, dir) in read_dir(&store.dir)? {
                for (hex, path) in read_dir(&dir)? {
                    let Some(digest) = Digest::from_hex(&hex) else {
                        continue; // Not a file of the store.
                    };
                    match fs::metadata(&path) {
                        Ok(m) => blobs.push(BlobRef {
                            digest,
                            size: m.len(),
                        }),
                        Err(e) if e.kind() == ErrorKind::NotFound => {}
                        Err(e) => return Err(failed("read", &path)(e)),
                    }
                }
            }
            Ok(blobs)
        })
        .await
    }
}
