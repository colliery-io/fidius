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

//! Load a plugin: resolve its name, fetch it to the local cache, verify it, and
//! make the typed client.
//!
//! Each load verifies the files in the cache again (FIDIUS-A-0014). Nothing of
//! the index is trusted: it says where to look, and the signatures say what may
//! run.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use fidius_core::descriptor::ABI_VERSION;
use fidius_core::package::{load_manifest_untyped, PackageRuntime};
use fidius_host::loader::load_library;
use fidius_host::types::PluginRuntimeKind;
use fidius_host::{LoadError, LoadOptions, TypedClient};

use crate::cache::Hold;
use crate::files::{blocking, failed, read_if_present};
use crate::publish::{require_rust, unpack};
use crate::trust::{require, BuildStatement, ExpectedBuild, SignedBuild};
use crate::{Build, Catalog, CatalogError, Digest, Entry, Name, Package, PackageId, PluginRef};

/// The target triple that this host is built for, such as
/// `aarch64-apple-darwin`. A Rust package needs a build for it.
pub const PLATFORM: &str = env!("FIDIUS_CATALOG_TARGET");

/// How many times a load fetches an entry that changes in the cache.
const FETCHES: usize = 2;

/// The folder of a Python or WASM package in its cache entry.
const PACKAGE: &str = "package";
const STATEMENT: &str = "build.json";
const SIGNATURE: &str = "build.sig";

/// Puts what was fetched into an empty folder.
type Fill = Box<dyn FnOnce(&Path) -> Result<(), CatalogError> + Send>;
/// Checks a folder of the cache, and gives what to load from it.
type Verify<T> = Arc<dyn Fn(&Path) -> Result<T, CatalogError> + Send + Sync>;

/// The Python packages whose code ran in this process: the version and the
/// package digest, by name. Not by namespace: the modules are the same for all.
type PythonPackages = BTreeMap<Name, (Name, Digest)>;
static PYTHON: Mutex<PythonPackages> = Mutex::new(BTreeMap::new());

/// Refuse a different version of a Python package that this process has. The
/// check of the host sees only the entry module: when the new version gives that
/// a new name, it would load, and import the other modules of the old version.
/// The claim stays when the load fails, because Python can have some of its
/// modules by then.
fn claim_python(id: &PackageId, digest: Digest) -> Result<(), CatalogError> {
    let mut packages = PYTHON.lock().unwrap_or_else(PoisonError::into_inner);
    let (version, loaded) = packages
        .entry(id.name.clone())
        .or_insert_with(|| (id.version.clone(), digest));
    if *loaded == digest {
        return Ok(());
    }
    Err(CatalogError::PythonPackageInUse {
        wanted: Box::new(id.clone()),
        loaded: version.to_string(),
    })
}

/// A version to load, and its entry.
pub(crate) struct Wanted {
    /// What was asked for. With no version in the name, the index gave it.
    pub(crate) id: PackageId,
    /// The plugin in the package. `None`: the only one.
    pub(crate) plugin: Option<Name>,
    entry: Entry,
}

/// A loaded plugin.
pub(crate) struct Opened<C> {
    pub(crate) client: C,
    /// The name that the plugin gives itself.
    pub(crate) plugin: String,
    /// If the package has no other plugin, so that its name is not necessary.
    pub(crate) only: bool,
    pub(crate) runtime: PluginRuntimeKind,
}

/// The library of a Rust package in the local cache, verified and not loaded.
/// See [`Catalog::verified_library`].
#[derive(Debug)]
pub struct VerifiedLibrary {
    path: PathBuf,
    statement: BuildStatement,
    /// Keeps a prune of the cache away.
    hold: Hold,
}

impl VerifiedLibrary {
    /// The library file. The path starts with the folder of
    /// [`CatalogBuilder::cache`](crate::CatalogBuilder::cache) as it was given:
    /// give that an absolute path when a process with a different working folder
    /// opens the file.
    ///
    /// The file can go away after this value drops.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The digest of the library file at the check.
    pub fn library_digest(&self) -> Digest {
        self.statement.library_digest
    }

    /// The package digest of the source that the builder compiled, from the
    /// signed build. It is [`Entry::digest`] of the version. A host that checks
    /// the author itself verifies the signature of the author over the 32 bytes
    /// of this digest.
    pub fn source_digest(&self) -> Digest {
        self.statement.source_digest
    }
}

fn library_file() -> String {
    format!("plugin.{}", std::env::consts::DLL_EXTENSION)
}

impl Catalog {
    /// Load a plugin, with no options. See [`Self::load_with`].
    ///
    /// ```ignore
    /// let blur: ImageFilterClient = catalog.load("blur").await?;
    /// ```
    pub async fn load<C: TypedClient>(&self, plugin: &str) -> Result<C, CatalogError> {
        self.load_with(plugin, LoadOptions::new()).await
    }

    /// Load a plugin of any runtime, and make its typed client.
    ///
    /// `plugin` is `package@version::Plugin`. With no version, the active one
    /// loads. With no plugin, the package must have exactly one.
    ///
    /// The first load fetches the plugin to the local cache. Each load verifies
    /// the files there, with the keys of this catalog. A file that changed never
    /// runs: the catalog fetches the plugin again, or fails when a process uses
    /// it.
    ///
    /// The options are those of [`LoadOptions`]. Without
    /// [`grants`](LoadOptions::grants), a WASM plugin gets the capabilities that
    /// its author asked for in the signed manifest.
    ///
    /// # Python
    ///
    /// Python keeps one module for each name in a process. So a process can load
    /// one version of a Python package. A load of a different one gives
    /// [`CatalogError::PythonPackageInUse`], also after the active version
    /// changed or the first load failed: restart the process. A different
    /// package with the same entry module gives
    /// [`CatalogError::PythonModuleInUse`]. Two packages that import other
    /// modules of one name share the first one. The interpreter writes no bytecode after
    /// the first load, because new files in a package would break its signature.
    /// A plugin must not write to its own folder.
    ///
    /// # WASM
    ///
    /// The first load of a component in a process compiles it, and later loads
    /// make a new instance from the result. A precompiled `.cwasm` in the package
    /// is not used: it is native code that the sandbox does not hold.
    pub async fn load_with<C: TypedClient>(
        &self,
        plugin: &str,
        options: LoadOptions,
    ) -> Result<C, CatalogError> {
        let wanted = self.find(plugin).await?;
        Ok(self.open(wanted, options).await?.client)
    }

    /// Load the latest version of a plugin, with no options. See
    /// [`Self::load_latest_with`].
    ///
    /// ```ignore
    /// let blur: ImageFilterClient = catalog.load_latest("blur").await?;
    /// ```
    pub async fn load_latest<C: TypedClient>(&self, plugin: &str) -> Result<C, CatalogError> {
        self.load_latest_with(plugin, LoadOptions::new()).await
    }

    /// Load the highest version of a plugin, by the version rules of its
    /// package ([`Self::set_versioning`]). `plugin` is `package::Plugin`, with
    /// no version. The rest is as in [`Self::load_with`].
    ///
    /// - The active version does not matter. So a new publish loads with no
    ///   [`activate`](Self::activate), and an `activate` of an older version
    ///   does not roll it back: [`remove`](Self::remove) the new one.
    /// - It skips the pre-releases of semver, such as `2.0.0-rc.1`.
    /// - Of a Rust package, it takes the highest version with a build for this
    ///   host. So two hosts can get different versions while a builder works.
    pub async fn load_latest_with<C: TypedClient>(
        &self,
        plugin: &str,
        options: LoadOptions,
    ) -> Result<C, CatalogError> {
        let wanted = self.find_latest(plugin).await?;
        Ok(self.open(wanted, options).await?.client)
    }

    /// The library of a Rust package for this host, in the local cache and
    /// verified, for a host that opens it in a different process or in its own
    /// way. It fetches the library when the cache does not have it, and makes the
    /// checks of [`Self::load`] on its bytes: the signature of the builder, the
    /// package, the version, the platform, the ABI version, the source and the
    /// digest of the library.
    ///
    /// It does not load the library, so no code of it runs. It does not know if
    /// the library has a plugin or which interfaces it has: the load finds that
    /// out. A Python or WASM package gives [`CatalogError::NoBuilds`].
    ///
    /// # Between the check and the use
    ///
    /// The check is about the bytes at the time of the call. The path is not
    /// protected after it. So:
    ///
    /// - Keep the value until each process that needs the library has opened it.
    ///   When it drops, a prune of the cache can delete the file.
    /// - Let no process that you do not trust run as this user, or as root,
    ///   between the call and the open: it can change the file. Other users
    ///   cannot, on Unix. The code of a loaded native or Python plugin runs as
    ///   this user too. If plugins must not change each other, give each trust
    ///   zone its own user and cache.
    /// - Call it again before a later open. Do not store the path as verified.
    ///
    /// ```ignore
    /// let library = catalog.verified_library("blur", "1.2.0").await?;
    /// let worker = start_worker(library.path())?;
    /// worker.wait_until_loaded()?;
    /// drop(library);
    /// ```
    pub async fn verified_library(
        &self,
        package: &str,
        version: &str,
    ) -> Result<VerifiedLibrary, CatalogError> {
        let id = self.id(package, version)?;
        let entry = self.resolve(&id).await?;
        require_rust(&entry)?;
        self.library(&id, &entry).await
    }

    /// The version that `plugin` names, or the active one.
    pub(crate) async fn find(&self, plugin: &str) -> Result<Wanted, CatalogError> {
        let PluginRef {
            package,
            version,
            plugin,
        } = plugin.parse()?;
        let index = &self.index;
        let entry = index
            .resolve(&self.namespace, &package, version.as_ref())
            .await?;
        let version = version.unwrap_or_else(|| entry.id.version.clone());
        Ok(self.wanted(package, version, plugin, entry))
    }

    /// The latest version of `plugin`, which must not name a version.
    pub(crate) async fn find_latest(&self, plugin: &str) -> Result<Wanted, CatalogError> {
        let PluginRef {
            package,
            version,
            plugin: inner,
        } = plugin.parse()?;
        if version.is_some() {
            return Err(CatalogError::InvalidReference {
                reference: plugin.to_string(),
                reason: "a load of the latest version cannot name a version".to_string(),
            });
        }
        let versions = self.index.package(&self.namespace, &package).await?;
        let entry = latest(&self.namespace, &package, versions)?;
        let version = entry.id.version.clone();
        Ok(self.wanted(package, version, inner, entry))
    }

    fn wanted(&self, name: Name, version: Name, plugin: Option<Name>, entry: Entry) -> Wanted {
        let id = PackageId {
            namespace: self.namespace.clone(),
            name,
            version,
        };
        Wanted { id, plugin, entry }
    }

    /// Fetch, verify and load.
    pub(crate) async fn open<C: TypedClient>(
        &self,
        Wanted { id, plugin, entry }: Wanted,
        options: LoadOptions,
    ) -> Result<Opened<C>, CatalogError> {
        let (path, hold) = match entry.runtime() {
            PackageRuntime::Rust => {
                let library = self.library(&id, &entry).await?;
                (library.path, library.hold)
            }
            _ => self.package(&id, &entry).await?,
        };

        let interface = C::interface();
        let host = Arc::clone(&self.host);
        let options = options.sealed();
        let (handle, only) = blocking(move || {
            // A Python or WASM package has one plugin.
            let mut only = true;
            if path.is_dir() {
                let manifest = load_manifest_untyped(&path).map_err(CatalogError::Package)?;
                if manifest.package.runtime() == PackageRuntime::Python {
                    claim_python(&id, entry.digest)?;
                }
            } else {
                only = load_library(&path)
                    .map_err(CatalogError::Load)?
                    .plugins
                    .len()
                    == 1;
            }
            let plugin = plugin.as_ref().map(|name| name.as_str());
            let handle = host
                .load_path(&path, plugin, &interface, options)
                .map_err(|e| load_error(&id, e))?;
            // Until the process ends: Python imports files also later.
            hold.keep();
            Ok((handle, only))
        })
        .await?;
        let (plugin, runtime) = (handle.info().name.clone(), handle.info().runtime);
        Ok(Opened {
            client: C::from_handle(handle).map_err(CatalogError::Load)?,
            plugin,
            only,
            runtime,
        })
    }

    /// The verified folder of a Python or WASM package.
    async fn package(
        &self,
        id: &PackageId,
        entry: &Entry,
    ) -> Result<(PathBuf, Hold), CatalogError> {
        // The key is the digest that the author signed, not the one of the
        // archive: two archives can have the same files.
        let (trust, id, key) = (self.trust.clone(), id.clone(), entry.digest);
        let verify: Verify<PathBuf> = Arc::new(move |dir| {
            let package = dir.join(PACKAGE);
            let (_, digest) = trust.verify_package(&package, &id)?;
            require(|| format!("the package {id}"), "digest", &key, &digest)?;
            Ok(package)
        });
        let archive = entry.archive.digest;
        let limits = &self.unpack;
        let fetch = || async move {
            let bytes = self.blobs.get(&archive).await?;
            let limits = limits.clone();
            let fill: Fill = Box::new(move |dir| {
                let package = unpack(&bytes, dir, &limits)?;
                fs::rename(&package, dir.join(PACKAGE)).map_err(failed("rename", &package))
            });
            Ok(fill)
        };
        self.cached(key, fetch, verify).await
    }

    /// The verified library of a Rust package for this host.
    async fn library(
        &self,
        id: &PackageId,
        entry: &Entry,
    ) -> Result<VerifiedLibrary, CatalogError> {
        let build = entry
            .build(PLATFORM, ABI_VERSION)
            .ok_or_else(|| CatalogError::NoBuild {
                id: Box::new(id.clone()),
                platform: PLATFORM.to_string(),
                abi_version: ABI_VERSION,
                available: entry
                    .builds
                    .iter()
                    .map(|b| format!("{}, ABI {}", b.platform, b.abi_version))
                    .collect(),
            })?;
        let Build {
            library,
            statement,
            signature,
            ..
        } = build.clone();
        let (trust, id, source) = (self.trust.clone(), id.clone(), entry.digest);
        let verify: Verify<(PathBuf, BuildStatement)> = Arc::new(move |dir| {
            let path = dir.join(library_file());
            let read = |path: &Path| fs::read(path).map_err(failed("read", path));
            let signed = SignedBuild {
                json: read(&dir.join(STATEMENT))?.into(),
                signature: read_if_present(&dir.join(SIGNATURE))?.map(Bytes::from),
            };
            // The values of this host, not of the index.
            let expected = ExpectedBuild {
                id: &id,
                platform: PLATFORM,
                abi_version: ABI_VERSION,
            };
            let statement = trust.verify_build(&signed, &read(&path)?, expected)?;
            let what = || expected.to_string();
            require(what, "source digest", &source, &statement.source_digest)?;
            Ok((path, statement))
        });
        let fetch = || async move {
            let library = self.blobs.get(&library.digest).await?;
            let statement = self.blobs.get(&statement.digest).await?;
            // A signature that the store lost is an error, not "no signature".
            let signature = match signature {
                Some(signature) => Some(self.blobs.get(&signature.digest).await?),
                None => None,
            };
            let fill: Fill = Box::new(move |dir| {
                let write = |name: &str, bytes: &Bytes| {
                    let path = dir.join(name);
                    fs::write(&path, bytes).map_err(failed("write", &path))
                };
                write(&library_file(), &library)?;
                write(STATEMENT, &statement)?;
                signature.map_or(Ok(()), |signature| write(SIGNATURE, &signature))
            });
            Ok(fill)
        };
        // The statement names the package, the version and the library. Two
        // versions can have the same library.
        let key = format!("{} {:?}", statement.digest, signature.map(|s| s.digest));
        let key = Digest::of(key.as_bytes());
        let ((path, statement), hold) = self.cached(key, fetch, verify).await?;
        Ok(VerifiedLibrary {
            path,
            statement,
            hold,
        })
    }

    /// The cache entry `key`, verified and held. Fetches it when it is not in
    /// the cache, or when it does not verify and no process uses it.
    async fn cached<F, T>(
        &self,
        key: Digest,
        fetch: impl Fn() -> F,
        verify: Verify<T>,
    ) -> Result<(T, Hold), CatalogError>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<Fill, CatalogError>>,
    {
        let mut fetches = 0;
        loop {
            let cache = self.cache.clone();
            // First the hold, so that no prune takes the entry after the look.
            let (hold, present) = blocking(move || {
                let hold = cache.hold(&key)?;
                Ok((hold, cache.path(&key).exists()))
            })
            .await?;
            if !present {
                let fill = fetch().await?;
                let (cache, verify) = (self.cache.clone(), Arc::clone(&verify));
                blocking(move || {
                    // Nothing that does not verify gets into the cache.
                    cache.add(&key, fill, |dir| verify(dir).map(|_| ()))
                })
                .await?;
                fetches += 1;
            }
            let (path, check) = (self.cache.path(&key), Arc::clone(&verify));
            let error = match blocking(move || check(&path)).await {
                Ok(verified) => return Ok((verified, hold)),
                Err(e) => e,
            };
            drop(hold);
            let cache = self.cache.clone();
            if fetches == FETCHES || !blocking(move || cache.discard(&key)).await? {
                return Err(error);
            }
        }
    }
}

/// The highest version that is not a pre-release and that this host can load.
/// When no version has a build for this host, the highest one, so that the load
/// says which builds it has.
fn latest(namespace: &Name, name: &Name, package: Package) -> Result<Entry, CatalogError> {
    if package.versions.is_empty() {
        return Err(CatalogError::PackageNotFound {
            name: name.to_string(),
        });
    }
    // A damaged entry is an error, and not skipped: an older version with no
    // word would hide the damage.
    let broken = |version: &str, reason| CatalogError::BrokenEntry {
        namespace: namespace.to_string(),
        name: format!("{name}@{version}"),
        reason,
    };
    let mut releases = Vec::new();
    for listed in package.versions {
        let version = listed.version.as_deref().unwrap_or("?");
        let rank = package.versioning.rank(version).ok_or_else(|| {
            let scheme = package.versioning.scheme;
            broken(version, format!("its version does not fit '{scheme}'"))
        })?;
        if !rank.is_pre_release() {
            releases.push((rank, listed));
        }
    }
    releases.sort_by(|(a, _), (b, _)| b.cmp(a));
    let mut highest = None;
    for (_, listed) in releases {
        let version = listed.version.unwrap_or_default();
        let entry = listed.entry.map_err(|reason| broken(&version, reason))?;
        if entry.runtime() != PackageRuntime::Rust || entry.build(PLATFORM, ABI_VERSION).is_some() {
            return Ok(entry);
        }
        highest.get_or_insert(entry);
    }
    highest.ok_or_else(|| CatalogError::NoRelease {
        name: name.to_string(),
    })
}

fn load_error(id: &PackageId, error: LoadError) -> CatalogError {
    match error {
        LoadError::PythonModuleTaken { module, loaded, .. } => CatalogError::PythonModuleInUse {
            module,
            wanted: id.to_string(),
            // It is not always a file: Python itself has some modules.
            loaded: Some(Path::new(&loaded))
                .filter(|file| file.is_absolute())
                .and_then(package_of)
                .map_or(loaded.clone(), |package| format!("{package} ({loaded})")),
        },
        e => CatalogError::Load(e),
    }
}

/// The package that a Python file is in, as `name@version`. For a message only:
/// nothing checked that package.
fn package_of(file: &Path) -> Option<String> {
    let dir = file
        .ancestors()
        .find(|dir| dir.join("package.toml").is_file())?;
    let package = load_manifest_untyped(dir).ok()?.package;
    Some(format!("{}@{}", package.name, package.version))
}
