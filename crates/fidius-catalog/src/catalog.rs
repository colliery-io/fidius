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

//! The catalog of one namespace.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fidius_core::package::PackageRuntime;

use crate::cache::Cache;
use crate::files::blocking;
use crate::{BlobRef, BlobStore, CatalogError, CatalogIndex, Digest, Listed, Name, PackageId};

/// The plugins of one namespace, in an index and a blob store.
///
/// ```ignore
/// let catalog = Catalog::builder()
///     .namespace("default")
///     .index(FileIndex::new("/var/lib/my-host/index"))
///     .blobs(FileBlobStore::new("/var/lib/my-host/blobs"))
///     .cache("/var/cache/my-host/plugins")
///     .build()?;
/// for plugin in catalog.list(&ListFilter::default()).await? {
///     println!("{} {:?}", plugin.name, plugin.version);
/// }
/// ```
#[derive(Clone)]
pub struct Catalog {
    namespace: Name,
    index: Arc<dyn CatalogIndex>,
    blobs: Arc<dyn BlobStore>,
    cache: Cache,
}

/// Makes a [`Catalog`]. Each setting is required.
#[derive(Default)]
pub struct CatalogBuilder {
    namespace: Option<String>,
    index: Option<Arc<dyn CatalogIndex>>,
    blobs: Option<Arc<dyn BlobStore>>,
    cache: Option<PathBuf>,
}

impl CatalogBuilder {
    /// The namespace. It separates the tenants of a host. A host with one
    /// tenant can use any fixed name.
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }

    /// Where the entries are.
    pub fn index(mut self, index: impl CatalogIndex + 'static) -> Self {
        self.index = Some(Arc::new(index));
        self
    }

    /// Where the bytes are. It can be a different storage from the index.
    pub fn blobs(mut self, blobs: impl BlobStore + 'static) -> Self {
        self.blobs = Some(Arc::new(blobs));
        self
    }

    /// The folder on this machine that plugins load from. Several hosts can
    /// share it. Only the user of the host may write to it: a file that
    /// changes after the check and before the load would run.
    pub fn cache(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cache = Some(dir.into());
        self
    }

    /// Make the catalog. It does not touch the storage.
    pub fn build(self) -> Result<Catalog, CatalogError> {
        let missing = |setting| CatalogError::MissingSetting { setting };
        Ok(Catalog {
            namespace: Name::new(self.namespace.ok_or(missing("namespace"))?)?,
            index: self.index.ok_or(missing("index"))?,
            blobs: self.blobs.ok_or(missing("blobs"))?,
            cache: Cache::new(self.cache.ok_or(missing("cache"))?),
        })
    }
}

/// Which plugins [`Catalog::list`] gives. Each field that is set must match.
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    /// The package name.
    pub name: Option<String>,
    /// The interface in the manifest.
    pub interface: Option<String>,
    /// The runtime.
    pub runtime: Option<PackageRuntime>,
}

impl ListFilter {
    /// The interface and the runtime of a broken entry are not known, so the
    /// filter keeps it.
    fn matches(&self, listed: &Listed) -> bool {
        if self.name.as_ref().is_some_and(|name| *name != listed.name) {
            return false;
        }
        let Ok(entry) = &listed.entry else {
            return true;
        };
        let package = &entry.manifest.package;
        let interface = self.interface.as_ref();
        interface.is_none_or(|interface| *interface == package.interface)
            && self.runtime.is_none_or(|r| r == entry.runtime())
    }
}

impl Catalog {
    /// A minimum age for [`Self::prune`] that fits most hosts: one day.
    pub const PRUNE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

    /// Start with the settings.
    pub fn builder() -> CatalogBuilder {
        CatalogBuilder::default()
    }

    /// The versions in the namespace, sorted by name and version as text. It
    /// reads the index only: no plugin code runs, and no package is fetched.
    ///
    /// A broken entry is in the list with its reason, also when the filter
    /// has an interface or a runtime.
    pub async fn list(&self, filter: &ListFilter) -> Result<Vec<Listed>, CatalogError> {
        let mut list = self.index.list(&self.namespace).await?;
        list.retain(|listed| filter.matches(listed));
        Ok(list)
    }

    /// Make a version the active one: a load with no version gets it. A
    /// failure leaves the old one active.
    pub async fn activate(&self, package: &str, version: &str) -> Result<(), CatalogError> {
        self.index.activate(&self.id(package, version)?).await
    }

    /// Leave a package with no active version. A load must then name one.
    pub async fn deactivate(&self, package: &str) -> Result<(), CatalogError> {
        let name = Name::new(package)?;
        self.index.deactivate(&self.namespace, &name).await
    }

    /// Remove a version from the index. Its bytes stay until a prune. The
    /// active version fails with [`CatalogError::VersionActive`].
    pub async fn remove(&self, package: &str, version: &str) -> Result<(), CatalogError> {
        self.index.remove(&self.id(package, version)?).await
    }

    /// Delete the bytes in the store that no entry of any namespace needs, and
    /// what an unfinished write left. The catalog never does this on its own.
    /// Gives the bytes that it deleted. After an error, some can be deleted
    /// already: run it again.
    ///
    /// A publish stores the bytes before their entry, so bytes that were
    /// stored less than `min_age` before the prune started stay. Use more than
    /// the longest publish takes; [`Self::PRUNE_AGE`] is a good value.
    ///
    /// The store must belong to this index only. When the index has a broken
    /// entry, the prune fails and deletes nothing, because the bytes of that
    /// entry are not known. Remove the entry, or repair the file that the
    /// error names.
    pub async fn prune(&self, min_age: Duration) -> Result<Vec<BlobRef>, CatalogError> {
        // A publish that is not in `in_use` stored its bytes less than
        // `min_age` before it named them, and it named them after `started`.
        let started = Instant::now();
        let stored = self.blobs.list().await?;
        if stored.is_empty() {
            // Before the first publish, there can be no index yet.
            self.blobs.clean_up(min_age).await?;
            return Ok(Vec::new());
        }
        let in_use = self.index.blobs_in_use().await?;
        let mut deleted = Vec::new();
        for blob in stored {
            if !in_use.contains(&blob.digest)
                && self
                    .blobs
                    .delete_older(&blob.digest, min_age + started.elapsed())
                    .await?
            {
                deleted.push(blob);
            }
        }
        self.blobs.clean_up(min_age).await?;
        Ok(deleted)
    }

    /// Delete the plugins in the local cache that no process has loaded and
    /// that were last used at least `min_age` ago. A later load fetches them
    /// again. Gives the digests of what it deleted.
    ///
    /// A plugin counts as loaded until the process that loaded it ends.
    pub async fn prune_cache(&self, min_age: Duration) -> Result<Vec<Digest>, CatalogError> {
        let cache = self.cache.clone();
        blocking(move || cache.prune(min_age)).await
    }

    fn id(&self, package: &str, version: &str) -> Result<PackageId, CatalogError> {
        Ok(PackageId {
            namespace: self.namespace.clone(),
            name: Name::new(package)?,
            version: Name::new(version)?,
        })
    }
}
