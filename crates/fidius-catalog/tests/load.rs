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

//! Load a plugin through the catalog (FIDIUS-T-0233), on the file backend.

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use fidius_catalog::{
    BlobRef, BlobStore, CatalogError, CatalogIndex, Digest, Entry, Name, NewBuild, SigningKey,
    UnpackOptions, PLATFORM,
};
use fidius_core::descriptor::ABI_VERSION;
use fidius_host::{LoadError, PluginHandle, PluginInterface, TypedClient};
use support::*;
use test_plugin_smoke::{BytePipeClient, CalculatorClient, GreeterClient};

#[tokio::test]
async fn loads_the_active_version_and_a_pinned_one() {
    let f = Fixture::new();
    for version in ["1.0.0", "2.0.0"] {
        f.publish_native("hello", version, smoke()).await;
    }
    let catalog = f.catalog();
    let client: GreeterClient = catalog.load_with(GREETER, greeting("Hej")).await.unwrap();
    assert_eq!(greet(&client), "Hej, Ada!");
    // The two versions have the same library, and each has its own entry.
    let library = format!("plugin.{}", std::env::consts::DLL_EXTENSION);
    assert_eq!(f.cached(&library).len(), 1);
    let pinned = "hello@1.0.0::ConfiguredGreeter";
    let client: GreeterClient = catalog.load_with(pinned, greeting("Hi")).await.unwrap();
    assert_eq!(greet(&client), "Hi, Ada!");
    assert_eq!(f.cached(&library).len(), 2);

    // A plugin with no config, and the call with no options.
    let client: CalculatorClient = catalog.load("hello::BasicCalculator").await.unwrap();
    assert_eq!(client.add_direct(&2, &3).unwrap(), 5);
}

#[tokio::test]
async fn the_latest_version_is_the_highest_one_that_this_host_can_load() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let latest = || async {
        catalog
            .load_latest_with::<GreeterClient>(GREETER, greeting("Hej"))
            .await
    };
    let e = err(latest().await);
    assert!(matches!(e, CatalogError::PackageNotFound { .. }), "{e}");
    let publish = |version: &'static str| {
        let dir = package("hello", version, "rust", "");
        let f = &f;
        async move { f.publish(dir.path()).await }
    };
    publish("1.0.0-rc.1").await;
    let e = err(latest().await);
    assert!(matches!(e, CatalogError::NoRelease { .. }), "{e}");
    // No version has a build: the error is of the highest one.
    for version in ["1.2.0", "1.10.0", "2.0.0-rc.1"] {
        publish(version).await;
    }
    let e = err(latest().await);
    assert!(
        matches!(&e, CatalogError::NoBuild { id, .. } if id.version.as_str() == "1.10.0"),
        "{e}"
    );

    // The entry shows which one loaded: only that one gets into the cache.
    let loaded = || {
        let statements = f.cached("build.json");
        let versions = statements.iter().map(|file| {
            let json: Any = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            json["version"].as_str().unwrap().to_string()
        });
        versions.collect::<std::collections::BTreeSet<_>>()
    };
    f.publish_native("hello", "1.2.0", smoke()).await;
    assert_eq!(greet(&latest().await.unwrap()), "Hej, Ada!");
    assert_eq!(loaded(), ["1.2.0".to_string()].into());
    // 1.2.0 is active. A higher build loads with no activation.
    f.publish_native("hello", "1.10.0", smoke()).await;
    catalog.activate("hello", "1.2.0").await.unwrap();
    latest().await.unwrap();
    assert!(loaded().contains("1.10.0"));

    let pinned = catalog
        .load_latest::<GreeterClient>("hello@1.2.0::ConfiguredGreeter")
        .await;
    let e = err(pinned);
    assert!(matches!(e, CatalogError::InvalidReference { .. }), "{e}");
}

/// It must not load an older one with no word.
#[tokio::test]
async fn a_damaged_latest_version_is_an_error() {
    let f = Fixture::new();
    for version in ["1.0.0", "2.0.0"] {
        f.publish_native("hello", version, smoke()).await;
    }
    let index = f.tmp.path().join("index/ns/hello.json");
    let good: Any = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    // An entry that cannot be read, and a version that does not fit the scheme.
    let mut unreadable = good.clone();
    unreadable["versions"]["2.0.0"] = 1.into();
    let mut unfit = good.clone();
    unfit["versions"]["one"] = good["versions"]["1.0.0"].clone();
    for bad in [unreadable, unfit] {
        std::fs::write(&index, bad.to_string()).unwrap();
        let load = f.catalog();
        let load = load.load_latest::<CalculatorClient>("hello::BasicCalculator");
        let e = err(load.await);
        assert!(matches!(e, CatalogError::BrokenEntry { .. }), "{e}");
    }
}

#[tokio::test]
async fn the_latest_increasing_version_is_the_highest_number() {
    let f = Fixture::new();
    let rules = fidius_catalog::Versioning::increasing();
    f.catalog().set_versioning("hello", rules).await.unwrap();
    for version in ["10", "9"] {
        f.publish_native("hello", version, smoke()).await;
    }
    let client: CalculatorClient = f
        .catalog()
        .load_latest("hello::BasicCalculator")
        .await
        .unwrap();
    assert_eq!(client.add_direct(&2, &3).unwrap(), 5);
    let json = std::fs::read_to_string(&f.cached("build.json")[0]).unwrap();
    assert!(
        json.contains(r#""version": "10""#) || json.contains(r#""version":"10""#),
        "{json}"
    );
}

#[tokio::test]
async fn each_missing_thing_has_its_own_error() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let catalog = f.catalog();
    let load = |plugin: &'static str| catalog.load::<CalculatorClient>(plugin);
    let e = err(load("nope").await);
    assert!(matches!(e, CatalogError::PackageNotFound { .. }), "{e}");
    let e = err(load("hello@9.0.0::BasicCalculator").await);
    assert!(matches!(e, CatalogError::VersionNotFound { .. }), "{e}");
    let e = err(load("a::b::c").await);
    assert!(matches!(e, CatalogError::InvalidReference { .. }), "{e}");
    let e = err(load("hello::Nope").await);
    assert!(
        matches!(e, CatalogError::Load(LoadError::PluginNotInPackage { .. })),
        "{e}"
    );
    // Several plugins, and no name.
    let e = err(load("hello").await);
    assert!(
        matches!(e, CatalogError::Load(LoadError::PluginNameRequired { .. })),
        "{e}"
    );
    assert!(e.to_string().contains("BasicCalculator"), "{e}");
    catalog.deactivate("hello").await.unwrap();
    let e = err(load("hello::BasicCalculator").await);
    assert!(matches!(e, CatalogError::NoActiveVersion { .. }), "{e}");
}

#[tokio::test]
async fn a_library_with_one_plugin_loads_by_the_package_name() {
    let (library, name) = one_plugin();
    let f = Fixture::new();
    f.publish_native("single", "1.0.0", &library).await;
    let client: Raw = f.catalog().load("single").await.unwrap();
    assert_eq!(client.0.info().name, name);
}

#[tokio::test]
async fn a_package_with_no_build_for_this_host_lists_the_builds() {
    let f = Fixture::new();
    let digest = f
        .publish(package("hello", "1.0.0", "rust", "").path())
        .await;
    let catalog = f.catalog();
    catalog.activate("hello", "1.0.0").await.unwrap();
    let e = err(catalog.load::<GreeterClient>("hello").await);
    assert!(matches!(e, CatalogError::NoBuild { .. }), "{e}");
    assert!(e.to_string().ends_with("it has: none"), "{e}");
    // A different platform, and a different ABI version.
    for (platform, abi_version) in [("other-platform", ABI_VERSION), (PLATFORM, ABI_VERSION + 1)] {
        let build = NewBuild {
            platform: platform.into(),
            abi_version,
            ..NewBuild::for_this_platform("library", digest)
        };
        catalog
            .add_build("hello", "1.0.0", build, Some(&builder()))
            .await
            .unwrap();
    }
    let e = err(catalog.load::<GreeterClient>("hello").await).to_string();
    assert!(e.contains("other-platform"), "{e}");
    assert!(e.contains(&format!("ABI {}", ABI_VERSION + 1)), "{e}");
}

#[tokio::test]
async fn a_second_load_reads_nothing_from_the_store() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    f.reads();
    for expected in [3, 0, 0] {
        let client: GreeterClient = f
            .catalog()
            .load_with(GREETER, greeting("Hej"))
            .await
            .unwrap();
        assert_eq!(greet(&client), "Hej, Ada!");
        assert_eq!(f.reads(), expected, "library, build.json, build.sig");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn loads_at_the_same_time_leave_a_correct_cache() {
    let f = Arc::new(Fixture::new());
    f.publish_native("hello", "1.0.0", smoke()).await;
    let loads: Vec<_> = (0..8)
        .map(|i| {
            let f = Arc::clone(&f);
            tokio::spawn(async move {
                let options = greeting(&i.to_string());
                let client: GreeterClient = f.catalog().load_with(GREETER, options).await.unwrap();
                assert_eq!(greet(&client), format!("{i}, Ada!"));
            })
        })
        .collect();
    for load in loads {
        load.await.unwrap();
    }
    f.reads();
    let _: GreeterClient = f.catalog().load_with(GREETER, greeting("x")).await.unwrap();
    assert_eq!(f.reads(), 0);
    // No unfinished folder is left.
    let left = std::fs::read_dir(f.cache()).unwrap().filter(|item| {
        let name = item.as_ref().unwrap().file_name();
        name.to_string_lossy().starts_with(".tmp-")
    });
    assert_eq!(left.count(), 0);
}

/// Put the entry of a catalog into its cache, with no load: a load would hold
/// it until this process ends.
async fn fill_cache(f: &Fixture, plugin: &str) {
    // The wrong interface: it fails after the cache is full and verified.
    let e = err(f.catalog().load::<BytePipeClient>(plugin).await);
    assert!(matches!(e, CatalogError::Load(_)), "{e}");
}

#[tokio::test]
async fn a_changed_file_in_the_cache_never_runs() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    fill_cache(&f, GREETER).await;
    f.reads();
    let library = f.cached(&format!("plugin.{}", std::env::consts::DLL_EXTENSION));
    // Each file of the entry. No process uses it: it is fetched again.
    for file in [
        library[0].as_path(),
        &library[0].with_file_name("build.json"),
    ] {
        std::fs::write(file, "evil").unwrap();
        fill_cache(&f, GREETER).await;
        assert_eq!(f.reads(), 3);
        assert_ne!(std::fs::read(file).unwrap(), b"evil");
    }
    std::fs::remove_file(library[0].with_file_name("build.sig")).unwrap();
    fill_cache(&f, GREETER).await;
    assert_eq!(f.reads(), 3);

    // Now it is loaded. A change after that fails the next load.
    let client: GreeterClient = f
        .catalog()
        .load_with(GREETER, greeting("Hej"))
        .await
        .unwrap();
    let json = library[0].with_file_name("build.json");
    let good = std::fs::read(&json).unwrap();
    std::fs::write(&json, "evil").unwrap();
    let e = err(f.catalog().load::<GreeterClient>(GREETER).await);
    assert!(matches!(e, CatalogError::SignatureInvalid { .. }), "{e}");
    assert_eq!(greet(&client), "Hej, Ada!");
    std::fs::write(&json, good).unwrap();
}

#[tokio::test]
async fn a_load_fails_after_its_key_is_removed() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    fill_cache(&f, GREETER).await;
    let without = f
        .settings()
        .author_keys([author().verifying_key()])
        .builder_keys([SigningKey::from_bytes(&[9; 32]).verifying_key()])
        .build()
        .unwrap();
    let e = err(without.load::<GreeterClient>(GREETER).await);
    assert!(matches!(e, CatalogError::SignatureInvalid { .. }), "{e}");
    // The key of an author does not help.
    let only_author = f
        .settings()
        .author_keys([
            author().verifying_key(),
            SigningKey::from_bytes(&[2; 32]).verifying_key(),
        ])
        .build()
        .unwrap();
    let e = err(only_author.load::<GreeterClient>(GREETER).await);
    assert!(matches!(e, CatalogError::SignatureInvalid { .. }), "{e}");
}

/// A person who can write to the storage, and has no key.
#[tokio::test]
async fn the_storage_cannot_choose_what_runs() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let good = f
        .index()
        .resolve(
            &Name::new("ns").unwrap(),
            &Name::new("hello").unwrap(),
            None,
        )
        .await
        .unwrap();
    /// Give `hello@2` an entry that `change` made from the good one.
    async fn forge(f: &Fixture, good: &Entry, change: impl FnOnce(&mut Entry)) -> CatalogError {
        let version = Name::new("2.0.0").unwrap();
        let mut entry = good.clone();
        entry.id.version = version.clone();
        entry.manifest.package.version = "2.0.0".into();
        change(&mut entry);
        f.overwrite(&entry).await;
        err(f
            .catalog()
            .load_with::<GreeterClient>("hello@2.0.0::ConfiguredGreeter", greeting("x"))
            .await)
    }

    // The signed build of version 1, as version 2.
    let e = forge(&f, &good, |_| {}).await;
    assert!(
        matches!(
            e,
            CatalogError::Mismatch {
                field: "version",
                ..
            }
        ),
        "{e}"
    );
    // A different library behind the signed statement.
    let evil = Bytes::from_static(b"evil library");
    let digest = Digest::of(&evil);
    f.blobs().put(&digest, evil.clone()).await.unwrap();
    let e = err(async {
        let mut entry = good.clone();
        entry.builds[0].library = BlobRef::of(&evil);
        f.overwrite(&entry).await;
        f.catalog()
            .load_with::<GreeterClient>("hello@1.0.0::ConfiguredGreeter", greeting("x"))
            .await
    }
    .await);
    assert!(
        matches!(
            e,
            CatalogError::Mismatch {
                field: "library digest",
                ..
            }
        ),
        "{e}"
    );
    // A build for a different platform, under the name of this one.
    let source = f
        .publish(package("other", "2.0.0", "rust", "").path())
        .await;
    let build = NewBuild {
        platform: "other-platform".into(),
        ..NewBuild::for_this_platform(std::fs::read(smoke()).unwrap(), source)
    };
    f.catalog()
        .add_build("other", "2.0.0", build, Some(&builder()))
        .await
        .unwrap();
    let ns = Name::new("ns").unwrap();
    let mut other = f
        .index()
        .resolve(
            &ns,
            &Name::new("other").unwrap(),
            Some(&Name::new("2.0.0").unwrap()),
        )
        .await
        .unwrap();
    other.builds[0].platform = PLATFORM.into();
    f.overwrite(&other).await;
    let e = err(f.catalog().load::<GreeterClient>("other@2.0.0").await);
    assert!(
        matches!(
            e,
            CatalogError::Mismatch {
                field: "platform",
                ..
            }
        ),
        "{e}"
    );
    // No signature, and a signature that the store does not have.
    let e = forge(&f, &good, |entry| entry.builds[0].signature = None).await;
    assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
    let e = forge(&f, &good, |entry| {
        entry.builds[0].signature = Some(BlobRef::of(b"lost"));
    })
    .await;
    assert!(matches!(e, CatalogError::BlobNotFound(_)), "{e}");
    // The Rust package as a Python one: its source is not a plugin.
    let e = forge(&f, &good, |entry| {
        entry.manifest.package.runtime = Some("python".into());
        entry.manifest.python = serde_json::from_value(serde_json::json!({
            "entry_module": "evil"
        }))
        .unwrap();
    })
    .await;
    assert!(matches!(e, CatalogError::Mismatch { .. }), "{e}");
}

/// The entry of `hello@1.0.0`.
async fn entry_of_hello(f: &Fixture) -> Entry {
    let [namespace, name, version] = ["ns", "hello", "1.0.0"].map(|name| Name::new(name).unwrap());
    let index = f.index();
    let entry = index.resolve(&namespace, &name, Some(&version)).await;
    entry.unwrap()
}

/// The builder signed the library of one source, and the entry names another.
#[tokio::test]
async fn a_build_of_a_different_source_does_not_load() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let good = entry_of_hello(&f).await;
    // Verified and in the cache, as a host before this check has it.
    fill_cache(&f, "hello@1.0.0::ConfiguredGreeter").await;
    let mut entry = good.clone();
    entry.digest = Digest::of(b"another source");
    f.overwrite(&entry).await;
    let load = f.catalog();
    let load = load.load_with::<GreeterClient>("hello@1.0.0::ConfiguredGreeter", greeting("x"));
    let e = err(load.await);
    assert!(
        matches!(
            e,
            CatalogError::Mismatch {
                field: "source digest",
                ..
            }
        ),
        "{e}"
    );
    let text = e.to_string();
    for part in [
        "hello@1.0.0",
        &*good.digest.to_string(),
        &*entry.digest.to_string(),
    ] {
        assert!(text.contains(part), "{text}");
    }
}

fn is_mismatch(e: &CatalogError, name: &str) -> bool {
    matches!(e, CatalogError::Mismatch { field, .. } if *field == name)
}

#[tokio::test]
async fn gives_a_verified_library_with_no_load() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let library = f.catalog();
    let library = library.verified_library("hello", "1.0.0").await.unwrap();
    assert!(library.path().starts_with(f.cache()));
    let bytes = std::fs::read(library.path()).unwrap();
    assert_eq!(bytes, std::fs::read(smoke()).unwrap());
    assert_eq!(library.library_digest(), Digest::of(&bytes));
    let entry = entry_of_hello(&f).await;
    assert_eq!(library.source_digest(), entry.digest);
    let loaded = fidius_host::loader::load_library(library.path()).unwrap();
    assert!(!loaded.plugins.is_empty());

    // These bytes cannot load. So the call did not try it.
    let digest = f
        .publish(package("noise", "1.0.0", "rust", "").path())
        .await;
    let build = NewBuild::for_this_platform("not a library", digest);
    let catalog = f.catalog();
    catalog
        .add_build("noise", "1.0.0", build, Some(&builder()))
        .await
        .unwrap();
    let e = err(catalog.load::<GreeterClient>("noise@1.0.0").await);
    assert!(matches!(e, CatalogError::Load(_)), "{e}");
    let library = catalog.verified_library("noise", "1.0.0").await.unwrap();
    assert_eq!(std::fs::read(library.path()).unwrap(), b"not a library");
}

#[tokio::test]
async fn a_verified_library_with_changed_bytes_is_refused() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let catalog = f.catalog();
    let get = || catalog.verified_library("hello", "1.0.0");
    let library = get().await.unwrap();
    let path = library.path().to_path_buf();
    std::fs::write(&path, "evil").unwrap();
    // A process can have it open, so the catalog does not replace it.
    let e = err(get().await);
    assert!(is_mismatch(&e, "library digest"), "{e}");
    assert!(e.to_string().contains("hello@1.0.0"), "{e}");
    // Now nobody uses it: it is fetched again.
    drop(library);
    let library = get().await.unwrap();
    assert_eq!(library.path(), path);
    assert_eq!(
        Digest::of(&std::fs::read(&path).unwrap()),
        library.library_digest()
    );
    drop(library);

    // The checks of a load, each with a changed storage.
    let good = entry_of_hello(&f).await;
    let evil = Bytes::from_static(b"evil library");
    f.blobs()
        .put(&Digest::of(&evil), evil.clone())
        .await
        .unwrap();
    let forge = |change: fn(&mut Entry)| {
        let (f, mut entry) = (&f, good.clone());
        change(&mut entry);
        async move {
            f.overwrite(&entry).await;
            // A new cache: a host that never had the good one.
            let cache = tempfile::TempDir::new().unwrap();
            let new = f
                .settings()
                .cache(cache.path().join("cache"))
                .author_keys([author().verifying_key()])
                .builder_keys([builder().verifying_key()])
                .build()
                .unwrap();
            err(new.verified_library("hello", "1.0.0").await)
        }
    };
    let e = forge(|entry| entry.builds[0].library = BlobRef::of(b"evil library")).await;
    assert!(is_mismatch(&e, "library digest"), "{e}");
    let e = forge(|entry| entry.digest = Digest::of(b"another source")).await;
    assert!(is_mismatch(&e, "source digest"), "{e}");
    let e = forge(|entry| entry.builds[0].signature = None).await;
    assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
}

#[tokio::test]
async fn a_prune_keeps_a_verified_library_until_it_drops() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let library = f.catalog();
    let library = library.verified_library("hello", "1.0.0").await.unwrap();
    let path = library.path().to_path_buf();
    let prune = || async { f.catalog().prune_cache(Duration::ZERO).await.unwrap().len() };
    assert_eq!(prune().await, 0);
    assert!(path.exists());
    drop(library);
    assert_eq!(prune().await, 1);
    assert!(!path.exists());
}

#[tokio::test]
async fn only_a_rust_package_with_a_build_has_a_verified_library() {
    let f = Fixture::new();
    f.publish(package("hello", "1.0.0", "rust", "").path())
        .await;
    let section = "[python]\nentry_module = \"m\"\n";
    f.publish(package("script", "1.0.0", "python", section).path())
        .await;
    let catalog = f.catalog();
    let e = err(catalog.verified_library("hello", "1.0.0").await);
    assert!(matches!(e, CatalogError::NoBuild { .. }), "{e}");
    let e = err(catalog.verified_library("script", "1.0.0").await);
    assert!(matches!(e, CatalogError::NoBuilds { .. }), "{e}");
    let e = err(catalog.verified_library("hello", "2.0.0").await);
    assert!(matches!(e, CatalogError::VersionNotFound { .. }), "{e}");
}

/// A Python or WASM package unpacks at its first load.
#[tokio::test]
async fn the_unpack_limits_count_for_a_load() {
    let f = Fixture::new();
    let section = "[wasm]\ncomponent = \"m.wasm\"\n";
    let dir = package("hello", "1.0.0", "wasm", section);
    std::fs::write(dir.path().join("m.wasm"), "x").unwrap();
    f.publish(dir.path()).await;
    let limited = f.settings().author_keys([author().verifying_key()]);
    let limited = limited.unpack_options(UnpackOptions {
        max_entries: 2,
        ..UnpackOptions::default()
    });
    let e = err(limited
        .build()
        .unwrap()
        .load::<GreeterClient>("hello@1.0.0")
        .await);
    assert!(e.to_string().contains("more than 2 entries"), "{e}");
}

#[tokio::test]
async fn an_unsigned_build_needs_the_opt_out() {
    let f = Fixture::new();
    let unsigned = f.settings().allow_unsigned().build().unwrap();
    let dir = package("hello", "1.0.0", "rust", "");
    let digest = unsigned
        .publish_folder::<Any>(dir.path(), None)
        .await
        .unwrap()
        .digest;
    let build = NewBuild::for_this_platform(std::fs::read(smoke()).unwrap(), digest);
    unsigned
        .add_build("hello", "1.0.0", build, None)
        .await
        .unwrap();
    let plugin = "hello@1.0.0::ConfiguredGreeter";
    let e = err(f.catalog().load::<GreeterClient>(plugin).await);
    assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
    let client: GreeterClient = unsigned.load_with(plugin, greeting("Hej")).await.unwrap();
    assert_eq!(greet(&client), "Hej, Ada!");
}

#[tokio::test]
async fn a_wrong_interface_and_moved_methods_fail() {
    #[allow(dead_code, unexpected_cfgs)]
    mod moved {
        use test_plugin_smoke::{AddInput, AddOutput, MulInput, MulOutput};

        #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
        pub trait Calculator: Send + Sync {
            fn add_direct(&self, a: i64, b: i64) -> i64;
            fn add(&self, input: AddInput) -> AddOutput;
            fn version(&self) -> String;
            #[optional(since = 2)]
            fn multiply(&self, input: MulInput) -> MulOutput;
        }
    }
    struct MovedClient;
    impl TypedClient for MovedClient {
        fn interface() -> PluginInterface {
            use moved::__fidius_Calculator as api;
            PluginInterface::new(
                &api::Calculator_LAYOUT,
                &api::Calculator_PYTHON_DESCRIPTOR,
                &api::Calculator_WASM_DESCRIPTOR,
            )
        }
        fn from_handle(_: PluginHandle) -> Result<Self, LoadError> {
            Ok(Self)
        }
    }
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let plugin = "hello::BasicCalculator";
    let e = err(f.catalog().load::<GreeterClient>(plugin).await);
    assert!(
        matches!(
            e,
            CatalogError::Load(LoadError::InterfaceHashMismatch { .. })
        ),
        "{e}"
    );
    let e = err(f.catalog().load::<MovedClient>(plugin).await);
    assert!(
        matches!(&e, CatalogError::Load(LoadError::MethodMoved { method, .. }) if method == "add_direct"),
        "{e}"
    );
}

#[tokio::test]
async fn an_option_that_the_runtime_does_not_support_fails() {
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    let options = greeting("x").grants(["http"]);
    let e = err(f
        .catalog()
        .load_with::<GreeterClient>(GREETER, options)
        .await);
    assert!(
        matches!(
            e,
            CatalogError::Load(LoadError::UnsupportedOption {
                option: "grants",
                ..
            })
        ),
        "{e}"
    );
}

#[tokio::test]
async fn a_prune_of_the_cache_keeps_a_loaded_plugin() {
    let f = Fixture::new();
    f.publish_native("loaded", "1.0.0", smoke()).await;
    f.publish_native("unused", "1.0.0", smoke()).await;
    fill_cache(&f, "unused::ConfiguredGreeter").await;
    let client: GreeterClient = f
        .catalog()
        .load_with("loaded::ConfiguredGreeter", greeting("Hej"))
        .await
        .unwrap();
    let pruned = f.catalog().prune_cache(Duration::ZERO).await.unwrap();
    assert_eq!(pruned.len(), 1);
    // Also after the client is gone: Python would still need the files.
    drop(client);
    assert!(f
        .catalog()
        .prune_cache(Duration::ZERO)
        .await
        .unwrap()
        .is_empty());
    f.reads();
    let _: GreeterClient = f
        .catalog()
        .load_with("loaded::ConfiguredGreeter", greeting("Hej"))
        .await
        .unwrap();
    assert_eq!(f.reads(), 0);
}

/// A version that does not load must not leave anything in the cache.
#[cfg(unix)]
#[tokio::test]
async fn a_read_only_folder_in_an_archive_leaves_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let dir = package(
        "evil",
        "1.0.0",
        "wasm",
        "[wasm]\ncomponent = \"a/m.wasm\"\n",
    );
    std::fs::create_dir(dir.path().join("a")).unwrap();
    std::fs::write(dir.path().join("a/m.wasm"), "x").unwrap();
    let out = tempfile::TempDir::new().unwrap();
    let path = out.path().join("evil.fid");
    let encoder = bzip2::write::BzEncoder::new(
        std::fs::File::create(&path).unwrap(),
        bzip2::Compression::best(),
    );
    let read_only = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(dir.path().join("a"), mode).unwrap();
    };
    read_only(0o555);
    let mut tar = tar::Builder::new(encoder);
    tar.append_dir_all("evil", dir.path()).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    read_only(0o755);
    let anyone = f.settings().allow_unsigned().build().unwrap();
    let archive = std::fs::read(path).unwrap();
    anyone.publish_archive::<Any>(archive.into()).await.unwrap();

    let e = err(f.catalog().load::<GreeterClient>("evil@1.0.0").await);
    assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
    let left = std::fs::read_dir(f.cache()).unwrap();
    let left: Vec<_> = left.map(|item| item.unwrap().file_name()).collect();
    assert_eq!(left.len(), 1, "a lock file only: {left:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn only_this_user_can_write_to_the_cache() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.publish_native("hello", "1.0.0", smoke()).await;
    fill_cache(&f, GREETER).await;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&f.cache()), 0o700);
    let json = &f.cached("build.json")[0];
    assert_eq!(mode(json), 0o600);
    assert_eq!(mode(json.parent().unwrap()), 0o700);
    // A user who can open a lock file can stop each load.
    let entry = json.parent().unwrap().display().to_string();
    assert_eq!(mode(Path::new(&format!("{entry}.lock"))), 0o600);
    // A folder that others can write to.
    let open = std::fs::Permissions::from_mode(0o777);
    std::fs::set_permissions(f.cache(), open).unwrap();
    let e = err(f.catalog().load::<GreeterClient>(GREETER).await);
    assert!(matches!(e, CatalogError::CacheNotPrivate { .. }), "{e}");
}

#[cfg(not(feature = "python"))]
#[tokio::test]
async fn a_runtime_that_is_off_names_its_feature() {
    let f = Fixture::new();
    let dir = package(
        "hello",
        "1.0.0",
        "python",
        "[python]\nentry_module = \"hello\"\n",
    );
    std::fs::write(dir.path().join("hello.py"), "").unwrap();
    f.publish(dir.path()).await;
    let e = err(f.catalog().load::<GreeterClient>("hello@1.0.0").await);
    assert!(e.to_string().contains("the feature 'python'"), "{e}");
}

#[cfg(feature = "python")]
mod python {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use test_plugin_smoke::GreetConfig;

    #[tokio::test]
    async fn loads_a_python_plugin() {
        let f = Fixture::new();
        f.publish(greeter("cat-plain", "1.0.0", "cat_plain", "").path())
            .await;
        f.reads();
        for expected in [1, 0] {
            let client: GreeterClient = f
                .catalog()
                .load_with("cat-plain@1.0.0", greeting("Hej"))
                .await
                .unwrap();
            // `greet` imports a module after the load. Python writes no bytecode,
            // so the package still verifies at the next load.
            assert_eq!(greet(&client), "Hej, Ada!");
            assert_eq!(f.reads(), expected);
        }
        let entry = f.cached("cat_plain.py");
        assert!(!entry[0].with_file_name("__pycache__").exists());
    }

    #[tokio::test]
    async fn a_process_loads_one_version() {
        let f = Fixture::new();
        for version in ["1.0.0", "2.0.0"] {
            f.publish(greeter("cat-versions", version, "cat_versions", version).path())
                .await;
        }
        let load = |plugin: &'static str| {
            let catalog = f.catalog();
            async move {
                catalog
                    .load_with::<GreeterClient>(plugin, greeting("Hej"))
                    .await
            }
        };
        assert_eq!(
            greet(&load("cat-versions@1.0.0").await.unwrap()),
            "Hej, Ada!1.0.0"
        );
        let e = err(load("cat-versions@2.0.0").await);
        assert!(matches!(e, CatalogError::PythonPackageInUse { .. }), "{e}");
        let text = e.to_string();
        for part in ["version 1.0.0", "cat-versions@2.0.0", "restart the process"] {
            assert!(text.contains(part), "{text}");
        }
        // Also when the active version changed.
        f.catalog().activate("cat-versions", "2.0.0").await.unwrap();
        let e = err(load("cat-versions").await);
        assert!(matches!(e, CatalogError::PythonPackageInUse { .. }), "{e}");
        // The first version still loads.
        assert_eq!(
            greet(&load("cat-versions@1.0.0").await.unwrap()),
            "Hej, Ada!1.0.0"
        );

        // A different package with the same entry module.
        f.publish(greeter("other", "7.0.0", "cat_versions", "").path())
            .await;
        let text = err(load("other@7.0.0").await).to_string();
        for part in ["cat-versions@1.0.0", "other@7.0.0", "restart the process"] {
            assert!(text.contains(part), "{text}");
        }
    }

    /// The new version gives its entry module a new name, and both import a
    /// module `helper`: Python would give it the old one.
    #[tokio::test]
    async fn a_new_entry_module_does_not_hide_a_second_version() {
        let f = Fixture::new();
        for (version, module) in [("1.0.0", "cat_renamed_a"), ("2.0.0", "cat_renamed_b")] {
            let dir = greeter("renamed", version, module, "");
            f.publish(dir.path()).await;
        }
        let load = |plugin: &'static str| {
            let catalog = f.catalog();
            async move { catalog.load_with(plugin, greeting("Hej")).await }
        };
        let _: GreeterClient = load("renamed@1.0.0").await.unwrap();
        let e = err::<GreeterClient>(load("renamed@2.0.0").await);
        assert!(matches!(e, CatalogError::PythonPackageInUse { .. }), "{e}");
    }

    /// A load that fails can leave modules of the package in Python.
    #[tokio::test]
    async fn a_failed_load_also_counts() {
        let f = Fixture::new();
        let bad = greeter("failing", "1.0.0", "cat_failing_a", "");
        let file = bad.path().join("cat_failing_a.py");
        std::fs::write(file, "import cat_failing_a_later\nraise RuntimeError('no')").unwrap();
        f.publish(bad.path()).await;
        f.publish(greeter("failing", "2.0.0", "cat_failing_b", "").path())
            .await;
        let load = |plugin: &'static str| {
            let catalog = f.catalog();
            async move { catalog.load_with(plugin, greeting("Hej")).await }
        };
        let e = err::<GreeterClient>(load("failing@1.0.0").await);
        assert!(matches!(e, CatalogError::Load(_)), "{e}");
        let e = err::<GreeterClient>(load("failing@2.0.0").await);
        assert!(matches!(e, CatalogError::PythonPackageInUse { .. }), "{e}");
        assert!(e.to_string().contains("restart the process"), "{e}");
    }

    /// The index can name a different archive of the same signed files.
    #[tokio::test]
    async fn a_repacked_archive_is_the_same_package() {
        let f = Fixture::new();
        let dir = greeter("repacked", "1.0.0", "cat_repacked", "");
        f.publish(dir.path()).await;
        let load = || async {
            let catalog = f.catalog();
            let client = catalog.load_with("repacked@1.0.0", greeting("Hej")).await;
            greet(&client.unwrap())
        };
        assert_eq!(load().await, "Hej, Ada!");
        let (ns, name) = (Name::new("ns").unwrap(), Name::new("repacked").unwrap());
        let version = Name::new("1.0.0").unwrap();
        let mut entry = f.index().resolve(&ns, &name, Some(&version)).await.unwrap();
        let bytes = f.blobs().get(&entry.archive.digest).await.unwrap();
        // More data after the end of the bzip2 stream is not read.
        let other: bytes::Bytes = [&bytes[..], b"more"].concat().into();
        entry.archive = BlobRef::of(&other);
        f.blobs().put(&entry.archive.digest, other).await.unwrap();
        f.overwrite(&entry).await;
        assert_eq!(load().await, "Hej, Ada!");
    }

    #[tokio::test]
    async fn a_module_that_was_loaded_without_the_catalog_is_found() {
        let search = tempfile::TempDir::new().unwrap();
        let dir = greeter("direct", "3.0.0", "cat_direct", "");
        std::fs::rename(dir.path(), search.path().join("direct")).unwrap();
        let host = fidius_host::PluginHost::builder()
            .search_path(search.path())
            .build()
            .unwrap();
        let config = GreetConfig {
            greeting: "Hej".into(),
        };
        let interface = GreeterClient::interface();
        host.load_python_configured("direct", interface.python(), &config)
            .unwrap();
        let f = Fixture::new();
        f.publish(greeter("cat-direct", "1.0.0", "cat_direct", "").path())
            .await;
        let e = err(f
            .catalog()
            .load_with::<GreeterClient>("cat-direct@1.0.0", greeting("Hej"))
            .await);
        assert!(matches!(e, CatalogError::PythonModuleInUse { .. }), "{e}");
        assert!(e.to_string().contains("direct@3.0.0"), "{e}");
    }

    #[tokio::test]
    async fn a_changed_python_file_never_runs() {
        let f = Fixture::new();
        f.publish(greeter("cat-changed", "1.0.0", "cat_changed", "").path())
            .await;
        // Fill the cache with no load, so that nothing holds the entry.
        let e = err(f
            .catalog()
            .load::<BytePipeClient>("cat-changed@1.0.0")
            .await);
        assert!(matches!(e, CatalogError::Load(_)), "{e}");
        f.reads();
        let file = f.cached("cat_changed.py").remove(0);
        // Python has the module of the first try. Take it out, as a new process
        // starts without it.
        pyo3::Python::attach(|py| {
            use pyo3::types::PyAnyMethods;
            let modules = py.import("sys").unwrap().getattr("modules").unwrap();
            modules.del_item("cat_changed").unwrap();
        });
        let marker = f.tmp.path().join("ran");
        std::fs::write(&file, format!("open({marker:?}, 'w').close()")).unwrap();
        std::fs::write(file.with_file_name("added.py"), "").unwrap();
        let client: GreeterClient = f
            .catalog()
            .load_with("cat-changed@1.0.0", greeting("Hej"))
            .await
            .unwrap();
        assert_eq!(greet(&client), "Hej, Ada!");
        assert_eq!(f.reads(), 1, "fetched again");
        assert!(!marker.exists(), "the changed file ran");
    }

    /// One async thread. While the plugin loads, a different task goes on.
    #[tokio::test]
    async fn a_load_does_not_block_the_async_threads() {
        let f = Fixture::new();
        let dir = greeter("cat-slow", "1.0.0", "cat_slow", "");
        let file = dir.path().join("cat_slow.py");
        let code = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("import time\ntime.sleep(0.5)\n{code}")).unwrap();
        f.publish(dir.path()).await;
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticker = tokio::spawn({
            let ticks = ticks.clone();
            async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    ticks.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        let _: GreeterClient = f
            .catalog()
            .load_with("cat-slow@1.0.0", greeting("Hej"))
            .await
            .unwrap();
        ticker.abort();
        let ticks = ticks.load(Ordering::SeqCst);
        assert!(ticks >= 5, "{ticks} ticks in half a second");
    }
}

// The macros check a feature `host` that this crate does not have, and the test
// calls the methods of the interfaces by index.
#[cfg(feature = "wasm")]
#[allow(unexpected_cfgs, dead_code, clippy::wrong_self_convention)]
mod wasm {
    use super::*;
    use fidius_host::{EgressDenied, EgressPolicy, HostFunctions, LoadOptions, PluginHost};
    use std::sync::Mutex;

    macro_rules! client {
        ($client:ident, $module:ident, $layout:ident, $python:ident, $wasm:ident) => {
            struct $client(PluginHandle);
            impl TypedClient for $client {
                fn interface() -> PluginInterface {
                    PluginInterface::new(&$module::$layout, &$module::$python, &$module::$wasm)
                }
                fn from_handle(handle: PluginHandle) -> Result<Self, LoadError> {
                    Ok(Self(handle))
                }
            }
        };
    }

    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait ConfiguredFs: Send + Sync {
        fn read_file(&self, path: String) -> String;
    }
    client!(
        FsClient,
        __fidius_ConfiguredFs,
        ConfiguredFs_LAYOUT,
        ConfiguredFs_PYTHON_DESCRIPTOR,
        ConfiguredFs_WASM_DESCRIPTOR
    );

    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait Hooked: Send + Sync {
        fn from_configure(&self) -> String;
    }
    client!(
        HookedClient,
        __fidius_Hooked,
        Hooked_LAYOUT,
        Hooked_PYTHON_DESCRIPTOR,
        Hooked_WASM_DESCRIPTOR
    );

    #[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
    pub trait Fetcher: Send + Sync {
        fn fetch(&self, url: String) -> String;
        fn fetch_timeout(&self, url: String) -> String;
    }
    client!(
        FetcherClient,
        __fidius_Fetcher,
        Fetcher_LAYOUT,
        Fetcher_PYTHON_DESCRIPTOR,
        Fetcher_WASM_DESCRIPTOR
    );

    #[fidius_macro::host_interface(version = 1, crate = "fidius_core")]
    pub trait ValueHost: Send + Sync {
        fn get_value(&self, key: String) -> String;
    }

    /// On one async thread too: the calls into WASM block.
    #[tokio::test]
    async fn loads_a_wasm_plugin() {
        let f = Fixture::new();
        f.publish(wasm_package("macro-configured", &[]).path())
            .await;
        f.reads();
        for expected in [1, 0] {
            let client: GreeterClient = f
                .catalog()
                .load_with("hello@1.0.0", greeting("Hej"))
                .await
                .unwrap();
            let text = tokio::task::spawn_blocking(move || greet(&client))
                .await
                .unwrap();
            assert_eq!(text, "Hej, Ada!");
            assert_eq!(f.reads(), expected);
        }
        let e = err(f.catalog().load::<BytePipeClient>("hello@1.0.0").await);
        assert!(matches!(e, CatalogError::Load(_)), "{e}");
    }

    /// The `.cwasm` in the package is a good one, of a different plugin. A load
    /// that uses it fails, because its interface is wrong.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_precompiled_component_is_not_used() {
        let dir = wasm_package("macro-configured", &[]);
        let other = component("configured-hostcall");
        let native = fidius_host::executor::wasm::precompile_component(&other).unwrap();
        std::fs::write(dir.path().join("plugin.cwasm"), native).unwrap();
        let interface = GreeterClient::interface();
        let direct = PluginHost::builder().build().unwrap().load_path(
            dir.path(),
            None,
            &interface,
            greeting("x"),
        );
        assert!(direct.is_err(), "the host uses it");

        let f = Fixture::new();
        f.publish(dir.path()).await;
        let client: GreeterClient = f
            .catalog()
            .load_with("hello@1.0.0", greeting("Hej"))
            .await
            .unwrap();
        assert_eq!(greet(&client), "Hej, Ada!");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn grants_reach_the_plugin() {
        #[derive(serde::Serialize)]
        struct Suffix {
            suffix: &'static str,
        }
        let f = Fixture::new();
        f.publish(wasm_package("macro-configured-fs", &[]).path())
            .await;
        let data = tempfile::TempDir::new().unwrap();
        let file = data.path().join("seed.txt");
        std::fs::write(&file, "body").unwrap();
        let file = (file.display().to_string(),);
        for (grants, expected) in [
            (vec![], "!"),
            (vec![format!("fs:ro:{}", data.path().display())], "body!"),
        ] {
            let options = LoadOptions::new()
                .config(&Suffix { suffix: "!" })
                .grants(grants);
            let client: FsClient = f.catalog().load_with("hello@1.0.0", options).await.unwrap();
            let text: String = client.0.call_method(0, &file).unwrap();
            assert_eq!(text, expected);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn host_functions_reach_the_plugin() {
        struct Values;
        impl ValueHost for Values {
            fn get_value(&self, key: String) -> String {
                format!("value-of-{key}")
            }
        }
        let table = __fidius_host_ValueHost::__fidius_build_host_table(Arc::new(Values));
        // SAFETY: the generated table lives for the process.
        let functions = unsafe { HostFunctions::from_table(table) };
        let f = Fixture::new();
        f.publish(wasm_package("configured-hostcall", &[]).path())
            .await;
        let options = LoadOptions::new().config(&"key").bind(functions);
        let client: HookedClient = f.catalog().load_with("hello@1.0.0", options).await.unwrap();
        let text: String = client.0.call_method(0, &()).unwrap();
        assert_eq!(text, "value-of-key");
    }

    /// The policy of the options, and the one of the host of the catalog.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_egress_policy_reaches_the_plugin() {
        struct Record(&'static str, Arc<Mutex<Vec<&'static str>>>);
        impl EgressPolicy for Record {
            fn authorize(
                &self,
                _: &mut fidius_host::http_types::request::Parts,
            ) -> Result<(), EgressDenied> {
                self.1.lock().unwrap().push(self.0);
                Err(EgressDenied::new("test"))
            }
        }
        let f = Fixture::new();
        f.publish(wasm_package("macro-fetcher", &["http"]).path())
            .await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = PluginHost::builder()
            .egress(Record("host", seen.clone()))
            .build()
            .unwrap();
        let catalog = f
            .settings()
            .author_keys([author().verifying_key()])
            .host(host)
            .build()
            .unwrap();
        for options in [
            LoadOptions::new(),
            LoadOptions::new().egress(Record("options", seen.clone())),
        ] {
            let client: FetcherClient = catalog.load_with("hello@1.0.0", options).await.unwrap();
            let url = ("http://192.0.2.1/".to_string(),);
            let _ = client.0.call_method::<_, String>(0, &url);
        }
        assert_eq!(*seen.lock().unwrap(), ["host", "options"]);
    }
}
