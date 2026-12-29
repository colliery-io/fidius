// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//! The plugin catalog from end to end, with a Rust plugin and one storage.
//!
//! | Who | Does | Has |
//! |---|---|---|
//! | The author | publishes the signed source | its own key |
//! | The builder | compiles it for one platform, and signs the library | its own key, cargo |
//! | The operator | chooses the active version | |
//! | The host | loads and calls the plugin | the two public keys |
//!
//! Here one process plays all four. In real life they are different machines
//! that share the storage. The plugin is the crate `examples/catalog-plugin`.
//! The example publishes it as 1.0.0 and as 1.1.0, and compiles both, so it
//! takes a while.
//!
//! Run: `cargo run -p fidius-examples --features catalog --example 11_catalog`

use std::error::Error;
use std::path::{Path, PathBuf};

use fidius::catalog::{Catalog, SigningKey, VerifyingKey};

// The interface, the same file the plugin builds from.
include!("../catalog-plugin/src/interface.rs");

type Result<T> = std::result::Result<T, Box<dyn Error>>;

// The code between two markers is in the docs, in "How to: publish and load
// plugins with the catalog". The test `docs_snippets` checks that they are the
// same.

/// `who` has its own cache, as each machine has.
fn open(
    dir: &Path,
    who: &str,
    author_key: VerifyingKey,
    builder_key: VerifyingKey,
) -> Result<Catalog> {
    let cache = dir.join(format!("cache-of-{who}"));
    // docs: begin open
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
    // docs: end open
    Ok(catalog)
}

/// The author: signs the source, and publishes it.
async fn publish(catalog: &Catalog, package: &Path, author: &SigningKey) -> Result<()> {
    // docs: begin publish
    // The type of your `[metadata]`: a package that does not match is refused.
    #[derive(serde::Deserialize)]
    struct Metadata {
        #[allow(dead_code)]
        category: String,
    }

    catalog
        .publish_folder::<Metadata>(package, Some(author))
        .await?;
    // docs: end publish
    Ok(())
}

/// The builder: compiles the source for its own platform, signs the library, and
/// adds it to the version.
async fn build(catalog: &Catalog, version: &str, builder: &SigningKey) -> Result<()> {
    // docs: begin build
    catalog.build("text-tools", version, Some(builder)).await?;
    // docs: end build
    Ok(())
}

/// The host: loads the active version, by name.
async fn load(catalog: &Catalog) -> Result<[String; 2]> {
    // docs: begin load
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
    // docs: end load
    Ok([loud, quoted])
}

/// The host: the highest version, active or not.
async fn load_latest(catalog: &Catalog) -> Result<String> {
    // docs: begin versions
    use fidius::catalog::Versioning;

    // Whole numbers in place of semver, and each one higher than the last.
    catalog
        .set_versioning("nightly", Versioning::increasing().strict())
        .await?;

    // The highest version, active or not.
    let shout: TextFilterClient = catalog.load_latest("text-tools::Shout").await?;
    // docs: end versions
    Ok(shout.apply(&"hello".to_string())?)
}

/// The host: keeps loaded plugins, and unloads them by name.
async fn manage(catalog: Catalog) -> Result<()> {
    // docs: begin manager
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
    // docs: end manager
    Ok(())
}

/// The folder of the author, with this version. In the copy, the dependency on
/// this repository has a full path.
fn package(dir: &Path, version: &str) -> std::io::Result<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let plugin = root.join("catalog-plugin");
    let package = dir.join(format!("text-tools-{version}"));
    std::fs::create_dir_all(package.join("src"))?;
    let crates = root.join("../crates").canonicalize()?;
    for file in [
        "Cargo.toml",
        "package.toml",
        "src/lib.rs",
        "src/interface.rs",
    ] {
        let text = std::fs::read_to_string(plugin.join(file))?
            .replace("version = \"1.0.0\"", &format!("version = \"{version}\""))
            .replace("../../crates", &crates.display().to_string());
        std::fs::write(package.join(file), text)?;
    }
    Ok(package)
}

/// A new key. A real one stays in a file or a key service of its owner.
fn new_key() -> std::io::Result<SigningKey> {
    let mut secret = [0; 32];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut secret)?;
    Ok(SigningKey::from_bytes(&secret))
}

#[tokio::main]
async fn main() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let (author_key, builder_key) = (new_key()?, new_key()?);
    let trusted = (author_key.verifying_key(), builder_key.verifying_key());
    let open = |who| open(dir, who, trusted.0, trusted.1);
    let (author, builder) = (open("author")?, open("builder")?);
    let (operator, host) = (open("operator")?, open("host")?);

    for version in ["1.0.0", "1.1.0"] {
        publish(&author, &package(dir, version)?, &author_key).await?;
        println!("author:   published the source of text-tools {version}");
    }
    operator.activate("text-tools", "1.0.0").await?;
    println!("operator: 1.0.0 is active");
    let too_early = load(&host).await.unwrap_err();
    println!("host:     cannot load yet: {too_early}");

    for version in ["1.0.0", "1.1.0"] {
        build(&builder, version, &builder_key).await?;
        println!("builder:  compiled {version} and added the library");
    }

    let [loud, quoted] = load(&host).await?;
    println!("host:     active version: {loud}, {quoted}");
    assert_eq!(loud, "HELLO (version 1.0.0)");
    assert_eq!(quoted, "> hello");
    let latest = load_latest(&host).await?;
    println!("host:     latest version: {latest}");
    assert_eq!(latest, "HELLO (version 1.1.0)");

    for version in ["1.1.0", "1.0.0"] {
        operator.activate("text-tools", version).await?;
        let [loud, _] = load(&host).await?;
        println!("operator: {version} is active; host: {loud}");
        assert_eq!(loud, format!("HELLO (version {version})"));
    }
    manage(host).await?;
    println!("host:     loaded, shared and unloaded with the plugin manager");
    Ok(())
}
