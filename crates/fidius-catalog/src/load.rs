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

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use fidius_core::descriptor::ABI_VERSION;
use fidius_core::package::{load_manifest_untyped, PackageRuntime};
use fidius_host::{LoadError, LoadOptions, TypedClient};

use crate::cache::Hold;
use crate::files::{blocking, failed};
use crate::publish::unpack;
use crate::trust::{ExpectedBuild, SignedBuild};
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
type Verify = Arc<dyn Fn(&Path) -> Result<PathBuf, CatalogError> + Send + Sync>;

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
    /// [`CatalogError::PythonModuleInUse`], also after the active version
    /// changed: restart the process. The interpreter writes no bytecode after
    /// the first load, because new files in a package would break its signature.
    /// A plugin must not write to its own folder.
    ///
    /// # WASM
    ///
    /// Each load compiles the component. A precompiled `.cwasm` in the package
    /// is not used: it is native code that the sandbox does not hold.
    pub async fn load_with<C: TypedClient>(
        &self,
        plugin: &str,
        options: LoadOptions,
    ) -> Result<C, CatalogError> {
        let PluginRef {
            package,
            version,
            plugin,
        } = plugin.parse()?;
        let entry = self
            .index
            .resolve(&self.namespace, &package, version.as_ref())
            .await?;
        let version = version.unwrap_or_else(|| entry.id.version.clone());
        self.open(package, version, plugin, entry, options).await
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
        self.open(package, version, inner, entry, options).await
    }

    /// Load a version that was asked for, from its entry.
    async fn open<C: TypedClient>(
        &self,
        name: Name,
        version: Name,
        plugin: Option<Name>,
        entry: Entry,
        options: LoadOptions,
    ) -> Result<C, CatalogError> {
        let id = PackageId {
            namespace: self.namespace.clone(),
            name,
            version,
        };
        let (path, hold) = match entry.runtime() {
            PackageRuntime::Rust => self.library(&id, &entry).await?,
            _ => self.package(&id, &entry).await?,
        };

        let interface = C::interface();
        let (host, cache) = (Arc::clone(&self.host), self.cache.clone());
        let options = options.sealed();
        let handle = blocking(move || {
            let plugin = plugin.as_ref().map(|name| name.as_str());
            let handle = host
                .load_path(&path, plugin, &interface, options)
                .map_err(|e| load_error(&id, e))?;
            // Until the process ends: Python imports files also later.
            cache.keep(hold);
            Ok(handle)
        })
        .await?;
        C::from_handle(handle).map_err(CatalogError::Load)
    }

    /// The verified folder of a Python or WASM package.
    async fn package(
        &self,
        id: &PackageId,
        entry: &Entry,
    ) -> Result<(PathBuf, Hold), CatalogError> {
        let (trust, id) = (self.trust.clone(), id.clone());
        let verify: Verify = Arc::new(move |dir| {
            let package = dir.join(PACKAGE);
            trust.verify_package(&package, &id)?;
            Ok(package)
        });
        let archive = entry.archive.digest;
        let fetch = || async move {
            let bytes = self.blobs.get(&archive).await?;
            let fill: Fill = Box::new(move |dir| {
                let package = unpack(&bytes, dir)?;
                fs::rename(&package, dir.join(PACKAGE)).map_err(failed("rename", &package))
            });
            Ok(fill)
        };
        self.cached(archive, fetch, verify).await
    }

    /// The verified library of a Rust package for this host.
    async fn library(
        &self,
        id: &PackageId,
        entry: &Entry,
    ) -> Result<(PathBuf, Hold), CatalogError> {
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
        let (trust, id) = (self.trust.clone(), id.clone());
        let verify: Verify = Arc::new(move |dir| {
            let path = dir.join(library_file());
            let read = |path: &Path| fs::read(path).map_err(failed("read", path));
            let signed = SignedBuild {
                json: read(&dir.join(STATEMENT))?.into(),
                signature: match fs::read(dir.join(SIGNATURE)) {
                    Ok(signature) => Some(signature.into()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => return Err(failed("read", &dir.join(SIGNATURE))(e)),
                },
            };
            // The values of this host, not of the index.
            let expected = ExpectedBuild {
                id: &id,
                platform: PLATFORM,
                abi_version: ABI_VERSION,
            };
            trust.verify_build(&signed, &read(&path)?, expected)?;
            Ok(path)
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
        self.cached(Digest::of(key.as_bytes()), fetch, verify).await
    }

    /// The cache entry `key`, verified and held. Fetches it when it is not in
    /// the cache, or when it does not verify and no process uses it.
    async fn cached<F>(
        &self,
        key: Digest,
        fetch: impl Fn() -> F,
        verify: Verify,
    ) -> Result<(PathBuf, Hold), CatalogError>
    where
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
                    cache.add(&key, |dir| {
                        fill(dir)?;
                        // Nothing that does not verify gets into the cache.
                        verify(dir).map(|_| ())
                    })
                })
                .await?;
                fetches += 1;
            }
            let (path, check) = (self.cache.path(&key), Arc::clone(&verify));
            let error = match blocking(move || check(&path)).await {
                Ok(path) => return Ok((path, hold)),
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
    let mut releases: Vec<_> = package
        .versions
        .into_iter()
        .filter_map(|listed| Some((package.versioning.rank(listed.version.as_deref()?)?, listed)))
        .filter(|(rank, _)| !rank.is_pre_release())
        .collect();
    releases.sort_by(|(a, _), (b, _)| b.cmp(a));
    let mut highest = None;
    for (_, listed) in releases {
        // Not skipped: an older version with no word would hide the damage.
        let entry = listed.entry.map_err(|reason| CatalogError::BrokenEntry {
            namespace: namespace.to_string(),
            name: format!("{name}@{}", listed.version.unwrap_or_default()),
            reason,
        })?;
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
            loaded: package_of(Path::new(&loaded))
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
