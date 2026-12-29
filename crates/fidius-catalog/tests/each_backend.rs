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

//! One way through the catalog for a plugin of each runtime, on each backend:
//! publish, build, list, activate, load, call, unload and remove
//! (FIDIUS-T-0237). The author, the builder and the host share only the storage,
//! as three machines do.
//!
//! Postgres: see the top of `tests/postgres.rs`.

mod support;

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deadpool_diesel::postgres::{Manager, Pool, Runtime};
use fidius_catalog::object::{ObjectBlobStore, ObjectIndex};
use fidius_catalog::postgres::{migrate_postgres, PostgresBlobStore, PostgresIndex};
use fidius_catalog::{
    Catalog, CatalogBuilder, CatalogError, CatalogManager, ListFilter, PluginManager,
};
use object_store::memory::InMemory;
use object_store::ObjectStore;
use support::*;
use test_plugin_smoke::GreeterClient;

/// `module` is the Python module and its package: a process has one of each name.
async fn each_runtime(settings: impl Fn() -> CatalogBuilder, module: &str) {
    let tmp = tempfile::TempDir::new().unwrap();
    let machine = |name: &str| {
        settings()
            .namespace("ns")
            .cache(tmp.path().join(name))
            .author_keys([author().verifying_key()])
            .builder_keys([builder().verifying_key()])
            .build()
            .unwrap()
    };
    let (publisher, compiler, catalog) = (machine("author"), machine("builder"), machine("host"));
    let packages = [
        ("native", "::ConfiguredGreeter"),
        (module, ""),
        ("wasm", ""),
    ];
    for (name, _) in packages {
        let dir = match name {
            "native" => smoke_source(name),
            "wasm" => {
                let section = "[wasm]\ncomponent = \"plugin.wasm\"\n";
                let dir = package(name, "1.0.0", "wasm", section);
                let component = component("macro-configured");
                std::fs::write(dir.path().join("plugin.wasm"), component).unwrap();
                dir
            }
            _ => greeter(name, "1.0.0", module, ""),
        };
        publisher
            .publish_folder::<Any>(dir.path(), Some(&author()))
            .await
            .unwrap();
        if name == "native" {
            let key = builder();
            let build = compiler.build(name, "1.0.0", Some(&key));
            build.await.unwrap();
        }
    }
    let list = catalog.list(&ListFilter::default()).await.unwrap();
    let names: Vec<_> = list.iter().map(|listed| listed.name.as_str()).collect();
    assert_eq!(names, ["native", module, "wasm"]);
    assert!(list.iter().all(|listed| listed.entry.is_ok()));

    let manager = CatalogManager::new(catalog.clone());
    for (name, plugin) in packages {
        let plugin = format!("{name}{plugin}");
        let load = || catalog.load_with::<GreeterClient>(&plugin, greeting("Hej"));
        let e = err(load().await);
        assert!(matches!(e, CatalogError::NoActiveVersion { .. }), "{e}");
        catalog.activate(name, "1.0.0").await.unwrap();
        // The same call for each runtime.
        let client = load().await.unwrap();
        let managed: Arc<GreeterClient> = manager.load_with(&plugin, greeting("Hi")).await.unwrap();
        // A call into WASM blocks.
        let texts = tokio::task::spawn_blocking(move || (greet(&client), greet(&managed)));
        let texts = texts.await.unwrap();
        assert_eq!(texts, ("Hej, Ada!".into(), "Hi, Ada!".into()), "{name}");

        manager.unload(name).await.unwrap();
        catalog.deactivate(name).await.unwrap();
        catalog.remove(name, "1.0.0").await.unwrap();
        let e = err(load().await);
        assert!(matches!(e, CatalogError::PackageNotFound { .. }), "{e}");
    }
    // Nothing needs the bytes now: three archives, and the build.
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(catalog.prune(Duration::ZERO).await.unwrap().len(), 6);
}

#[tokio::test]
async fn files() {
    let f = Fixture::new();
    let settings = || Catalog::builder().index(f.index()).blobs(f.blobs());
    each_runtime(settings, "python_files").await;
}

#[tokio::test]
async fn object_store_in_memory() {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let settings = || {
        Catalog::builder()
            .index(ObjectIndex::new(store.clone(), "plugins"))
            .blobs(ObjectBlobStore::new(store.clone(), "plugins"))
    };
    each_runtime(settings, "python_object").await;
}

#[tokio::test]
async fn postgres() {
    let url = std::env::var("FIDIUS_TEST_POSTGRES_URL")
        .expect("set FIDIUS_TEST_POSTGRES_URL: see the top of tests/postgres.rs");
    let pool = Pool::builder(Manager::new(url, Runtime::Tokio1));
    let pool = pool.build().unwrap();
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let schema = format!("python_runtime_{:x}", time.as_nanos());
    migrate_postgres(&pool, &schema).await.unwrap();
    let settings = || {
        Catalog::builder()
            .index(PostgresIndex::new(pool.clone(), &schema).unwrap())
            .blobs(PostgresBlobStore::new(pool.clone(), &schema).unwrap())
    };
    each_runtime(settings, "python_postgres").await;
}
