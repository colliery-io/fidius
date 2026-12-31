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

use ed25519_dalek::VerifyingKey;
use fidius_core::package::{PackageRuntime, UnpackOptions};
use fidius_host::PluginHost;

use crate::cache::Cache;
use crate::files::blocking;
use crate::trust::Trust;
use crate::{
    BlobRef, BlobStore, CatalogError, CatalogIndex, Digest, Listed, Name, PackageId, Versioning,
};

/// The plugins of one namespace, in an index and a blob store.
///
/// ```ignore
/// let catalog = Catalog::builder()
///     .namespace("default")
///     .index(FileIndex::new("/var/lib/my-host/index"))
///     .blobs(FileBlobStore::new("/var/lib/my-host/blobs"))
///     .cache("/var/cache/my-host/plugins")
///     .author_keys([author_key])
///     .builder_keys([builder_key])
///     .build()?;
/// let blur: ImageFilterClient = catalog.load("blur").await?;
/// ```
#[derive(Clone)]
pub struct Catalog {
    pub(crate) namespace: Name,
    pub(crate) index: Arc<dyn CatalogIndex>,
    pub(crate) blobs: Arc<dyn BlobStore>,
    pub(crate) cache: Cache,
    pub(crate) trust: Trust,
    pub(crate) unpack: UnpackOptions,
    pub(crate) host: Arc<PluginHost>,
}

/// Makes a [`Catalog`]. The namespace, the index, the blobs and the cache are
/// required. So are keys, or [`allow_unsigned`](Self::allow_unsigned).
#[derive(Default)]
pub struct CatalogBuilder {
    namespace: Option<String>,
    index: Option<Arc<dyn CatalogIndex>>,
    blobs: Option<Arc<dyn BlobStore>>,
    cache: Option<PathBuf>,
    trust: Trust,
    unpack: UnpackOptions,
    host: Option<PluginHost>,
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

    /// The folder on this machine that plugins load from. Several hosts of one
    /// user can share it. Only that user may write to it: a file that changes
    /// after the check and before the load would run. The catalog makes the
    /// folder like that, and refuses one that other users can write to.
    pub fn cache(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cache = Some(dir.into());
        self
    }

    /// Trust packages that these keys signed. An author key does not verify a
    /// build. Adds to the keys of an earlier call.
    ///
    /// The signature does not cover the namespace. A person who can write to
    /// the storage can copy a signed package from one namespace to another. If
    /// that matters, trust different keys in each one.
    pub fn author_keys(mut self, keys: impl IntoIterator<Item = VerifyingKey>) -> Self {
        self.trust.authors.extend(keys);
        self
    }

    /// Trust built libraries that these keys signed. Such a library runs with
    /// all the rights of the host. A builder key does not verify a package.
    /// Adds to the keys of an earlier call.
    pub fn builder_keys(mut self, keys: impl IntoIterator<Item = VerifyingKey>) -> Self {
        self.trust.builders.extend(keys);
        self
    }

    /// The limits of each archive that this catalog unpacks: the size of all its
    /// files in bytes (`max_decompressed`), their number (`max_entries`; a folder
    /// that the archive names counts too), and how many times larger than the
    /// archive they can be (`max_ratio`, 0 for no limit). Without this call, they
    /// are the defaults of [`UnpackOptions`]: 500 MiB, 10,000 and 10.
    ///
    /// An archive above a limit fails with [`CatalogError::Package`], and the
    /// error has the limit. This is so for a publish, a fetch, a build, and the
    /// first load of a Python or WASM package. A package that is in the local
    /// cache already loads with no unpack.
    ///
    /// ```ignore
    /// .unpack_options(UnpackOptions {
    ///     max_decompressed: 2 << 30,
    ///     ..UnpackOptions::default()
    /// })
    /// ```
    pub fn unpack_options(mut self, options: UnpackOptions) -> Self {
        self.unpack = options;
        self
    }

    /// The host that loads the plugins. It has the settings for each load: the
    /// egress policy, the TLS roots, the async workers. Its search paths and its
    /// signature settings have no effect here. Without this call, it is a
    /// `PluginHost` with no settings.
    pub fn host(mut self, host: PluginHost) -> Self {
        self.host = Some(host);
        self
    }

    /// Accept packages and builds that have no signature, for development. Then
    /// each person who can write to the storage can run code in this host.
    ///
    /// A signature that is there must still be of a trusted key.
    pub fn allow_unsigned(mut self) -> Self {
        self.trust.allow_unsigned = true;
        self
    }

    /// Make the catalog. It does not touch the storage. With no keys and no
    /// [`allow_unsigned`](Self::allow_unsigned), it fails.
    pub fn build(self) -> Result<Catalog, CatalogError> {
        self.trust.check()?;
        let missing = |setting| CatalogError::MissingSetting { setting };
        Ok(Catalog {
            namespace: Name::new(self.namespace.ok_or(missing("namespace"))?)?,
            index: self.index.ok_or(missing("index"))?,
            blobs: self.blobs.ok_or(missing("blobs"))?,
            cache: Cache::new(self.cache.ok_or(missing("cache"))?),
            trust: self.trust,
            unpack: self.unpack,
            host: Arc::new(match self.host {
                Some(host) => host,
                None => PluginHost::builder().build().map_err(CatalogError::Load)?,
            }),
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

    /// The version rules of a package.
    pub async fn versioning(&self, package: &str) -> Result<Versioning, CatalogError> {
        let name = Name::new(package)?;
        let package = self.index.package(&self.namespace, &name).await?;
        Ok(package.versioning)
    }

    /// Set the version rules of a package, for all hosts. A host can do this
    /// before the first publish. Without it, the rules are
    /// [`Versioning::semver`].
    ///
    /// A new scheme fails with [`CatalogError::VersionScheme`] when a published
    /// version does not fit it.
    ///
    /// ```ignore
    /// catalog.set_versioning("blur", Versioning::increasing().strict()).await?;
    /// ```
    pub async fn set_versioning(
        &self,
        package: &str,
        versioning: Versioning,
    ) -> Result<(), CatalogError> {
        let name = Name::new(package)?;
        let index = &self.index;
        index
            .set_versioning(&self.namespace, &name, versioning)
            .await
    }

    /// Remove a version from the index. Its bytes stay until a prune. No later
    /// publish can use the version again, also not with the same content. The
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

    pub(crate) fn id(&self, package: &str, version: &str) -> Result<PackageId, CatalogError> {
        Ok(PackageId {
            namespace: self.namespace.clone(),
            name: Name::new(package)?,
            version: Name::new(version)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileBlobStore, FileIndex, SigningKey};

    /// A mix-up of the two lists would let an author sign native code.
    #[test]
    fn each_key_goes_to_its_own_list() {
        let key = |seed| SigningKey::from_bytes(&[seed; 32]).verifying_key();
        let catalog = Catalog::builder()
            .namespace("ns")
            .index(FileIndex::new("index"))
            .blobs(FileBlobStore::new("blobs"))
            .cache("cache")
            .author_keys([key(1)])
            .builder_keys([key(2)])
            .author_keys([key(3)])
            .build()
            .unwrap();
        assert_eq!(catalog.trust.authors, [key(1), key(3)]);
        assert_eq!(catalog.trust.builders, [key(2)]);
        assert!(!catalog.trust.allow_unsigned);
    }
}
