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

use crate::{Digest, PackageId, Scheme};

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

    /// The catalog has no key, and did not say that it accepts unsigned plugins.
    #[error(
        "the catalog trusts no key: give `author_keys` or `builder_keys`, or call \
         `allow_unsigned` for development"
    )]
    NoKeys,

    /// A package or a build has no signature, and the catalog needs one.
    #[error("{what} has no signature")]
    SignatureMissing {
        /// The package or the build.
        what: String,
    },

    /// The signature is not of a key that the catalog trusts for this use, or
    /// the content changed after it.
    #[error("{what} is not signed by a trusted key, or it changed after the signature")]
    SignatureInvalid {
        /// The package or the build.
        what: String,
    },

    /// A package or a build is not the one that was asked for, whatever its
    /// signature is.
    #[error("{what} has a different {field}: {got}, not {expected}")]
    Mismatch {
        /// The package or the build that was asked for.
        what: String,
        /// What is different.
        field: &'static str,
        /// The value that was asked for.
        expected: String,
        /// The value in the package or the build.
        got: String,
    },

    /// The [`Signer`](crate::Signer) failed.
    #[error("cannot sign: {0}")]
    Signing(Box<dyn std::error::Error + Send + Sync>),

    /// `build.json` cannot be read, or has a format that this fidius does not
    /// know.
    #[error("build.json is not valid: {reason}")]
    InvalidBuild {
        /// What is wrong with it.
        reason: String,
    },

    /// A package has something that its signature does not cover: a link, a
    /// folder `target` or `.git`, an empty folder, a `*.sig` file other than the
    /// `package.sig` of the package, or a name
    /// that is not UTF-8 or has a backslash.
    #[error("the signature of a package cannot cover {path:?}: remove it from the package")]
    UncoveredFile {
        /// The path in the package.
        path: String,
    },

    /// The package cannot be read.
    #[error(transparent)]
    Package(fidius_core::package::PackageError),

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

    /// The version does not fit the scheme of its package. See
    /// [`Versioning`](crate::Versioning).
    #[error("version '{version}' of '{name}' does not fit the version scheme '{scheme}'")]
    VersionScheme {
        /// The package.
        name: String,
        /// The version.
        version: String,
        /// The scheme.
        scheme: Scheme,
    },

    /// The package is strict, and has or had a version that is as high or
    /// higher.
    #[error("{id} is not higher than version {highest}, and the package is strict")]
    VersionNotHigher {
        /// The refused version.
        id: Box<PackageId>,
        /// The highest version so far. It can be a removed one.
        highest: String,
    },

    /// The version was removed. No later publish can use it again.
    #[error("{id} was removed, and a removed version cannot be published again")]
    VersionRemoved {
        /// The version.
        id: Box<PackageId>,
    },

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

    /// Only a Rust package has builds.
    #[error("{id} is a {runtime} package: only a Rust package has builds")]
    NoBuilds {
        /// The version.
        id: Box<PackageId>,
        /// The runtime.
        runtime: &'static str,
    },

    /// A Rust package has no build that this host can load.
    #[error(
        "{id} has no build for {platform}, ABI {abi_version}; it has: {}",
        if .available.is_empty() { "none".to_string() } else { .available.join("; ") }
    )]
    NoBuild {
        /// The version.
        id: Box<PackageId>,
        /// The platform of this host.
        platform: String,
        /// The fidius ABI version of this host.
        abi_version: u32,
        /// The builds that exist.
        available: Vec<String>,
    },

    /// A [`PluginManager`](crate::PluginManager) has the plugin already, and
    /// cannot say if it has the same options.
    #[error("{plugin} is loaded already: use `load` to get it, or unload it first")]
    AlreadyLoaded {
        /// The plugin.
        plugin: String,
    },

    /// A [`PluginManager`](crate::PluginManager) has the plugin already, for a
    /// different client type.
    #[error("{plugin} is loaded already, with a different client type")]
    OtherClient {
        /// The plugin.
        plugin: String,
    },

    /// Each version of the package is a pre-release, so there is no latest one.
    #[error("each version of '{name}' is a pre-release: name the version to load")]
    NoRelease {
        /// The package.
        name: String,
    },

    /// This process loaded a different version of the Python package, or tried
    /// to.
    #[error(
        "cannot load {wanted}: this process has version {loaded} of the package. Python keeps \
         its modules until the process ends: restart the process to load {wanted}"
    )]
    PythonPackageInUse {
        /// The version that does not load.
        wanted: Box<PackageId>,
        /// The version that this process has.
        loaded: String,
    },

    /// Python has a module with the name of the entry module, from a different
    /// package or from Python itself, and keeps it until the process ends.
    #[error(
        "cannot load {wanted}: this process has the Python module '{module}' from {loaded}. \
         Python keeps one module for each name: restart the process to load {wanted}"
    )]
    PythonModuleInUse {
        /// The module.
        module: String,
        /// The package that does not load.
        wanted: String,
        /// The package that has the module, and its file.
        loaded: String,
    },

    /// The local cache is of a different user, or other users can write to it.
    #[error("a different user can write to the cache {path}: use a folder of this user only")]
    CacheNotPrivate {
        /// The folder.
        path: String,
    },

    /// The host could not load the plugin.
    #[error(transparent)]
    Load(fidius_host::LoadError),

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
