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

//! Load and unload plugins by name.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use fidius_host::types::PluginRuntimeKind;
use fidius_host::{LoadOptions, TypedClient};

use crate::files::blocking;
use crate::load::{Opened, Wanted};
use crate::{Catalog, CatalogError, Name, PluginRef};

/// What an unload did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unloaded {
    /// The manager has no such plugin.
    NotLoaded,
    /// The manager let go of the plugin. It is freed when its last client
    /// drops.
    Released,
    /// The same, but Python keeps the code of the plugin. This process cannot
    /// load a different version of it: restart the process for that.
    NeedsRestart,
}

/// Loads plugins by name and keeps them until an unload. Code that needs
/// plugins can take any `M: PluginManager`: [`CatalogManager`] in a host, and a
/// simple one in a test. The methods are generic, so there is no
/// `dyn PluginManager`.
///
/// A plugin name is `package@version::Plugin`, as in [`Catalog::load_with`].
/// The version and the plugin are optional.
///
/// # For your own manager
///
/// - Loads of one plugin at the same time give one client.
/// - A plugin has one client type. A load with a different one fails with
///   [`CatalogError::OtherClient`].
/// - A load that fails leaves nothing.
/// - An error that has no better variant is a [`CatalogError::storage`].
#[async_trait]
pub trait PluginManager: Send + Sync {
    /// The client of a plugin: the loaded one, whatever its options were, or
    /// a new one with no options. With no version, it is the active version at
    /// this moment. So after an activation, it is a different client.
    async fn load<C>(&self, plugin: &str) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static;

    /// As [`Self::load`], for the latest version.
    async fn load_latest<C>(&self, plugin: &str) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static;

    /// Load a plugin with options. When it is loaded already, it fails with
    /// [`CatalogError::AlreadyLoaded`]: the loaded one can have other options.
    /// So load each plugin that needs options in one place, at the start, and
    /// use [`Self::load`] elsewhere.
    async fn load_with<C>(
        &self,
        plugin: &str,
        options: LoadOptions,
    ) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static;

    /// As [`Self::load_with`], for the latest version.
    async fn load_latest_with<C>(
        &self,
        plugin: &str,
        options: LoadOptions,
    ) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static;

    /// Let go of a plugin. A name with no version is each loaded version, and
    /// one with no plugin is each loaded plugin of the package. The version can
    /// be one that the catalog does not have any more.
    ///
    /// It does not stop a call, and a client that the host still has works. When
    /// the last client drops:
    ///
    /// - Native: the async runtime of the plugin stops, and the library unloads.
    ///   The drop waits for that, so do it off the async threads. The system can
    ///   keep the library in memory; macOS always does. Then a load of the same
    ///   file with other host functions fails.
    /// - WASM: the instance and its memory are freed. The compiled code can stay
    ///   for a later load: the process keeps the last 32 components.
    /// - Python: nothing. The modules stay until the process ends.
    ///
    /// When the caller drops the future before its end, the plugin can be
    /// unloaded or not.
    async fn unload(&self, plugin: &str) -> Result<Unloaded, CatalogError>;
}

/// A loaded plugin of one version.
struct Loaded {
    /// The name that the plugin gives itself.
    plugin: String,
    /// If the package has no other plugin.
    only: bool,
    runtime: PluginRuntimeKind,
    /// An `Arc<C>` for the client type of the load.
    client: Box<dyn Any + Send + Sync>,
}

/// The loaded plugins of one version. The lock is held during a load, so that
/// two loads at the same time give one client.
type Slot = Arc<tokio::sync::Mutex<Vec<Loaded>>>;

/// A [`PluginManager`] on a [`Catalog`].
///
/// Each load reads the index, to find the version. So keep the client in place
/// of a load for each call. A clone shares the loaded plugins.
///
/// While a plugin loads, other loads of the same version of its package wait. So
/// a plugin must not wait for a load of its own package when it starts, for
/// example in a host function.
///
/// The files of a loaded plugin stay in the local cache until the process ends,
/// also after an unload.
#[derive(Clone)]
pub struct CatalogManager {
    catalog: Catalog,
    /// By package and version.
    slots: Arc<Mutex<BTreeMap<(Name, Name), Slot>>>,
}

impl CatalogManager {
    /// Load the plugins of `catalog`.
    pub fn new(catalog: Catalog) -> Self {
        Self {
            catalog,
            slots: Arc::default(),
        }
    }

    /// `options`: `None` when a loaded client is fine.
    async fn open<C>(
        &self,
        wanted: Wanted,
        options: Option<LoadOptions>,
    ) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        let key = (wanted.id.name.clone(), wanted.id.version.clone());
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(slots.entry(key).or_default())
        };
        let mut slot = slot.lock().await;
        let asked = wanted.plugin.as_ref().map(Name::as_str);
        let loaded = slot
            .iter()
            .find(|loaded| asked.map_or(loaded.only, |name| name == loaded.plugin));
        if let Some(loaded) = loaded {
            let plugin = format!("{}::{}", wanted.id, loaded.plugin);
            return match (loaded.client.downcast_ref::<Arc<C>>(), options) {
                (_, Some(_)) => Err(CatalogError::AlreadyLoaded { plugin }),
                (None, None) => Err(CatalogError::OtherClient { plugin }),
                (Some(client), None) => Ok(Arc::clone(client)),
            };
        }
        let opened = self.catalog.open::<C>(wanted, options.unwrap_or_default());
        let Opened {
            client,
            plugin,
            only,
            runtime,
        } = opened.await?;
        let client = Arc::new(client);
        slot.push(Loaded {
            plugin,
            only,
            runtime,
            client: Box::new(Arc::clone(&client)),
        });
        Ok(client)
    }
}

#[async_trait]
impl PluginManager for CatalogManager {
    async fn load<C>(&self, plugin: &str) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        self.open(self.catalog.find(plugin).await?, None).await
    }

    async fn load_latest<C>(&self, plugin: &str) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        self.open(self.catalog.find_latest(plugin).await?, None)
            .await
    }

    async fn load_with<C>(&self, plugin: &str, options: LoadOptions) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        self.open(self.catalog.find(plugin).await?, Some(options))
            .await
    }

    async fn load_latest_with<C>(
        &self,
        plugin: &str,
        options: LoadOptions,
    ) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        self.open(self.catalog.find_latest(plugin).await?, Some(options))
            .await
    }

    async fn unload(&self, plugin: &str) -> Result<Unloaded, CatalogError> {
        let PluginRef {
            package,
            version,
            plugin,
        } = plugin.parse()?;
        let slots: Vec<Slot> = {
            let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            slots
                .iter()
                .filter(|((p, v), _)| *p == package && version.as_ref().is_none_or(|w| w == v))
                .map(|(_, slot)| Arc::clone(slot))
                .collect()
        };
        // First all locks, in the order of the map: when the caller stops the
        // wait for a slow load, nothing is unloaded yet.
        let mut locked = Vec::new();
        for slot in &slots {
            locked.push(slot.lock().await);
        }
        let asked = plugin.as_ref().map(Name::as_str);
        let mut removed = Vec::new();
        for slot in &mut locked {
            let is = |loaded: &mut Loaded| asked.is_none_or(|name| name == loaded.plugin);
            removed.extend(slot.extract_if(.., is));
        }
        drop(locked);
        drop(slots);
        // The empty slots that no load uses.
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, slot| {
                Arc::strong_count(slot) > 1 || slot.try_lock().is_ok_and(|slot| !slot.is_empty())
            });
        let result = if removed.is_empty() {
            Unloaded::NotLoaded
        } else if removed
            .iter()
            .any(|loaded| loaded.runtime == PluginRuntimeKind::Python)
        {
            Unloaded::NeedsRestart
        } else {
            Unloaded::Released
        };
        // The end of a plugin can run its code, and wait for it.
        blocking(move || {
            drop(removed);
            Ok(())
        })
        .await?;
        Ok(result)
    }
}
