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
//! A host does not compile. For a Rust package, a builder does it with
//! [`Catalog::build`], or in its own way with [`Catalog::fetch`] and
//! [`Catalog::add_build`].

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use fidius_core::descriptor::ABI_VERSION;
use fidius_core::package::{
    load_manifest, load_manifest_untyped, pack_package, package_digest, prepare_package,
    unpack_package_with_options, PackageError, PackageRuntime, UnpackOptions,
};
use fidius_host::loader::load_library;
use fidius_host::package::build_package_isolated;
use serde::de::DeserializeOwned;

use crate::files::{blocking, failed};
use crate::trust::{
    require, sign, BuildStatement, ExpectedBuild, SignedBuild, BUILD_FORMAT, PACKAGE_SIGNATURE,
};
use crate::{
    BlobRef, Build, Catalog, CatalogError, Digest, Entry, Manifest, Name, PackageId, Published,
    Signer, PLATFORM,
};

/// How many times to store bytes again that a prune took away.
const REPEATS: usize = 3;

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

impl NewBuild {
    /// A build for the platform and the ABI version of this process: for a
    /// builder that runs on the platform that it builds for.
    pub fn for_this_platform(library: impl Into<Bytes>, source_digest: Digest) -> Self {
        Self {
            library: library.into(),
            source_digest,
            platform: PLATFORM.to_string(),
            abi_version: ABI_VERSION,
        }
    }
}

/// Bytes and their digest.
type Blob = (Digest, Bytes);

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
            let work = temporary_dir(None)?;
            let copy = work.path().join("package");
            copy_package(&dir, &copy, keep_signature)?;
            // Not a mix of two states, for example of two branches.
            let digest = |dir: &Path| {
                let digest = package_digest(dir).map_err(CatalogError::Package)?;
                Ok::<_, CatalogError>(Digest::from_bytes(digest))
            };
            let what = || format!("the folder {} changed during the copy: it", dir.display());
            require(what, "digest", &digest(&copy)?, &digest(&dir)?)?;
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
            fix_times(&copy)?;
            let path = work.path().join("package.fid");
            pack_package(&copy, Some(&path)).map_err(CatalogError::Package)?;
            fs::read(&path).map_err(failed("read", &path))
        })
        .await?;
        self.publish_archive::<M>(archive.into()).await
    }

    /// Publish a packed package (`fidius package pack`), which its author
    /// signed. The catalog stores it as it is: it adds no dependencies, and
    /// refuses each thing that a signature cannot cover, also a folder `target`
    /// or `.git` and an empty folder.
    ///
    /// A version that is there and the version rules: as in
    /// [`Self::publish_folder`].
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

        let published = match self.resolve(&entry.id).await {
            Ok(existing) => self.same_version(&existing, &entry, archive).await?,
            Err(CatalogError::PackageNotFound { .. } | CatalogError::VersionNotFound { .. }) => {
                self.new_version(&entry, archive).await?
            }
            Err(e) => return Err(e),
        };
        Ok(Publication {
            id: entry.id,
            digest: entry.digest,
            published,
        })
    }

    async fn new_version(&self, entry: &Entry, archive: Bytes) -> Result<Published, CatalogError> {
        // Before the store, so that a refused version leaves no bytes. The
        // index checks this again, in the step that adds the entry, and with the
        // removed versions.
        let id = &entry.id;
        let package = self.index.package(&id.namespace, &id.name).await?;
        let versions = package.versions.iter();
        let versions = versions.filter_map(|listed| listed.version.as_deref());
        package.versioning.check_new(id, versions, [])?;

        // The bytes first: an entry must not name bytes that are not there.
        let digest = entry.archive.digest;
        self.blobs.put(&digest, archive.clone()).await?;
        match self.index.publish(entry).await? {
            Published::New => {
                self.keep(&[(digest, archive)]).await?;
                Ok(Published::New)
            }
            // A different client was faster.
            Published::Existing => {
                let existing = self.resolve(id).await?;
                self.same_version(&existing, entry, archive).await
            }
        }
    }

    /// The version exists. Its entry stays, also when `entry` has the same files
    /// in a different archive.
    async fn same_version(
        &self,
        existing: &Entry,
        entry: &Entry,
        archive: Bytes,
    ) -> Result<Published, CatalogError> {
        if existing.digest != entry.digest {
            return Err(CatalogError::VersionExists {
                id: Box::new(entry.id.clone()),
                published: existing.digest,
                offered: entry.digest,
            });
        }
        let stored = existing.archive.digest;
        if stored == entry.archive.digest {
            self.keep(&[(stored, archive)]).await?;
        } else if !self.blobs.contains(&stored).await? {
            // This archive cannot take its place, and the version does not load.
            return Err(CatalogError::BlobNotFound(stored));
        }
        Ok(Published::Existing)
    }

    /// Fetch the source of a version for a builder, and verify it. The result
    /// is the new folder `<name>-<version>` in `dest`. It fails when that folder
    /// exists, and it leaves nothing there when the package does not verify.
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
            fs::create_dir_all(&dest).map_err(failed("make the folder", &dest))?;
            // The archive names its own folder, and nothing is verified yet. So
            // it unpacks where nothing else is.
            let work = temporary_dir(Some(&dest))?;
            let unpacked = unpack(&archive, work.path(), &catalog.unpack)?;
            let (manifest, digest) = catalog.trust.verify_package(&unpacked, &id)?;
            require(|| id.to_string(), "digest", &entry.digest, &digest)?;
            let dir = dest.join(format!("{}-{}", id.name, id.version));
            if dir.exists() {
                return Err(failed("make the folder", &dir)(
                    std::io::ErrorKind::AlreadyExists.into(),
                ));
            }
            fs::rename(&unpacked, &dir).map_err(failed("make the folder", &dir))?;
            Ok(FetchedPackage {
                dir,
                manifest,
                digest,
            })
        })
        .await
    }

    /// Compile a published version of a Rust package for this platform, and add
    /// the library to the version. After this, a host with the same platform
    /// and fidius ABI version can load it. When the version has such a build
    /// already, it does nothing.
    ///
    /// It verifies the author, runs `cargo build --release`, signs with `signer`,
    /// and stores the library. The key of the signer must be in the builder keys
    /// of this catalog. It works in a folder in the local cache that goes away.
    ///
    /// **This runs code of the author** and of each dependency: build scripts,
    /// macros, and the start code of the library, which is loaded once as a
    /// check. The signature says who the author is, not that the code is safe.
    /// So run it in a CI job or a container, and not on a host in production.
    /// That code can also read a key in this process: a [`Signer`] for a key in a
    /// key service keeps the key away from it.
    ///
    /// It needs cargo. The plugin must use the fidius ABI version of this
    /// builder, which is its minor version; a different one fails. With no
    /// `Cargo.lock` in the package, cargo takes the newest versions that fit.
    ///
    /// ```ignore
    /// catalog.build("blur", "1.2.0", Some(&builder_key)).await?;
    /// ```
    pub async fn build(
        &self,
        package: &str,
        version: &str,
        signer: Option<&dyn Signer>,
    ) -> Result<(), CatalogError> {
        let id = self.id(package, version)?;
        let entry = self.resolve(&id).await?;
        require_rust(&entry)?;
        // The same source does not always give the same bytes, and a second
        // build that is different would fail.
        if entry.build(PLATFORM, ABI_VERSION).is_some() {
            return Ok(());
        }
        if signer.is_none() && !self.trust.allow_unsigned {
            return Err(CatalogError::SignatureMissing {
                what: format!("the build of {id}"),
            });
        }
        // Not in the folder of the system, such as /tmp. Cargo reads settings
        // from the folders around the package, so other users could choose them.
        let cache = self.cache.clone();
        let work = blocking(move || cache.work_dir()).await?;
        let source = self.fetch(package, version, work.path()).await?;
        let digest = source.digest;
        let library = blocking(move || {
            // Here, because the folder must stay until the end.
            let _work = work;
            let path =
                build_package_isolated(&source.dir, PLATFORM).map_err(CatalogError::Package)?;
            // As a host will do it: this refuses a different ABI version.
            let loaded = load_library(&path).map_err(CatalogError::Load)?;
            if loaded.plugins.is_empty() {
                let reason = "the library has no plugin".to_string();
                return Err(CatalogError::Package(PackageError::BuildFailed(reason)));
            }
            drop(loaded);
            fs::read(&path).map_err(failed("read", &path))
        })
        .await?;
        let build = NewBuild::for_this_platform(library, digest);
        self.add_build(package, version, build, signer).await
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
        let entry = self.resolve(&id).await?;
        require_rust(&entry)?;
        let (build, blobs) = self.sign_build(&entry, build, signer).await?;

        // Before the store, so that a refused build leaves no bytes.
        if entry.clone().add_build(&build)? {
            for (digest, bytes) in &blobs {
                self.blobs.put(digest, bytes.clone()).await?;
            }
            self.index.add_build(&id, &build).await?;
        }
        self.keep(&blobs).await
    }

    pub(crate) async fn resolve(&self, id: &PackageId) -> Result<Entry, CatalogError> {
        self.index
            .resolve(&id.namespace, &id.name, Some(&id.version))
            .await
    }

    /// Sign a build of `entry`, and verify it as a host will. Gives also the
    /// bytes to store.
    async fn sign_build(
        &self,
        entry: &Entry,
        build: NewBuild,
        signer: Option<&dyn Signer>,
    ) -> Result<(Build, Vec<Blob>), CatalogError> {
        let NewBuild {
            library,
            source_digest,
            platform,
            abi_version,
        } = build;
        let id = entry.id.clone();
        // It is text in the index and in the signed file: the rules of a name.
        let platform = Name::new(platform)?.to_string();
        let expected = ExpectedBuild {
            id: &id,
            platform: &platform,
            abi_version,
        };
        let what = || expected.to_string();
        require(what, "source digest", &entry.digest, &source_digest)?;

        let hashed = library.clone();
        let library_digest = blocking(move || Ok(Digest::of(&hashed))).await?;
        let statement = BuildStatement {
            format: BUILD_FORMAT.to_string(),
            package: id.name.clone(),
            version: id.version.clone(),
            platform: platform.clone(),
            source_digest,
            library_digest,
            abi_version,
        };
        let signed = SignedBuild::new(&statement, signer).await?;
        let build = Build {
            platform: platform.clone(),
            abi_version,
            library: BlobRef {
                digest: library_digest,
                size: library.len() as u64,
            },
            statement: BlobRef::of(&signed.json),
            signature: signed.signature.as_deref().map(BlobRef::of),
        };
        let mut blobs = vec![
            (library_digest, library.clone()),
            (build.statement.digest, signed.json.clone()),
        ];
        if let (Some(blob), Some(bytes)) = (&build.signature, &signed.signature) {
            blobs.push((blob.digest, bytes.clone()));
        }
        // The signer can be a service with a different key, or none can be
        // given.
        let trust = self.trust.clone();
        blocking(move || {
            let expected = ExpectedBuild {
                id: &id,
                platform: &platform,
                abi_version,
            };
            trust.verify_build(&signed, &library, expected)
        })
        .await?;
        Ok((build, blobs))
    }

    /// Make sure that the store has bytes that the index names now. A prune
    /// that read the index before that can have deleted them: not each storage
    /// can check their age and delete them in one step.
    async fn keep(&self, blobs: &[Blob]) -> Result<(), CatalogError> {
        for (digest, bytes) in blobs {
            let mut repeats = 0;
            while !self.blobs.contains(digest).await? {
                if repeats == REPEATS {
                    return Err(CatalogError::BlobNotFound(*digest));
                }
                self.blobs.put(digest, bytes.clone()).await?;
                repeats += 1;
            }
        }
        Ok(())
    }

    /// Unpack an archive into a folder that goes away, and check all of it.
    fn check_archive<M: DeserializeOwned>(&self, archive: Bytes) -> Result<Checked, CatalogError> {
        let work = temporary_dir(None)?;
        let dir = unpack(&archive, work.path(), &self.unpack)?;
        let claimed = load_manifest_untyped(&dir).map_err(CatalogError::Package)?;
        let id = self.id(&claimed.package.name, &claimed.package.version)?;
        let (manifest, digest) = self.trust.verify_package(&dir, &id)?;
        load_manifest::<M>(&dir).map_err(CatalogError::Package)?;
        let entry = Entry::new(id.namespace, manifest, digest, BlobRef::of(&archive))?;
        entry.check()?;
        Ok(Checked { archive, entry })
    }
}

/// Python and WASM packages have no builds.
pub(crate) fn require_rust(entry: &Entry) -> Result<(), CatalogError> {
    match entry.runtime() {
        PackageRuntime::Rust => Ok(()),
        runtime => Err(CatalogError::NoBuilds {
            id: Box::new(entry.id.clone()),
            runtime: runtime.as_str(),
        }),
    }
}

/// A folder for this user only, in `parent` or in the one of the system. The
/// source of a package can be private, and nobody may change it before the
/// signature.
fn temporary_dir(parent: Option<&Path>) -> Result<tempfile::TempDir, CatalogError> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(parent) => builder.tempdir_in(parent),
        None => builder.tempdir(),
    }
    .map_err(|e| CatalogError::storage("make a temporary folder", e))
}

/// Unpack an archive into `dest`. The archive names the folder, and one of that
/// name is deleted. So `dest` must be empty.
pub(crate) fn unpack(
    archive: &[u8],
    dest: &Path,
    limits: &UnpackOptions,
) -> Result<PathBuf, CatalogError> {
    let file = tempfile::NamedTempFile::new()
        .map_err(|e| CatalogError::storage("make a temporary file", e))?;
    fs::write(file.path(), archive).map_err(failed("write", file.path()))?;
    unpack_package_with_options(file.path(), dest, limits).map_err(CatalogError::Package)
}

/// The time of each file goes into the archive. With one fixed time (in 2001),
/// a second publish of a folder gives the same bytes.
fn fix_times(dir: &Path) -> Result<(), CatalogError> {
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for item in fs::read_dir(dir).map_err(failed("read", dir))? {
        let path = item.map_err(failed("read", dir))?.path();
        if path.is_dir() {
            fix_times(&path)?;
            continue;
        }
        // Windows needs the right to write. Elsewhere the file can be read-only.
        let file = fs::File::options()
            .read(true)
            .write(cfg!(windows))
            .open(&path);
        file.and_then(|file| file.set_modified(time))
            .map_err(failed("set the time of", &path))?;
    }
    Ok(())
}

/// Copy the files of a package. Leaves out what the digest and a pack leave
/// out (`refuse_uncovered` in `trust.rs` has the list), and empty folders.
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
