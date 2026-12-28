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

//! What the index holds for each version of a package.

use std::collections::BTreeSet;
use std::fmt;

use fidius_core::package::{PackageManifest, PackageRuntime};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{CatalogError, Digest, Name, Versioning};

/// The manifest of a package, with the host's own `[metadata]`.
pub type Manifest = PackageManifest<serde_json::Value>;

/// One version of a package in a namespace.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PackageId {
    /// The namespace. Namespaces do not see each other.
    pub namespace: Name,
    /// The package name.
    pub name: Name,
    /// The version.
    pub version: Name,
}

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.name, self.version)
    }
}

/// Bytes in a [`BlobStore`](crate::BlobStore).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    /// The digest of the bytes.
    pub digest: Digest,
    /// How many bytes there are.
    pub size: u64,
}

impl BlobRef {
    /// The reference of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            digest: Digest::of(bytes),
            size: bytes.len() as u64,
        }
    }
}

/// A published version of a package.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// The namespace, the name and the version.
    pub id: PackageId,
    /// The manifest of the package.
    pub manifest: Manifest,
    /// The package digest: of the files in the package, without its
    /// signature. `package.sig` signs it. Two archives of the same files have
    /// one package digest.
    pub digest: Digest,
    /// The packed package.
    pub archive: BlobRef,
    /// The built libraries of a Rust package. Empty for Python and WASM.
    pub builds: Vec<Build>,
}

/// A built library of a Rust package. A version has one for each platform and
/// ABI version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    /// The target triple, such as `aarch64-apple-darwin`.
    pub platform: String,
    /// The fidius ABI version (`fidius_core::descriptor::ABI_VERSION`).
    pub abi_version: u32,
    /// The library.
    pub library: BlobRef,
    /// `build.json`, which says what the library was built from.
    pub statement: BlobRef,
    /// `build.sig`, the signature of the builder over `build.json`.
    pub signature: Option<BlobRef>,
}

/// The versions of one package.
#[derive(Debug, Clone)]
pub struct Package {
    /// The version rules.
    pub versioning: Versioning,
    /// The versions, sorted as text. Empty when the package does not exist.
    pub versions: Vec<Listed>,
}

impl Entry {
    /// The entry of a package. The name and the version come from its
    /// manifest; it has no builds.
    pub fn new(
        namespace: Name,
        manifest: Manifest,
        digest: Digest,
        archive: BlobRef,
    ) -> Result<Self, CatalogError> {
        Ok(Self {
            id: PackageId {
                namespace,
                name: Name::new(&manifest.package.name)?,
                version: Name::new(&manifest.package.version)?,
            },
            manifest,
            digest,
            archive,
            builds: Vec::new(),
        })
    }

    /// The runtime of the plugin. An unknown one gives `Rust`, but
    /// [`Self::check`] refuses it.
    pub fn runtime(&self) -> PackageRuntime {
        self.manifest.package.runtime()
    }

    /// The `[metadata]` of the package, as the type of the host.
    pub fn metadata<M: DeserializeOwned>(&self) -> Result<M, serde_json::Error> {
        M::deserialize(&self.manifest.metadata)
    }

    /// The build for a platform and an ABI version.
    pub fn build(&self, platform: &str, abi_version: u32) -> Option<&Build> {
        self.builds
            .iter()
            .find(|b| b.platform == platform && b.abi_version == abi_version)
    }

    /// Add a build. The same build again changes nothing and gives `false`; a
    /// different one for the same platform and ABI version fails.
    pub fn add_build(&mut self, build: &Build) -> Result<bool, CatalogError> {
        match self.build(&build.platform, build.abi_version) {
            Some(existing) if existing == build => Ok(false),
            Some(_) => Err(CatalogError::BuildExists {
                id: Box::new(self.id.clone()),
                platform: build.platform.clone(),
                abi_version: build.abi_version,
            }),
            None => {
                self.builds.push(build.clone());
                Ok(true)
            }
        }
    }

    /// Each blob that the entry needs.
    pub fn blobs(&self) -> BTreeSet<Digest> {
        let builds = self.builds.iter().flat_map(|b| {
            [Some(b.library), Some(b.statement), b.signature]
                .into_iter()
                .flatten()
        });
        builds
            .chain([self.archive])
            .map(|blob| blob.digest)
            .collect()
    }

    /// Check an entry before the index stores it: the manifest is valid and has
    /// the name and the version of the entry, and no two builds are for one
    /// platform and ABI version. For a backend.
    pub fn check(&self) -> Result<(), CatalogError> {
        self.problem().map_or(Ok(()), |reason| {
            Err(CatalogError::InvalidEntry {
                id: Box::new(self.id.clone()),
                reason,
            })
        })
    }

    /// Read a stored entry. Fails, with the reason, when it is not a valid
    /// entry of `id`. For a backend.
    pub fn from_stored(stored: serde_json::Value, id: &PackageId) -> Result<Self, String> {
        let entry: Self = serde_json::from_value(stored).map_err(|e| e.to_string())?;
        if entry.id != *id {
            return Err(format!("it is the entry of {}", entry.id));
        }
        match entry.problem() {
            Some(reason) => Err(reason),
            None => Ok(entry),
        }
    }

    fn problem(&self) -> Option<String> {
        let header = &self.manifest.package;
        if header.name != self.id.name.as_str() || header.version != self.id.version.as_str() {
            return Some(format!(
                "its manifest is of {}@{}",
                header.name, header.version
            ));
        }
        if let Err(e) = header
            .runtime_strict()
            .and(self.manifest.validate_runtime())
        {
            return Some(e.to_string());
        }
        let mut builds = BTreeSet::new();
        self.builds
            .iter()
            .find(|b| !builds.insert((&b.platform, b.abi_version)))
            .map(|b| {
                format!(
                    "it has two builds for {}, ABI {}",
                    b.platform, b.abi_version
                )
            })
    }
}

/// One line of a list. A broken entry is in the list, with its reason.
#[derive(Debug, Clone)]
pub struct Listed {
    /// The package.
    pub name: String,
    /// The version. `None` when nothing of the package can be read.
    pub version: Option<String>,
    /// If this is the active version.
    pub active: bool,
    /// The entry, or why it cannot be read.
    pub entry: Result<Entry, String>,
}
