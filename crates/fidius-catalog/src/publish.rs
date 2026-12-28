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

//! Publish a package, fetch its source, and add builds to it.
//!
//! The catalog does not compile. For a Rust package, a builder fetches the
//! source, builds it, and gives the library back.

use std::fs;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use fidius_core::package::{
    load_manifest, load_manifest_untyped, pack_package, package_digest, prepare_package,
    unpack_package, PackageError, PackageRuntime,
};
use serde::de::DeserializeOwned;

use crate::files::{blocking, failed};
use crate::trust::{
    sign, BuildStatement, ExpectedBuild, SignedBuild, BUILD_FORMAT, PACKAGE_SIGNATURE,
};
use crate::{
    BlobRef, Build, Catalog, CatalogError, Digest, Entry, Manifest, Name, PackageId, Published,
    Signer,
};

/// How many times a publish stores bytes that a prune takes away.
const STORES: usize = 3;

/// What a publish did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    /// The namespace, the name and the version.
    pub id: PackageId,
    /// The package digest. A builder puts it in [`NewBuild`].
    pub digest: Digest,
    /// If the version is new.
    pub published: Published,
}

/// The source of a published package, verified, in a folder.
#[derive(Debug, Clone)]
pub struct FetchedPackage {
    /// The folder of the package.
    pub dir: PathBuf,
    /// Its manifest.
    pub manifest: Manifest,
    /// Its package digest, for [`NewBuild::source_digest`].
    pub digest: Digest,
}

/// A library that a builder made from a published Rust package.
#[derive(Debug, Clone)]
pub struct NewBuild {
    /// The bytes of the library.
    pub library: Bytes,
    /// The package digest of the source that the builder compiled.
    pub source_digest: Digest,
    /// The target triple of the library, such as `aarch64-apple-darwin`.
    pub platform: String,
    /// The fidius ABI version of the library
    /// (`fidius_core::descriptor::ABI_VERSION` of the plugin's fidius).
    pub abi_version: u32,
}

/// A package that is unpacked and verified.
struct Checked {
    archive: Bytes,
    entry: Entry,
}

impl Catalog {
    /// Publish the package in the folder `dir`. `M` is the type of the host for
    /// `[metadata]`: a manifest that does not match it is refused. The version
    /// does not become active: see [`Self::activate`].
    ///
    /// The catalog copies the folder and does not change it. In the copy, it
    /// adds the Python dependencies, signs with `signer`, and packs. With no
    /// signer, a `package.sig` in the folder stays, and a package without one
    /// needs [`allow_unsigned`](crate::CatalogBuilder::allow_unsigned).
    ///
    /// The copy leaves out each folder `target` and `.git`, and each empty
    /// folder. The other things that a signature cannot cover are refused with
    /// [`CatalogError::UncoveredFile`]: remove links and `*.sig` files.
    ///
    /// The key of the signer must be in the author keys of this catalog.
    ///
    /// A second publish of the same files succeeds and changes nothing. A
    /// publish of a version with other files gives
    /// [`CatalogError::VersionExists`]. A new version must fit the version rules
    /// of the package: see [`Self::set_versioning`].
    pub async fn publish_folder<M: DeserializeOwned>(
        &self,
        dir: impl Into<PathBuf>,
        signer: Option<&dyn Signer>,
    ) -> Result<Publication, CatalogError> {
        let dir = dir.into();
        let keep_signature = signer.is_none();
        // Before the copy, so that a wrong manifest fails at once.
        let (work, copy) = blocking(move || {
            load_manifest::<M>(&dir).map_err(CatalogError::Package)?;
            let work = temporary_dir()?;
            let copy = work.path().join("package");
            copy_package(&dir, &copy, keep_signature)?;
            prepare_package(&copy).map_err(CatalogError::Package)?;
            Ok((work, copy))
        })
        .await?;
        if let Some(signer) = signer {
            let source = copy.clone();
            let digest =
                blocking(move || package_digest(&source).map_err(CatalogError::Package)).await?;
            let signature = sign(signer, &digest).await?;
            let path = copy.join(PACKAGE_SIGNATURE);
            blocking(move || fs::write(&path, &signature).map_err(failed("write", &path))).await?;
        }
        let archive = blocking(move || {
            let path = work.path().join("package.fid");
            pack_package(&copy, Some(&path)).map_err(CatalogError::Package)?;
            fs::read(&path).map_err(failed("read", &path))
        })
        .await?;
        self.publish_archive::<M>(archive.into()).await
    }

    /// Publish a packed package (`fidius package pack`), which its author
    /// signed. The rules are those of [`Self::publish_folder`].
    ///
    /// Nothing is stored when the archive is not valid: a path outside the
    /// archive, a link, too many files or too many bytes, a signature that does
    /// not verify, or a manifest that does not match `M`.
    pub async fn publish_archive<M: DeserializeOwned>(
        &self,
        archive: Bytes,
    ) -> Result<Publication, CatalogError> {
        let catalog = self.clone();
        let Checked { archive, entry } =
            blocking(move || catalog.check_archive::<M>(archive)).await?;

        // Before the store, so that a refused version leaves no bytes.
        let existing = match self.resolve(&entry.id).await {
            Ok(existing) => Some(existing),
            Err(CatalogError::PackageNotFound { .. } | CatalogError::VersionNotFound { .. }) => {
                None
            }
            Err(e) => return Err(e),
        };
        let published = match existing {
            Some(existing) if existing.digest != entry.digest => {
                return Err(CatalogError::VersionExists {
                    id: Box::new(entry.id),
                    published: existing.digest,
                    offered: entry.digest,
                });
            }
            Some(existing) => {
                // The same files in a different archive: the first one stays.
                if existing.archive == entry.archive {
                    self.keep(&[&archive]).await?;
                }
                Published::Existing
            }
            None => {
                // The index checks this again, in the step that adds the entry,
                // and with the removed versions.
                let id = &entry.id;
                let package = self.index.package(&id.namespace, &id.name).await?;
                let versions = package.versions.iter();
                let versions = versions.filter_map(|listed| listed.version.as_deref());
                package.versioning.check_new(id, versions, [])?;
                // The bytes first: an entry must not name bytes that are not
                // there.
                self.blobs
                    .put(&entry.archive.digest, archive.clone())
                    .await?;
                let published = self.index.publish(&entry).await?;
                if published == Published::New {
                    self.keep(&[&archive]).await?;
                }
                published
            }
        };
        Ok(Publication {
            id: entry.id,
            digest: entry.digest,
            published,
        })
    }

    /// Fetch the source of a version, verify it, and unpack it into a new
    /// folder in `dest`. A builder compiles this folder: the signature of the
    /// author is checked first.
    pub async fn fetch(
        &self,
        package: &str,
        version: &str,
        dest: impl Into<PathBuf>,
    ) -> Result<FetchedPackage, CatalogError> {
        let id = self.id(package, version)?;
        let entry = self.resolve(&id).await?;
        let archive = self.blobs.get(&entry.archive.digest).await?;
        let (catalog, dest) = (self.clone(), dest.into());
        blocking(move || {
            let dir = unpack(&archive, &dest)?;
            let (manifest, digest) = catalog.trust.verify_package(&dir, &id).inspect_err(|_| {
                // Nobody may build it.
                let _ = fs::remove_dir_all(&dir);
            })?;
            Ok(FetchedPackage {
                dir,
                manifest,
                digest,
            })
        })
        .await
    }

    /// Add a build to a published version of a Rust package, signed with
    /// `signer`. With no signer, the catalog needs
    /// [`allow_unsigned`](crate::CatalogBuilder::allow_unsigned).
    ///
    /// The key of the signer must be in the builder keys of this catalog.
    ///
    /// The same build again succeeds and changes nothing. A different one for
    /// the same platform and ABI version gives [`CatalogError::BuildExists`].
    pub async fn add_build(
        &self,
        package: &str,
        version: &str,
        build: NewBuild,
        signer: Option<&dyn Signer>,
    ) -> Result<(), CatalogError> {
        let id = self.id(package, version)?;
        // It is text in the index and in the signed file: the rules of a name.
        let platform = Name::new(&build.platform)?.to_string();
        let entry = self.resolve(&id).await?;
        if entry.runtime() != PackageRuntime::Rust {
            return Err(CatalogError::NoBuilds {
                id: Box::new(id),
                runtime: entry.runtime().as_str(),
            });
        }
        if build.source_digest != entry.digest {
            return Err(CatalogError::Mismatch {
                what: format!(
                    "the build of {id} for {platform}, ABI {}",
                    build.abi_version
                ),
                field: "source digest",
                expected: entry.digest.to_string(),
                got: build.source_digest.to_string(),
            });
        }

        let library = build.library;
        let hashed = library.clone();
        let library_digest = blocking(move || Ok(Digest::of(&hashed))).await?;
        let statement = BuildStatement {
            format: BUILD_FORMAT.to_string(),
            package: id.name.clone(),
            version: id.version.clone(),
            platform: platform.clone(),
            source_digest: build.source_digest,
            library_digest,
            abi_version: build.abi_version,
        };
        let signed = SignedBuild::new(&statement, signer).await?;
        // As a host will check it. The signer can be a service with a different
        // key, or none can be given.
        let (catalog, checked, bytes) = (self.clone(), signed.clone(), library.clone());
        let (target, for_platform) = (id.clone(), platform.clone());
        blocking(move || {
            let expected = ExpectedBuild {
                id: &target,
                platform: &for_platform,
                abi_version: build.abi_version,
            };
            catalog.trust.verify_build(&checked, &bytes, expected)
        })
        .await?;

        let blobs: Vec<&Bytes> = [
            Some(&library),
            Some(&signed.json),
            signed.signature.as_ref(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let build = Build {
            platform,
            abi_version: build.abi_version,
            library: BlobRef {
                digest: library_digest,
                size: library.len() as u64,
            },
            statement: BlobRef::of(&signed.json),
            signature: signed.signature.as_deref().map(BlobRef::of),
        };
        // Before the store, so that a refused build leaves no bytes.
        if entry.clone().add_build(&build)? {
            for bytes in &blobs {
                self.put(bytes).await?;
            }
            self.index.add_build(&id, &build).await?;
        }
        self.keep(&blobs).await
    }

    async fn resolve(&self, id: &PackageId) -> Result<Entry, CatalogError> {
        self.index
            .resolve(&id.namespace, &id.name, Some(&id.version))
            .await
    }

    async fn put(&self, bytes: &Bytes) -> Result<Digest, CatalogError> {
        let hashed = bytes.clone();
        let digest = blocking(move || Ok(Digest::of(&hashed))).await?;
        self.blobs.put(&digest, bytes.clone()).await?;
        Ok(digest)
    }

    /// Make sure that the store has bytes that the index names now. A prune
    /// that read the index before that can have deleted them: not each storage
    /// can check their age and delete them in one step.
    async fn keep(&self, blobs: &[&Bytes]) -> Result<(), CatalogError> {
        for bytes in blobs {
            let hashed = (*bytes).clone();
            let digest = blocking(move || Ok(Digest::of(&hashed))).await?;
            let mut stores = 0;
            while !self.blobs.contains(&digest).await? {
                if stores == STORES {
                    return Err(CatalogError::BlobNotFound(digest));
                }
                self.blobs.put(&digest, (*bytes).clone()).await?;
                stores += 1;
            }
        }
        Ok(())
    }

    /// Unpack an archive into a folder that goes away, and check all of it.
    fn check_archive<M: DeserializeOwned>(&self, archive: Bytes) -> Result<Checked, CatalogError> {
        let work = temporary_dir()?;
        let dir = unpack(&archive, work.path())?;
        let claimed = load_manifest_untyped(&dir).map_err(CatalogError::Package)?;
        let id = self.id(&claimed.package.name, &claimed.package.version)?;
        let (manifest, digest) = self.trust.verify_package(&dir, &id)?;
        load_manifest::<M>(&dir).map_err(CatalogError::Package)?;
        let entry = Entry::new(id.namespace, manifest, digest, BlobRef::of(&archive))?;
        entry.check()?;
        Ok(Checked { archive, entry })
    }
}

fn temporary_dir() -> Result<tempfile::TempDir, CatalogError> {
    tempfile::tempdir().map_err(|e| CatalogError::storage("make a temporary folder", e))
}

/// Unpack an archive into a new folder in `dest`, with the limits of fidius.
pub(crate) fn unpack(archive: &[u8], dest: &Path) -> Result<PathBuf, CatalogError> {
    let file = tempfile::NamedTempFile::new()
        .map_err(|e| CatalogError::storage("make a temporary file", e))?;
    fs::write(file.path(), archive).map_err(failed("write", file.path()))?;
    unpack_package(file.path(), dest).map_err(CatalogError::Package)
}

/// Copy the files of a package. Leaves out what a pack leaves out, and empty
/// folders.
fn copy_package(from: &Path, to: &Path, keep_signature: bool) -> Result<(), CatalogError> {
    copy_dir(from, from, to, keep_signature)?;
    if !to.join("package.toml").exists() {
        return Err(CatalogError::Package(PackageError::ManifestNotFound {
            path: from.display().to_string(),
        }));
    }
    Ok(())
}

fn copy_dir(root: &Path, from: &Path, to: &Path, keep_signature: bool) -> Result<(), CatalogError> {
    for item in fs::read_dir(from).map_err(failed("read", from))? {
        let item = item.map_err(failed("read", from))?;
        let (path, name) = (item.path(), item.file_name());
        let kind = item.file_type().map_err(failed("read", &path))?;
        if kind.is_dir() {
            if name != "target" && name != ".git" {
                copy_dir(root, &path, &to.join(&name), keep_signature)?;
            }
        } else if !kind.is_file() {
            let path = path.strip_prefix(root).unwrap_or(&path);
            return Err(CatalogError::UncoveredFile {
                path: path.display().to_string(),
            });
        } else if from != root || name != PACKAGE_SIGNATURE || keep_signature {
            fs::create_dir_all(to).map_err(failed("make the folder", to))?;
            fs::copy(&path, to.join(&name)).map_err(failed("copy", &path))?;
        }
    }
    Ok(())
}
