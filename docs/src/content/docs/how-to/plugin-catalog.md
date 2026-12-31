---
title: "Publish and Load Plugins with the Catalog"
---

<!--
Copyright 2026 Colliery, Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

The catalog keeps plugins from authors in shared storage. A host publishes a
package, chooses the active version, and loads a plugin with one call. The call is
the same for a native, a Python and a WASM plugin.

Read [The Trust Model of the Catalog](../../explanation/catalog-trust/) before you
use it with plugins that you did not write.

The code on this page is from `examples/11_catalog`. Run it:

```sh
cargo run -p fidius-examples --features catalog --example 11_catalog
```

## Turn it on

```toml
fidius = { version = "0.7", features = ["catalog"] }
```

| Feature | Gives |
|---|---|
| `catalog` | The catalog, and storage in local folders |
| `catalog-postgres` | Also storage in Postgres. Needs libpq |
| `catalog-object-store` | Also storage in S3, Google Cloud Storage, Azure and others |

A plugin also needs the feature of its runtime: `wasm`, or `python` of
`fidius-host`. Without it, the load fails, and the error names the feature.

The catalog is async and needs a tokio runtime. It reads and checks files on the
blocking threads of that runtime.

## Open a catalog

```rust
use fidius::catalog::{Catalog, FileBlobStore, FileIndex};

let catalog = Catalog::builder()
    .namespace("acme") // the tenant; one fixed name is fine
    // The storage. For Postgres or an object store, change these two lines.
    .index(FileIndex::new(dir.join("index")))
    .blobs(FileBlobStore::new(dir.join("blobs")))
    .cache(cache) // on each machine, for this user only
    .author_keys([author_key]) // who may sign packages
    .builder_keys([builder_key]) // who may sign compiled libraries
    .build()?;
```

- The index says which versions exist. The blob store has the bytes. They can be
  in different storage.
- Each host has its own cache. On Unix, the catalog makes the folder for this user
  only, and refuses a folder that a different user has or can write to.
- The key files of the CLI have 32 bytes: `VerifyingKey::from_bytes(&bytes)?` for a
  `.public` file, and `SigningKey::from_bytes(&bytes)` for a `.secret` file.
- With no keys, `build` fails. For development, call `.allow_unsigned()`: then each
  person who can write to the storage can run code in your host.
- An archive can unpack to 500 MiB, 10,000 files, and 10 times its own size. To
  change a limit, call `.unpack_options(UnpackOptions { max_decompressed: 2 << 30,
  ..UnpackOptions::default() })`. The limits count for a publish, a fetch, a build,
  and the first load of a Python or WASM package. The error has the limit.
- To give an egress policy, TLS roots or worker settings to each load, make a
  `PluginHost` with them and call `.host(plugin_host)`. Its `trusted_keys` and
  `require_signature` have no effect here: the keys of the catalog count.

## Publish a package

```rust
// The type of your `[metadata]`: a package that does not match is refused.
#[derive(serde::Deserialize)]
struct Metadata {
    #[allow(dead_code)]
    category: String,
}

catalog
    .publish_folder::<Metadata>(package, Some(author))
    .await?;
```

`publish_folder` copies the folder, adds the Python dependencies, signs and packs.
It does not change your folder, and leaves out each folder `target` and `.git`. Remove
links and other `*.sig` files first: a signature cannot cover them.

For a Python package with a `requirements.txt` and no `vendor/`, it runs
`pip install`. Give each requirement an exact version. If not, a second publish can
have other files, and fail.

If the author signs and packs with the CLI (`fidius package sign`,
`fidius package pack`), publish the file with `publish_archive`. For Python, the
author must fill `vendor/` before the sign.

A published version does not change. The same content again succeeds and does
nothing. Other content for the same version fails. A version that you remove stays
used: nobody can publish it again.

A new version is not active. `catalog.activate("text-tools", "1.0.0")` makes it the one
that `load` gives.

## Compile a Rust plugin

The author publishes **source**. A **builder** compiles it. The version then has the
package and one library for each platform. A host only loads the library: it never
compiles, and needs no Rust. Python and WASM packages do not need this step.

```rust
catalog.build("text-tools", version, Some(builder)).await?;
```

The builder can be the author, a CI job or a build service. It needs cargo, and its key
must be in the `builder_keys` of the hosts. `build` does these steps:

1. It fetches the source and verifies the signature of the author.
2. It runs `cargo build --release`. With a `Cargo.lock` in the package, it uses
   exactly those versions.
3. It loads the library once, as a check.
4. It signs the library and adds it to the version.

**A build runs code of the author** and of each dependency. Do not run it on a
production host: use a CI job or a container. That code can read a key that is in the
process. To keep the key away from it, give `build` a `Signer` for a key service.

- You can add a build to a version that is already published. When the version has a
  build for this platform, `build` does nothing.
- The library is for the platform and the fidius version of the builder. For a
  different platform, run the builder there.
- Before the first build, a load fails and says which builds the version has.
- To compile in your own way, use `fetch` and `add_build`.

## Use it on different machines

The author, the builder and the hosts can be different machines. They share only the
storage:

| | On each machine | Shared |
|---|---|---|
| The index and the blob store | | Yes |
| The namespace and the public keys | The same values in the settings | |
| The private keys | Only on the machine that signs | |
| The cache | Its own folder. Do not share it between machines | |

- Use Postgres or an object store. Local folders are for one machine. They work on a
  shared drive only if it supports file locks.
- Machines can have different platforms. Each host takes the library for its own.
- A change is one step in the storage: each machine sees all of it or nothing. The next
  `load` sees it. A plugin that is loaded stays as it is.

## Load a plugin

```rust
use fidius::LoadOptions;

// The macro makes `TextFilterClient` from your interface. The name is
// `package::Plugin`; a package with one plugin needs only `package`.
let shout: TextFilterClient = catalog.load("text-tools::Shout").await?;
let loud = shout.apply(&"hello".to_string())?;

// With a config. `LoadOptions` also has WASM grants, an egress policy and
// host functions.
let config = PrefixConfig {
    prefix: "> ".into(),
};
let prefix: TextFilterClient = catalog
    .load_with("text-tools::Prefix", LoadOptions::new().config(&config))
    .await?;
let quoted = prefix.apply(&"hello".to_string())?;
```

The name is `package@version::Plugin`:

| Name | Loads |
|---|---|
| `blur` | The active version. The package must have one plugin |
| `blur::BoxBlur` | One plugin of several, in the active version |
| `blur@1.2.0::BoxBlur` | A fixed version |

The first load fetches the plugin to the cache. Each load reads the index, and verifies
the files in the cache again.

- **WASM**: a load gives each capability that the author asked for. Name the ones that
  you allow: `LoadOptions::new().grants(["http"])`, or `grants([] as [&str; 0])` for
  none.
- **WASM**: the first load in a process compiles the component. A later load, also with
  other options, makes a new instance from it. The catalog does not use a precompiled
  `.cwasm`, because the sandbox does not hold it.
- **Python**: a process can load one version of a package. To load a different one,
  restart the process. The error names both versions.

## Load a library in a different process

One process can fetch and verify a Rust plugin, and a different one, for example a
worker with no network, can load it:

```rust
let library = catalog.verified_library("text-tools", "1.0.0").await?;
let worker = start_worker(library.path())?;
worker.wait_until_loaded()?;
drop(library);
```

`verified_library` makes each check of `load` that is about the bytes, and does not
load the library. A change of the bytes, a wrong signature, or a build of a different
source is an error. The load in the worker still checks the interface.

The check is about the bytes at the time of the call. Nothing checks the file again
when the worker opens it. So:

- **Keep the value** until each worker has the library open. After it drops, a
  `prune_cache` can delete the file.
- **Let nobody change the file** between the call and the open. The catalog keeps other
  users out of the cache. It cannot keep out a process of the same user, or code that
  a loaded native or Python plugin runs. If your plugins must not change each other,
  give each group its own user and its own cache.
- **Call it again** before you start a worker later. Do not store the path as verified.
- Give `.cache(..)` an absolute path when the worker has a different working folder.

`library.library_digest()` is the digest of the file, and `library.source_digest()` the
one of the source that the builder compiled.

## Choose how versions work

```rust
use fidius::catalog::Versioning;

// Whole numbers in place of semver, and each one higher than the last.
catalog
    .set_versioning("nightly", Versioning::increasing().strict())
    .await?;

// The highest version, active or not.
let shout: TextFilterClient = catalog.load_latest("text-tools::Shout").await?;
```

| Rule | Versions | Latest |
|---|---|---|
| `Versioning::semver()`, the default | `1.4.2`, `2.0.0-rc.1` | The highest one that is not a pre-release |
| `Versioning::increasing()` | `42` | The highest number |

The author writes the version in `package.toml`. The rule is for one package, and
each host sees it. You can set it before the first publish.

By default, a lower version can follow a higher one, for example a fix for an old
line. `.strict()` refuses that. Removed versions also count.

`load_latest` does not look at the active version. A new publish loads with no
activation, and `activate` does not roll it back: remove the bad version. If it is
active, activate a different one first. For a Rust
package, it takes the highest version that has a library for this host.

## Load and unload by name

`Catalog::load` gives a new client each time. `CatalogManager` keeps the loaded
plugins and shares them:

```rust
use fidius::catalog::{CatalogManager, PluginManager, Unloaded};

let plugins = CatalogManager::new(catalog);
let first = plugins
    .load::<TextFilterClient>("text-tools::Shout")
    .await?;
// The same client, from any part of the host.
let second = plugins
    .load::<TextFilterClient>("text-tools::Shout")
    .await?;
assert!(std::sync::Arc::ptr_eq(&first, &second));

// The plugin is freed when the last client drops.
let unloaded = plugins.unload("text-tools").await?;
assert_eq!(unloaded, Unloaded::Released);
```

- `load` gives the loaded client, whatever its options were. `load_with` fails when
  the plugin is loaded already. So load each plugin that needs options in one place,
  at the start.
- After an activation, `load` gives a client of the new active version. The old
  version stays loaded until you unload it. For Python it fails: restart the process.
- `unload("blur")` lets go of each loaded version and plugin of the package.
- An unload does not stop a call. A client that you still have works.

| Runtime | After the last client drops |
|---|---|
| Native | The async runtime of the plugin stops, and the library unloads. The drop waits for this, so do it off the async threads. macOS keeps the library in memory |
| WASM | The instance and its memory are freed. The compiled code can stay for a later load |
| Python | The modules stay until the process ends. The unload gives `NeedsRestart` |

`CatalogManager` implements the trait `PluginManager`. Write your code for any
`impl PluginManager`, and give it a simple one in your tests.

## List, activate, remove and prune

| Call | Does |
|---|---|
| `list(&filter)` | Lists the versions. It runs no plugin code. A broken entry is in the list with its reason |
| `activate(package, version)` | Makes a version the active one. Use it for a rollback too |
| `deactivate(package)` | Leaves no active version |
| `remove(package, version)` | Removes a version that is not active |
| `prune(age)` | Deletes stored bytes that no version uses |
| `prune_cache(age)` | Deletes plugins from the cache of this host that no process uses |

The catalog never deletes bytes on its own. Call `prune(Catalog::PRUNE_AGE)` from a
job. The age keeps the bytes of a publish that is not finished.

**Give each index its own blob store.** `prune` deletes all bytes that its own index
does not use, also those of a different index. One index with several namespaces is
fine. A prune fails while the index has a broken entry: remove that entry.

## Use Postgres

Give the catalog your `deadpool-diesel` 0.7 pool and a schema. Run the migration
before the first use. When there is nothing to do, it changes nothing. `author_key`
and `builder_key` are your keys:

```rust
use fidius::catalog::postgres::{migrate_postgres, PostgresBlobStore, PostgresIndex};

migrate_postgres(&pool, "plugins").await?;
let catalog = Catalog::builder()
    .namespace("acme")
    .index(PostgresIndex::new(pool.clone(), "plugins")?)
    .blobs(PostgresBlobStore::new(pool, "plugins")?)
    .cache("/var/cache/my-host/plugins")
    .author_keys([author_key])
    .builder_keys([builder_key])
    .build()?;
```

The names of the tables start with `fidius_catalog_`. The migration does not touch
your own ones. Postgres keeps at most 1 GB in one value: for larger plugins, use a
different blob store with this index.

## Use an object store

Make the client with the crate `object_store` 0.14, and turn on its feature for
your cloud:

```rust
use std::sync::Arc;

use fidius::catalog::object::{ObjectBlobStore, ObjectIndex};
use object_store::{aws::AmazonS3Builder, ObjectStore};

let store: Arc<dyn ObjectStore> = Arc::new(AmazonS3Builder::from_env().build()?);
let catalog = Catalog::builder()
    .namespace("acme")
    .index(ObjectIndex::new(store.clone(), "plugins"))
    .blobs(ObjectBlobStore::new(store, "plugins"))
    .cache("/var/cache/my-host/plugins")
    .author_keys([author_key])
    .builder_keys([builder_key])
    .build()?;
```

A host that only loads needs the right to read and to list. The index needs a store with
conditional writes. It tests this before its first change. A list reads one object for each package: for a large catalog, use the
Postgres index.

## Write your own backend

Implement `CatalogIndex` or `BlobStore`. Test it with the suite in
`fidius_catalog::testing` (the feature `testing` of `fidius-catalog`).
