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

//! The two storage traits. The module `testing` tests most of their rules, and
//! names the others.

use std::collections::BTreeSet;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use crate::{
    BlobRef, Build, CatalogError, Digest, Entry, Listed, Name, Package, PackageId, Versioning,
};

/// Bytes by digest. It needs no index.
#[async_trait]
pub trait BlobStore: Send + Sync {
    /// Store `bytes`. Fails with [`CatalogError::DigestMismatch`], and stores
    /// nothing, when they do not have the digest.
    ///
    /// A second put of the same bytes succeeds. The bytes then count as new
    /// for [`Self::delete_older`], so a publish that needs them keeps them.
    async fn put(&self, digest: &Digest, bytes: Bytes) -> Result<(), CatalogError>;

    /// The bytes. Fails with [`CatalogError::BlobNotFound`] when the store
    /// does not have them, and with [`CatalogError::DigestMismatch`] when they
    /// changed in the store.
    async fn get(&self, digest: &Digest) -> Result<Bytes, CatalogError>;

    /// If the store has the bytes. It does not check them. A backend that can
    /// look without reading the bytes does so.
    async fn contains(&self, digest: &Digest) -> Result<bool, CatalogError> {
        match self.get(digest).await {
            Ok(_) | Err(CatalogError::DigestMismatch { .. }) => Ok(true),
            Err(CatalogError::BlobNotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Delete the bytes. It succeeds when they are not there.
    async fn delete(&self, digest: &Digest) -> Result<(), CatalogError>;

    /// Delete the bytes if the last put was at least `min_age` ago, by the
    /// clock of the store. Gives whether it deleted them.
    ///
    /// The check and the delete are one step where the storage can do that. If
    /// it cannot, a put between the two can lose its bytes, and the backend
    /// says so in its docs.
    async fn delete_older(&self, digest: &Digest, min_age: Duration) -> Result<bool, CatalogError>;

    /// Delete what a write that never ended left in the store at least
    /// `min_age` ago. A store that leaves nothing needs no code.
    async fn clean_up(&self, min_age: Duration) -> Result<(), CatalogError> {
        let _ = min_age;
        Ok(())
    }

    /// Each blob in the store.
    async fn list(&self) -> Result<Vec<BlobRef>, CatalogError>;
}

/// The result of a publish that did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    /// The version is new.
    New,
    /// The version was there, with the same package digest. Nothing changed:
    /// the index keeps the entry that it had.
    Existing,
}

/// Which packages and versions exist, and which version is active.
///
/// Each change is one step: another client sees all of it or nothing. Changes
/// by two clients at the same time do not lose one of them.
#[async_trait]
pub trait CatalogIndex: Send + Sync {
    /// Add a version. It does not become active.
    ///
    /// A version that exists with a different package digest fails with
    /// [`CatalogError::VersionExists`], one that was removed with
    /// [`CatalogError::VersionRemoved`], and an entry that fails
    /// [`Entry::check`] with its error. A version that is new must pass
    /// [`Versioning::check_new`], in the same step: two publishes at the same
    /// time must not break the strict rule.
    async fn publish(&self, entry: &Entry) -> Result<Published, CatalogError>;

    /// Add a build to a version, by the rules of [`Entry::add_build`].
    async fn add_build(&self, id: &PackageId, build: &Build) -> Result<(), CatalogError>;

    /// The versions of each package in a namespace, sorted by name and version
    /// as text: `1.10.0` is before `1.2.0`. It does not fail for a broken
    /// entry: the list has it with its reason.
    async fn list(&self, namespace: &Name) -> Result<Vec<Listed>, CatalogError>;

    /// One version, or the active one. The errors are
    /// [`CatalogError::PackageNotFound`], [`CatalogError::VersionNotFound`],
    /// [`CatalogError::NoActiveVersion`] and [`CatalogError::BrokenEntry`].
    async fn resolve(
        &self,
        namespace: &Name,
        name: &Name,
        version: Option<&Name>,
    ) -> Result<Entry, CatalogError>;

    /// Make a version the active one of its package. It fails, and the old one
    /// stays active, when the version does not exist or is broken.
    async fn activate(&self, id: &PackageId) -> Result<(), CatalogError>;

    /// Leave a package with no active version, for example to remove its last
    /// one.
    async fn deactivate(&self, namespace: &Name, name: &Name) -> Result<(), CatalogError>;

    /// Remove a version, but not its bytes. The active version fails with
    /// [`CatalogError::VersionActive`]. The index remembers the version, and
    /// no publish can use it again.
    async fn remove(&self, id: &PackageId) -> Result<(), CatalogError>;

    /// The versions of one package, sorted as in [`Self::list`], and its
    /// version rules. A package that does not exist has no versions, and the
    /// rules that [`Self::set_versioning`] gave it, or the default ones.
    async fn package(&self, namespace: &Name, name: &Name) -> Result<Package, CatalogError>;

    /// Set the version rules of a package, which need not exist. It fails, and
    /// changes nothing, when a published version does not fit the new scheme:
    /// see [`Versioning::check_published`].
    async fn set_versioning(
        &self,
        namespace: &Name,
        name: &Name,
        versioning: Versioning,
    ) -> Result<(), CatalogError>;

    /// Each blob that an entry of any namespace needs. A prune deletes the
    /// others. So it fails when it cannot read an entry, and when the index is
    /// not there, if the backend can tell that from an empty one.
    async fn blobs_in_use(&self) -> Result<BTreeSet<Digest>, CatalogError>;
}
