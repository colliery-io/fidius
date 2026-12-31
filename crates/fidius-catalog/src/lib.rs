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

//! The fidius plugin catalog: hosts publish, store and load plugins from
//! authors. A [`Catalog`] has the plugins of one namespace.
//!
//! The storage has two parts, and each one has its own trait:
//!
//! - [`CatalogIndex`]: which packages and versions exist, and which version is
//!   active.
//! - [`BlobStore`]: the bytes, by their digest. It works with no index, so a
//!   host can use it alone.
//!
//! [`FileIndex`] and [`FileBlobStore`] keep them in local folders. The feature
//! `postgres` adds the module `postgres`, and the feature `object-store` the
//! module `object`. A host can write its own backend and test it with the suite
//! in `testing` (feature `testing`).
//!
//! Storage is not trusted: a backend moves bytes, and it does not decide what
//! may run. Authors sign packages, and builders sign the libraries that they
//! build from them. A [`Catalog`] has the keys that it trusts for each.
//!
//! The traits are async. The file backend needs a tokio runtime.

mod cache;
mod catalog;
mod digest;
mod entry;
mod error;
mod file;
mod files;
mod load;
mod manager;
mod name;
#[cfg(feature = "object-store")]
pub mod object;
#[cfg(feature = "postgres")]
pub mod postgres;
mod publish;
mod record;
mod storage;
#[cfg(feature = "testing")]
pub mod testing;
mod trust;
mod versioning;

pub use catalog::{Catalog, CatalogBuilder, ListFilter};
pub use digest::Digest;
pub use entry::{BlobRef, Build, Entry, Listed, Manifest, Package, PackageId};
pub use error::CatalogError;
pub use file::{FileBlobStore, FileIndex};
pub use load::{VerifiedLibrary, PLATFORM};
pub use manager::{CatalogManager, PluginManager, Unloaded};
pub use name::{Name, PluginRef};
pub use publish::{FetchedPackage, NewBuild, Publication};
pub use storage::{BlobStore, CatalogIndex, Published};
pub use trust::Signer;
pub use versioning::{Scheme, Versioning};

/// The runtime of a package, in a [`ListFilter`] and of an [`Entry`].
pub use fidius_core::package::PackageRuntime;

/// The limits of an unpack, for [`CatalogBuilder::unpack_options`].
pub use fidius_core::package::UnpackOptions;

/// The key types of `ed25519-dalek` 2, in the keys of a catalog and as a
/// [`Signer`].
pub use ed25519_dalek::{SigningKey, VerifyingKey};
