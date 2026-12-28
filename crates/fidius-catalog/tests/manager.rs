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

//! Load and unload plugins by name (FIDIUS-T-0258).

mod support;

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use fidius_catalog::{CatalogError, CatalogManager, PluginManager, Unloaded};
use fidius_host::{LoadError, LoadOptions, TypedClient};
use support::*;
use test_plugin_smoke::{BytePipeClient, CalculatorClient, GreeterClient};

async fn fixture(versions: &[&str]) -> (Fixture, CatalogManager) {
    let f = Fixture::new();
    for version in versions {
        f.publish_native("hello", version, smoke()).await;
    }
    let manager = CatalogManager::new(f.catalog());
    (f, manager)
}

const CALCULATOR: &str = "hello::BasicCalculator";

#[tokio::test]
async fn a_second_load_gives_the_same_client() {
    let (f, manager) = fixture(&["1.0.0", "2.0.0"]).await;
    let first: Arc<CalculatorClient> = manager.load(CALCULATOR).await.unwrap();
    assert_eq!(first.add_direct(&2, &3).unwrap(), 5);
    // By each name of the active version, and by a clone of the manager.
    for name in [CALCULATOR, "hello@2.0.0::BasicCalculator"] {
        let again = manager.clone().load(name).await.unwrap();
        assert!(Arc::ptr_eq(&first, &again), "{name}");
    }
    let latest = manager.load_latest(CALCULATOR).await.unwrap();
    assert!(Arc::ptr_eq(&first, &latest));

    // A different version is a different client, also after an activation.
    let old: Arc<CalculatorClient> = manager.load("hello@1.0.0::BasicCalculator").await.unwrap();
    assert!(!Arc::ptr_eq(&first, &old));
    f.catalog().activate("hello", "1.0.0").await.unwrap();
    let active = manager.load(CALCULATOR).await.unwrap();
    assert!(Arc::ptr_eq(&old, &active));
    let latest = manager.load_latest(CALCULATOR).await.unwrap();
    assert!(Arc::ptr_eq(&first, &latest));
}

#[tokio::test(flavor = "multi_thread")]
async fn loads_at_the_same_time_give_one_client() {
    let (_f, manager) = fixture(&["1.0.0"]).await;
    let loads: Vec<_> = (0..8)
        .map(|_| {
            let manager = manager.clone();
            tokio::spawn(async move { manager.load::<CalculatorClient>(CALCULATOR).await })
        })
        .collect();
    let mut clients = Vec::new();
    for load in loads {
        clients.push(load.await.unwrap().unwrap());
    }
    assert!(clients.iter().all(|c| Arc::ptr_eq(c, &clients[0])));
}

#[tokio::test]
async fn a_load_with_options_does_not_give_a_client_with_other_options() {
    let (_f, manager) = fixture(&["1.0.0"]).await;
    let hej: Arc<GreeterClient> = manager.load_with(GREETER, greeting("Hej")).await.unwrap();
    for result in [
        manager.load_with(GREETER, greeting("Hi")).await,
        manager.load_latest_with(GREETER, greeting("Hi")).await,
    ] {
        let e = err::<Arc<GreeterClient>>(result);
        assert!(matches!(e, CatalogError::AlreadyLoaded { .. }), "{e}");
    }
    let same = manager.load(GREETER).await.unwrap();
    assert!(Arc::ptr_eq(&hej, &same));

    assert_eq!(manager.unload(GREETER).await.unwrap(), Unloaded::Released);
    let hi = manager.load_with(GREETER, greeting("Hi")).await.unwrap();
    assert_eq!(greet(&hi), "Hi, Ada!");
    // The old client still works.
    assert_eq!(greet(&hej), "Hej, Ada!");
}

#[tokio::test]
async fn a_failed_load_leaves_nothing() {
    let (_f, manager) = fixture(&["1.0.0"]).await;
    let e = err(manager.load::<BytePipeClient>(CALCULATOR).await);
    assert!(
        matches!(
            e,
            CatalogError::Load(LoadError::InterfaceHashMismatch { .. })
        ),
        "{e}"
    );
    assert_eq!(
        manager.unload(CALCULATOR).await.unwrap(),
        Unloaded::NotLoaded
    );
    let _calculator: Arc<CalculatorClient> = manager.load(CALCULATOR).await.unwrap();
    let e = err(manager.load::<BytePipeClient>(CALCULATOR).await);
    assert!(matches!(e, CatalogError::OtherClient { .. }), "{e}");
    // The package has several plugins, whatever is loaded.
    let e = err(manager.load::<CalculatorClient>("hello").await);
    assert!(
        matches!(e, CatalogError::Load(LoadError::PluginNameRequired { .. })),
        "{e}"
    );
}

/// The package has one plugin, so its name is not necessary, in any order.
#[tokio::test]
async fn the_only_plugin_of_a_package_needs_no_name() {
    let (library, plugin) = one_plugin();
    let f = Fixture::new();
    f.publish_native("one", "1.0.0", &library).await;
    let manager = CatalogManager::new(f.catalog());
    let named = format!("one::{plugin}");
    for (first, second) in [(&*named, "one"), ("one", &*named)] {
        let client: Arc<Raw> = manager.load(first).await.unwrap();
        let same = manager.load(second).await.unwrap();
        assert!(Arc::ptr_eq(&client, &same), "{first}, then {second}");
        let e = err(manager.load_with::<Raw>(second, LoadOptions::new()).await);
        assert!(matches!(e, CatalogError::AlreadyLoaded { .. }), "{e}");
        manager.unload(second).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_goes_on_during_an_unload() {
    let (_f, manager) = fixture(&["1.0.0"]).await;
    let client: Arc<CalculatorClient> = manager.load(CALCULATOR).await.unwrap();
    let (started, start) = std::sync::mpsc::channel();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let calls = std::thread::spawn(move || {
        let mut calls = 0;
        while stopped.try_recv().is_err() {
            assert_eq!(client.add_direct(&2, &3).unwrap(), 5);
            calls += 1;
            let _ = started.send(calls);
        }
    });
    start.recv().unwrap();
    assert_eq!(manager.unload("hello").await.unwrap(), Unloaded::Released);
    // Calls that start after the unload.
    let calls_so_far = start.try_iter().last().unwrap_or(1);
    while start.recv().unwrap() < calls_so_far + 10 {}
    stop.send(()).unwrap();
    calls.join().unwrap();
}

/// The caller stops to wait. Then the plugin is there, and not lost.
#[cfg(feature = "python")]
#[tokio::test(flavor = "multi_thread")]
async fn an_unload_that_waits_for_a_load_unloads_nothing_yet() {
    let f = Fixture::new();
    f.publish_native("mixed", "1.0.0", smoke()).await;
    let slow = greeter("mixed", "2.0.0", "manager_slow", "");
    let file = slow.path().join("manager_slow.py");
    let code = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("import time\ntime.sleep(2)\n{code}")).unwrap();
    f.publish(slow.path()).await;
    let manager = CatalogManager::new(f.catalog());
    let name = "mixed::BasicCalculator";
    let client: Arc<CalculatorClient> = manager.load(name).await.unwrap();
    let load = tokio::spawn({
        let manager = manager.clone();
        async move {
            let load = manager.load_with::<GreeterClient>("mixed@2.0.0", greeting("Hej"));
            load.await.map(|_| ())
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let short = std::time::Duration::from_millis(100);
    let unload = tokio::time::timeout(short, manager.unload("mixed")).await;
    assert!(unload.is_err(), "it waits for the load");
    let same = manager.load(name).await.unwrap();
    assert!(Arc::ptr_eq(&client, &same));
    load.await.unwrap().unwrap();
    assert_eq!(
        manager.unload("mixed").await.unwrap(),
        Unloaded::NeedsRestart
    );
}

#[tokio::test]
async fn an_unload_lets_go_of_what_it_names() {
    let (_f, manager) = fixture(&["1.0.0", "2.0.0"]).await;
    let load = || async {
        let old = "hello@1.0.0::BasicCalculator";
        let old: Arc<CalculatorClient> = manager.load(old).await.unwrap();
        let new: Arc<CalculatorClient> = manager.load(CALCULATOR).await.unwrap();
        let greeter = manager.load_with(GREETER, greeting("Hej")).await;
        let greeter: Arc<GreeterClient> = greeter.unwrap();
        let clients = (Arc::downgrade(&old), Arc::downgrade(&new));
        (clients.0, clients.1, Arc::downgrade(&greeter))
    };
    let (old, new, greeter) = load().await;
    let alive = || {
        [
            old.strong_count() > 0,
            new.strong_count() > 0,
            greeter.strong_count() > 0,
        ]
    };
    assert_eq!(alive(), [true; 3], "the manager keeps them");
    let unload = |name: &'static str| {
        let manager = &manager;
        async move { manager.unload(name).await.unwrap() }
    };
    assert_eq!(unload("nope").await, Unloaded::NotLoaded);
    assert_eq!(unload("hello@3.0.0").await, Unloaded::NotLoaded);
    assert_eq!(unload("hello::Nope").await, Unloaded::NotLoaded);
    assert_eq!(alive(), [true; 3]);
    // One version, one plugin of each version, then all.
    assert_eq!(unload("hello@1.0.0").await, Unloaded::Released);
    assert_eq!(alive(), [false, true, true]);
    assert_eq!(unload(CALCULATOR).await, Unloaded::Released);
    assert_eq!(alive(), [false, false, true]);
    assert_eq!(unload("hello").await, Unloaded::Released);
    assert_eq!(alive(), [false; 3]);
    assert_eq!(unload("hello").await, Unloaded::NotLoaded);
    // And again.
    let (_, new, _) = load().await;
    assert!(new.strong_count() > 0);
    let e = manager.unload("a::b::c").await.unwrap_err();
    assert!(matches!(e, CatalogError::InvalidReference { .. }), "{e}");
}

/// The system unloads the library. Not on macOS: it never unloads a library
/// with thread-local variables, and each Rust library has them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_unload_frees_the_library() {
    extern "C" {
        fn dlopen(path: *const std::ffi::c_char, mode: i32) -> *mut std::ffi::c_void;
        fn dlclose(handle: *mut std::ffi::c_void) -> i32;
    }
    let (f, manager) = fixture(&["1.0.0"]).await;
    let client: Arc<CalculatorClient> = manager.load(CALCULATOR).await.unwrap();
    let file = f.cached("plugin.so").remove(0);
    let file = file.canonicalize().unwrap();
    let file = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
    let loaded = || {
        const LAZY_IF_LOADED: i32 = 0x1 | 0x4;
        // SAFETY: it only looks if the library is loaded, and closes its own
        // handle.
        unsafe {
            let handle = dlopen(file.as_ptr(), LAZY_IF_LOADED);
            !handle.is_null() && dlclose(handle) == 0
        }
    };
    manager.unload(CALCULATOR).await.unwrap();
    assert!(loaded(), "the client still needs it");
    drop(client);
    // The threads that ran its code can keep it until they end.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while loaded() {
        assert!(std::time::Instant::now() < deadline, "it stays loaded");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[cfg(feature = "python")]
#[tokio::test]
async fn python_needs_a_restart_for_a_different_version() {
    let f = Fixture::new();
    for version in ["1.0.0", "2.0.0"] {
        f.publish(greeter("hello", version, "manager_versions", "").path())
            .await;
    }
    let manager = CatalogManager::new(f.catalog());
    let load = |name: &'static str| manager.load_with::<GreeterClient>(name, greeting("Hej"));
    let client = load("hello@1.0.0").await.unwrap();
    // The package has one plugin, so its name is not necessary.
    let named = manager.load("hello@1.0.0").await.unwrap();
    assert!(Arc::ptr_eq(&client, &named));
    assert_eq!(
        manager.unload("hello").await.unwrap(),
        Unloaded::NeedsRestart
    );
    let e = err(load("hello@2.0.0").await);
    assert!(matches!(e, CatalogError::PythonPackageInUse { .. }), "{e}");
    // The same version loads again.
    assert_eq!(greet(&load("hello@1.0.0").await.unwrap()), "Hej, Ada!");
}

/// The plugin has the only other reference to the policy.
#[cfg(feature = "wasm")]
#[tokio::test(flavor = "multi_thread")]
async fn an_unload_frees_a_wasm_plugin() {
    struct Deny;
    impl fidius_host::EgressPolicy for Deny {
        fn authorize(
            &self,
            _: &mut fidius_host::http_types::request::Parts,
        ) -> Result<(), fidius_host::EgressDenied> {
            Err(fidius_host::EgressDenied::new("test"))
        }
    }
    let f = Fixture::new();
    f.publish(wasm_package("macro-configured", &["http"]).path())
        .await;
    let manager = CatalogManager::new(f.catalog());
    let policy = Arc::new(Deny);
    let options = greeting("Hej").egress_policy(policy.clone());
    let client: Arc<GreeterClient> = manager.load_with("hello@1.0.0", options).await.unwrap();
    assert_eq!(greet(&client), "Hej, Ada!");
    assert_eq!(manager.unload("hello").await.unwrap(), Unloaded::Released);
    assert!(Arc::strong_count(&policy) > 1, "the client still needs it");
    assert_eq!(greet(&client), "Hej, Ada!");
    drop(client);
    assert_eq!(Arc::strong_count(&policy), 1);
}

/// A manager with no catalog, as in the tests of a host.
#[derive(Default)]
struct Fake(Mutex<BTreeMap<String, Arc<dyn Any + Send + Sync>>>);

impl Fake {
    fn with(name: &str, client: impl TypedClient + Send + Sync + 'static) -> Self {
        let client: Arc<dyn Any + Send + Sync> = Arc::new(client);
        Self(Mutex::new([(name.to_string(), client)].into()))
    }
}

#[async_trait]
impl PluginManager for Fake {
    async fn load<C>(&self, plugin: &str) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        let client = self.0.lock().unwrap().get(plugin).cloned();
        let client = client.and_then(|client| client.downcast().ok());
        client.ok_or_else(|| CatalogError::PackageNotFound {
            name: plugin.to_string(),
        })
    }

    async fn load_latest<C>(&self, plugin: &str) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        self.load(plugin).await
    }

    async fn load_with<C>(&self, plugin: &str, _: LoadOptions) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        Err(CatalogError::AlreadyLoaded {
            plugin: plugin.to_string(),
        })
    }

    async fn load_latest_with<C>(
        &self,
        plugin: &str,
        options: LoadOptions,
    ) -> Result<Arc<C>, CatalogError>
    where
        C: TypedClient + Send + Sync + 'static,
    {
        self.load_with(plugin, options).await
    }

    async fn unload(&self, plugin: &str) -> Result<Unloaded, CatalogError> {
        Ok(match self.0.lock().unwrap().remove(plugin) {
            Some(_) => Unloaded::Released,
            None => Unloaded::NotLoaded,
        })
    }
}

/// Code of a host that knows only the trait.
async fn sum(manager: &impl PluginManager) -> Result<i64, CatalogError> {
    let calculator: Arc<CalculatorClient> = manager.load(CALCULATOR).await?;
    Ok(calculator.add_direct(&2, &3).unwrap())
}

#[tokio::test]
async fn a_host_uses_the_catalog_or_a_fake() {
    let (_f, manager) = fixture(&["1.0.0"]).await;
    assert_eq!(sum(&manager).await.unwrap(), 5);

    let library = fidius_host::loader::load_library(smoke()).unwrap();
    let mut plugins = library.plugins.into_iter();
    let plugin = plugins.find(|p| p.info.name == "BasicCalculator");
    let handle = fidius_host::PluginHandle::from_loaded(plugin.unwrap()).unwrap();
    let fake = Fake::with(CALCULATOR, CalculatorClient::from_handle(handle).unwrap());
    assert_eq!(sum(&fake).await.unwrap(), 5);
    assert_eq!(fake.unload(CALCULATOR).await.unwrap(), Unloaded::Released);
    sum(&fake).await.unwrap_err();
}
