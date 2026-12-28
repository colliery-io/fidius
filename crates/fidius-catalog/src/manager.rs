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
    /// Then use [`Self::load`], or unload it first.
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
    /// one with no plugin is each loaded plugin of the package.
    ///
    /// It does not stop a call, and a client that the host still has works: the
    /// plugin is freed when the last one drops.
    async fn unload(&self, plugin: &str) -> Result<Unloaded, CatalogError>;
}

/// A loaded plugin of one version.
struct Loaded {
    /// The name that the plugin gives itself.
    plugin: String,
    /// If the package has no other plugin, so that its name is not necessary.
    only: bool,
    runtime: PluginRuntimeKind,
    /// An `Arc<C>` for the client type of the load.
    client: Box<dyn Any + Send + Sync>,
}

impl Loaded {
    fn is(&self, plugin: Option<&Name>) -> bool {
        plugin.map_or(self.only, |name| name.as_str() == self.plugin)
    }

    fn client<C: Send + Sync + 'static>(&self) -> Option<Arc<C>> {
        self.client.downcast_ref::<Arc<C>>().cloned()
    }
}

/// The loaded plugins of one version. The lock is held during a load, so that
/// two loads at the same time give one client.
type Slot = Arc<tokio::sync::Mutex<Vec<Loaded>>>;

/// A [`PluginManager`] on a [`Catalog`].
///
/// Each load reads the index, to find the version. So keep the client in place
/// of a load for each call. A clone shares the loaded plugins.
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
        // A client of a different type is not the one that the caller wants:
        // the load then says if the plugin has that interface.
        let plugin = wanted.plugin.clone();
        let loaded = |slot: &Vec<Loaded>, plugin: Option<&Name>| {
            slot.iter()
                .filter(|loaded| loaded.is(plugin))
                .find_map(Loaded::client::<C>)
        };
        let already = |id| CatalogError::AlreadyLoaded { id: Box::new(id) };
        if let Some(client) = loaded(&slot, plugin.as_ref()) {
            return match options {
                None => Ok(client),
                Some(_) => Err(already(wanted.id)),
            };
        }
        let with_options = options.is_some();
        let id = wanted.id.clone();
        let Opened {
            client,
            plugin: name,
            runtime,
        } = self
            .catalog
            .open::<C>(wanted, options.unwrap_or_default())
            .await?;
        // Loaded before by its name, and now with no name.
        let same = slot
            .iter_mut()
            .find(|loaded| loaded.plugin == name && loaded.client::<C>().is_some());
        if let Some(same) = same {
            same.only |= plugin.is_none();
            return match same.client() {
                Some(client) if !with_options => Ok(client),
                _ => Err(already(id)),
            };
        }
        let client = Arc::new(client);
        slot.push(Loaded {
            plugin: name,
            only: plugin.is_none(),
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
        let mut removed = Vec::new();
        for slot in slots {
            let mut slot = slot.lock().await;
            let is = |loaded: &Loaded| {
                let name = plugin.as_ref().map(Name::as_str);
                name.is_none_or(|name| name == loaded.plugin)
            };
            let (gone, stay) = slot.drain(..).partition(is);
            *slot = stay;
            removed.extend::<Vec<_>>(gone);
        }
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
        // The end of a plugin can run its code.
        blocking(move || {
            drop(removed);
            Ok(())
        })
        .await?;
        Ok(result)
    }
}
