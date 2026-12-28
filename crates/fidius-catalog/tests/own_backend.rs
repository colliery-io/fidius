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

//! A backend that a host writes, with the public API only. It runs the suite,
//! and shows that the blob store works with no index.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use fidius_catalog::{
    testing, BlobRef, BlobStore, Build, CatalogError, CatalogIndex, Digest, Entry, Listed, Name,
    Package, PackageId, Published, Versioning,
};

#[derive(Default)]
struct MemoryBlobs(Mutex<HashMap<Digest, (Bytes, Instant)>>);

#[async_trait]
impl BlobStore for MemoryBlobs {
    async fn put(&self, digest: &Digest, bytes: Bytes) -> Result<(), CatalogError> {
        digest.check(&bytes)?;
        let mut blobs = self.0.lock().unwrap();
        blobs.insert(*digest, (bytes, Instant::now()));
        Ok(())
    }

    async fn get(&self, digest: &Digest) -> Result<Bytes, CatalogError> {
        let blobs = self.0.lock().unwrap();
        let (bytes, _) = blobs
            .get(digest)
            .ok_or(CatalogError::BlobNotFound(*digest))?;
        digest.check(bytes)?;
        Ok(bytes.clone())
    }

    async fn delete(&self, digest: &Digest) -> Result<(), CatalogError> {
        self.0.lock().unwrap().remove(digest);
        Ok(())
    }

    async fn delete_older(&self, digest: &Digest, min_age: Duration) -> Result<bool, CatalogError> {
        let mut blobs = self.0.lock().unwrap();
        let old = blobs
            .get(digest)
            .is_some_and(|(_, put)| put.elapsed() >= min_age);
        if old {
            blobs.remove(digest);
        }
        Ok(old)
    }

    async fn list(&self) -> Result<Vec<BlobRef>, CatalogError> {
        let blobs = self.0.lock().unwrap();
        Ok(blobs.values().map(|(b, _)| BlobRef::of(b)).collect())
    }
}

#[derive(Default)]
struct Stored {
    active: Option<Name>,
    versions: BTreeMap<Name, Entry>,
    removed: BTreeSet<Name>,
    versioning: Versioning,
}

impl Stored {
    fn list(&self, name: &Name) -> Vec<Listed> {
        let listed = |(version, entry): (&Name, &Entry)| Listed {
            name: name.to_string(),
            version: Some(version.to_string()),
            active: self.active.as_ref() == Some(version),
            entry: Ok(entry.clone()),
        };
        self.versions.iter().map(listed).collect()
    }
}

type Packages = BTreeMap<(Name, Name), Stored>;

#[derive(Default)]
struct MemoryIndex(Mutex<Packages>);

impl MemoryIndex {
    fn lock(&self) -> MutexGuard<'_, Packages> {
        self.0.lock().unwrap()
    }
}

fn package<'a>(
    packages: &'a mut Packages,
    namespace: &Name,
    name: &Name,
) -> Result<&'a mut Stored, CatalogError> {
    packages
        .get_mut(&(namespace.clone(), name.clone()))
        .filter(|p| !p.versions.is_empty())
        .ok_or_else(|| CatalogError::PackageNotFound {
            name: name.to_string(),
        })
}

fn no_version(name: &Name, version: &Name) -> CatalogError {
    CatalogError::VersionNotFound {
        name: name.to_string(),
        version: version.to_string(),
    }
}

#[async_trait]
impl CatalogIndex for MemoryIndex {
    async fn publish(&self, entry: &Entry) -> Result<Published, CatalogError> {
        entry.check()?;
        let id = &entry.id;
        let mut packages = self.lock();
        let package = packages
            .entry((id.namespace.clone(), id.name.clone()))
            .or_default();
        match package.versions.get(&id.version) {
            Some(old) if old.digest == entry.digest => Ok(Published::Existing),
            Some(old) => Err(CatalogError::VersionExists {
                id: Box::new(id.clone()),
                published: old.digest,
                offered: entry.digest,
            }),
            None if package.removed.contains(&id.version) => Err(CatalogError::VersionRemoved {
                id: Box::new(id.clone()),
            }),
            None => {
                let earlier = package.versions.keys().chain(&package.removed);
                let earlier = earlier.map(Name::as_str);
                package.versioning.check_new(id, earlier)?;
                package.versions.insert(id.version.clone(), entry.clone());
                Ok(Published::New)
            }
        }
    }

    async fn add_build(&self, id: &PackageId, build: &Build) -> Result<(), CatalogError> {
        let mut packages = self.lock();
        package(&mut packages, &id.namespace, &id.name)?
            .versions
            .get_mut(&id.version)
            .ok_or_else(|| no_version(&id.name, &id.version))?
            .add_build(build)
            .map(|_| ())
    }

    async fn list(&self, namespace: &Name) -> Result<Vec<Listed>, CatalogError> {
        let packages = self.lock();
        Ok(packages
            .iter()
            .filter(|((ns, _), _)| ns == namespace)
            .flat_map(|((_, name), package)| package.list(name))
            .collect())
    }

    async fn resolve(
        &self,
        namespace: &Name,
        name: &Name,
        version: Option<&Name>,
    ) -> Result<Entry, CatalogError> {
        let mut packages = self.lock();
        let package = package(&mut packages, namespace, name)?;
        let version =
            version
                .or(package.active.as_ref())
                .ok_or_else(|| CatalogError::NoActiveVersion {
                    name: name.to_string(),
                })?;
        let entry = package.versions.get(version);
        entry.cloned().ok_or_else(|| no_version(name, version))
    }

    async fn activate(&self, id: &PackageId) -> Result<(), CatalogError> {
        let mut packages = self.lock();
        let package = package(&mut packages, &id.namespace, &id.name)?;
        if !package.versions.contains_key(&id.version) {
            return Err(no_version(&id.name, &id.version));
        }
        package.active = Some(id.version.clone());
        Ok(())
    }

    async fn deactivate(&self, namespace: &Name, name: &Name) -> Result<(), CatalogError> {
        package(&mut self.lock(), namespace, name)?.active = None;
        Ok(())
    }

    async fn remove(&self, id: &PackageId) -> Result<(), CatalogError> {
        let mut packages = self.lock();
        let package = package(&mut packages, &id.namespace, &id.name)?;
        if package.active.as_ref() == Some(&id.version) {
            return Err(CatalogError::VersionActive {
                id: Box::new(id.clone()),
            });
        }
        let removed = package.versions.remove(&id.version);
        removed.ok_or_else(|| no_version(&id.name, &id.version))?;
        package.removed.insert(id.version.clone());
        Ok(())
    }

    async fn package(&self, namespace: &Name, name: &Name) -> Result<Package, CatalogError> {
        let packages = self.lock();
        let stored = packages.get(&(namespace.clone(), name.clone()));
        Ok(Package {
            versioning: stored.map(|p| p.versioning).unwrap_or_default(),
            versions: stored.map(|p| p.list(name)).unwrap_or_default(),
        })
    }

    async fn set_versioning(
        &self,
        namespace: &Name,
        name: &Name,
        versioning: Versioning,
    ) -> Result<(), CatalogError> {
        let mut packages = self.lock();
        let package = packages
            .entry((namespace.clone(), name.clone()))
            .or_default();
        versioning.check_published(name, package.versions.keys().map(Name::as_str))?;
        package.versioning = versioning;
        Ok(())
    }

    async fn blobs_in_use(&self) -> Result<BTreeSet<Digest>, CatalogError> {
        let packages = self.lock();
        Ok(packages
            .values()
            .flat_map(|p| p.versions.values())
            .flat_map(Entry::blobs)
            .collect())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blob_store_of_a_host_passes_with_no_index() {
    let store = Arc::new(MemoryBlobs::default());
    testing::test_blob_store(store.clone(), store).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_index_of_a_host_passes() {
    let index = Arc::new(MemoryIndex::default());
    testing::test_catalog_index(index.clone(), index).await;
}
