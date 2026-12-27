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
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;

use crate::record::{decode_name, encode_name, PackageRecord};
use crate::{
    BlobRef, BlobStore, Build, CatalogError, CatalogIndex, Digest, Entry, Listed, Name, PackageId,
    Published,
};

/// The names of the backend never start with a dot, so these cannot clash.
const LOCK: &str = ".lock";
const TEMPORARY: &str = ".tmp-";

/// Run blocking file work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CatalogError> + Send + 'static,
) -> Result<T, CatalogError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CatalogError::storage("run file work", e))?
}

fn failed(action: &str, path: &Path) -> impl FnOnce(io::Error) -> CatalogError {
    let action = format!("{action} {}", path.display());
    move |e| CatalogError::storage(action, e)
}

/// Put the names in a folder on the disk. Without it, a power loss can undo a
/// rename or a new folder.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Make a folder and its parents, on the disk.
fn make_dir(dir: &Path) -> Result<(), CatalogError> {
    if dir.is_dir() {
        return Ok(());
    }
    let parent = match dir.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    make_dir(parent)?;
    match fs::create_dir(dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(e),
        _ => sync_dir(parent),
    }
    .map_err(failed("make the folder", dir))
}

/// Lock `dir` until the file drops. Makes the folder.
fn lock(dir: &Path) -> Result<File, CatalogError> {
    make_dir(dir)?;
    let path = dir.join(LOCK);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(failed("open", &path))?;
    file.lock().map_err(failed("lock", &path))?;
    Ok(file)
}

/// Write `bytes` to a temporary file in `dir`, on the disk.
fn write_temporary(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, CatalogError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMPORARY);
    // Like a normal new file: a host with a different user can read the store
    // when the umask allows it.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let write = || {
        let mut file = builder.tempfile_in(dir)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        Ok(file)
    };
    write().map_err(failed("write a file in", dir))
}

/// Give a temporary file its name, in one step.
fn persist(file: tempfile::NamedTempFile, path: &Path) -> Result<(), CatalogError> {
    file.persist(path)
        .map_err(|e| failed("write", path)(e.error))?;
    path.parent()
        .map_or(Ok(()), sync_dir)
        .map_err(failed("write", path))
}

/// The files or folders in `dir`, by name. Empty when it does not exist. Leaves
/// out the files that start with a dot.
fn read_dir(dir: &Path) -> Result<Vec<(String, PathBuf)>, CatalogError> {
    let list = match fs::read_dir(dir) {
        Ok(list) => list,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed("read", dir)(e)),
    };
    let mut found = Vec::new();
    for item in list {
        let item = item.map_err(failed("read", dir))?;
        let name = item.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            found.push((name, item.path()));
        }
    }
    found.sort();
    Ok(found)
}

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

/// Gives whether the file was there.
fn delete_file(path: &Path) -> Result<bool, CatalogError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failed("delete", path)(e)),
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
            let modified = match fs::metadata(&path).and_then(|m| m.modified()) {
                Ok(modified) => modified,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(failed("read", &path)(e)),
            };
            // A time in the future is not old.
            let age = modified.elapsed().unwrap_or_default();
            if age < min_age {
                return Ok(false);
            }
            delete_file(&path)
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
