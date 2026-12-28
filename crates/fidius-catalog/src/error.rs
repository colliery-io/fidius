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

//! The errors of the catalog.

use crate::{Digest, PackageId};

/// An error of the catalog or of its storage.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CatalogError {
    /// A setting that the catalog needs.
    #[error("the catalog needs the setting '{setting}'")]
    MissingSetting {
        /// The method of the builder.
        setting: &'static str,
    },

    /// A name that a namespace, a package, a version or a plugin cannot have.
    #[error("invalid name '{name}': {reason}")]
    InvalidName {
        /// The name.
        name: String,
        /// What is wrong with it.
        reason: String,
    },

    /// Not of the form `package@version::Plugin`.
    #[error("'{reference}' is not of the form package@version::Plugin: {reason}")]
    InvalidReference {
        /// The text.
        reference: String,
        /// What is wrong with it.
        reason: String,
    },

    /// Not of the form `sha256:` and 64 lowercase hex digits.
    #[error("'{0}' is not a digest")]
    InvalidDigest(String),

    /// No version of the package exists in the namespace.
    #[error("package '{name}' does not exist")]
    PackageNotFound {
        /// The package.
        name: String,
    },

    /// The package exists, and this version does not.
    #[error("package '{name}' has no version '{version}'")]
    VersionNotFound {
        /// The package.
        name: String,
        /// The version.
        version: String,
    },

    /// A load with no version needs an active version.
    #[error("package '{name}' has no active version")]
    NoActiveVersion {
        /// The package.
        name: String,
    },

    /// The version is published with different content. A published version
    /// does not change.
    #[error("{id} is published with different content ({published}, not {offered})")]
    VersionExists {
        /// The version.
        id: Box<PackageId>,
        /// The digest of the published package.
        published: Digest,
        /// The digest of the refused package.
        offered: Digest,
    },

    /// The version has a different build for the platform and ABI version.
    #[error("{id} has a different build for {platform}, ABI {abi_version}")]
    BuildExists {
        /// The version.
        id: Box<PackageId>,
        /// The platform.
        platform: String,
        /// The fidius ABI version.
        abi_version: u32,
    },

    /// The active version cannot be removed.
    #[error("{id} is active: activate a different version, or deactivate the package, first")]
    VersionActive {
        /// The version.
        id: Box<PackageId>,
    },

    /// An entry that contradicts itself. The index does not store it.
    #[error("the entry of {id} is not valid: {reason}")]
    InvalidEntry {
        /// The version.
        id: Box<PackageId>,
        /// What is wrong with it.
        reason: String,
    },

    /// The index has an entry that cannot be read.
    #[error("the entry of '{name}' in the namespace '{namespace}' is broken: {reason}")]
    BrokenEntry {
        /// The namespace.
        namespace: String,
        /// The package, with its version if that is known.
        name: String,
        /// What is wrong with it.
        reason: String,
    },

    /// The store does not have the bytes.
    #[error("the store has no bytes for {0}")]
    BlobNotFound(Digest),

    /// The bytes are not the ones that the digest names.
    #[error("the bytes have the digest {got}, not {expected}")]
    DigestMismatch {
        /// The digest that was asked for.
        expected: Digest,
        /// The digest of the bytes.
        got: Digest,
    },

    /// Other clients changed the package at each try.
    #[error("the package '{name}' is busy: other clients change it. Try again")]
    Busy {
        /// The package.
        name: String,
    },

    /// The object store does not write on a condition, or ignores it.
    #[error(
        "the object store has no conditional writes, so two clients could undo the changes of \
         each other: use a store that has them, or a different index"
    )]
    NoConditionalWrites,

    /// A newer fidius made the tables. This one does not know them.
    #[error(
        "the tables of the catalog have version {found}; this fidius knows {known}: update it"
    )]
    NewerTables {
        /// The version of the tables.
        found: i32,
        /// The newest version that this fidius knows.
        known: i32,
    },

    /// The storage failed: a file, a network or a database error.
    #[error("{action}: {source}")]
    Storage {
        /// What the backend tried to do.
        action: String,
        /// The error of the storage.
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl CatalogError {
    /// A [`CatalogError::Storage`], for a backend.
    pub fn storage(
        action: impl Into<String>,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self::Storage {
            action: action.into(),
            source: source.into(),
        }
    }
}
