// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//! The plugin catalog on local folders: an author publishes a package, a
//! builder compiles it, and a host loads the plugin.
//!
//! The plugins are those of `tests/test-plugin-smoke`. The build is a release
//! build with no earlier one to use, so it takes a while. The keys, the store
//! and the cache are new for each run.
//!
//! Run: `cargo run -p fidius-examples --features catalog --example 11_catalog`

use std::error::Error;
use std::path::{Path, PathBuf};

use fidius::catalog::{Catalog, SigningKey, VerifyingKey};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

// The code between two markers is in the docs, in "How to: publish and load
// plugins with the catalog". The test `docs_snippets` checks that they are the
// same.

fn open(dir: &Path, author_key: VerifyingKey, builder_key: VerifyingKey) -> Result<Catalog> {
    // docs: begin open
    use fidius::catalog::{Catalog, FileBlobStore, FileIndex};

    let catalog = Catalog::builder()
        .namespace("acme") // the tenant; one fixed name is fine
        .index(FileIndex::new(dir.join("index")))
        .blobs(FileBlobStore::new(dir.join("blobs")))
        .cache(dir.join("cache")) // on each host, for this user only
        .author_keys([author_key]) // who may sign packages
        .builder_keys([builder_key]) // who may sign compiled libraries
        .build()?;
    // docs: end open
    Ok(catalog)
}

async fn publish(
    catalog: &Catalog,
    package: &Path,
    author: SigningKey,
    builder: SigningKey,
) -> Result<()> {
    // docs: begin publish
    // The type of your `[metadata]`: a package that does not match is refused.
    #[derive(serde::Deserialize)]
    struct Metadata {
        #[allow(dead_code)]
        category: String,
    }

    // The author signs the source, and publishes it.
    catalog
        .publish_folder::<Metadata>(package, Some(&author))
        .await?;

    // A builder compiles it for its own platform, and signs the library. This
    // can be a different machine. Python and WASM packages do not need it.
    catalog.build("smoke", "1.0.0", Some(&builder)).await?;

    // Until this, a load that names no version does not give the new one.
    catalog.activate("smoke", "1.0.0").await?;
    // docs: end publish
    Ok(())
}

async fn load(catalog: &Catalog) -> Result<(i64, String)> {
    // docs: begin load
    use fidius::LoadOptions;
    use test_plugin_smoke::{CalculatorClient, GreetConfig, GreeterClient};

    // The active version. `package@version::Plugin` names a version, and one
    // plugin of a package that has several.
    let calculator: CalculatorClient = catalog.load("smoke::BasicCalculator").await?;
    let sum = calculator.add_direct(&3, &7)?;

    // With a config. `LoadOptions` also has WASM grants, an egress policy and
    // host functions.
    let config = GreetConfig {
        greeting: "Hello".into(),
    };
    let greeter: GreeterClient = catalog
        .load_with(
            "smoke@1.0.0::ConfiguredGreeter",
            LoadOptions::new().config(&config),
        )
        .await?;
    let text = greeter.greet(&"Ada".to_string())?;
    // docs: end load
    Ok((sum, text))
}

async fn manage(catalog: Catalog) -> Result<()> {
    // docs: begin manager
    use fidius::catalog::{CatalogManager, PluginManager, Unloaded};
    use test_plugin_smoke::CalculatorClient;

    let plugins = CatalogManager::new(catalog);
    let first = plugins
        .load::<CalculatorClient>("smoke::BasicCalculator")
        .await?;
    // The same client, from any part of the host.
    let second = plugins
        .load::<CalculatorClient>("smoke::BasicCalculator")
        .await?;
    assert!(std::sync::Arc::ptr_eq(&first, &second));

    // The plugin is freed when the last client drops.
    let unloaded = plugins.unload("smoke::BasicCalculator").await?;
    assert_eq!(unloaded, Unloaded::Released);
    // docs: end manager
    Ok(())
}

async fn versions(catalog: &Catalog) -> Result<()> {
    // docs: begin versions
    use fidius::catalog::Versioning;
    use test_plugin_smoke::CalculatorClient;

    // Whole numbers in place of semver, and each one higher than the last.
    catalog
        .set_versioning("nightly", Versioning::increasing().strict())
        .await?;

    // The highest version, active or not.
    let calculator: CalculatorClient = catalog.load_latest("smoke::BasicCalculator").await?;
    // docs: end versions
    assert_eq!(calculator.add_direct(&3, &7)?, 10);
    Ok(())
}

/// The folder of the author: the crate `tests/test-plugin-smoke`, with a
/// `package.toml`. In the copy, the dependencies in this repository have a full
/// path. A real package takes fidius from crates.io.
fn package(dir: &Path) -> std::io::Result<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let plugin = root.join("tests/test-plugin-smoke");
    let package = dir.join("package");
    std::fs::create_dir_all(package.join("src"))?;
    std::fs::copy(plugin.join("src/lib.rs"), package.join("src/lib.rs"))?;
    let crates = root.join("crates").canonicalize()?;
    let manifest = std::fs::read_to_string(plugin.join("Cargo.toml"))?;
    let manifest = manifest.replace("../../crates", &crates.display().to_string());
    std::fs::write(package.join("Cargo.toml"), manifest)?;
    std::fs::write(
        package.join("package.toml"),
        "[package]\nname = \"smoke\"\nversion = \"1.0.0\"\ninterface = \"calculator\"\n\
         interface_version = 1\n\n[metadata]\ncategory = \"math\"\n",
    )?;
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
    let dir = tempfile::tempdir()?;
    let (author, builder) = (new_key()?, new_key()?);
    let catalog = open(dir.path(), author.verifying_key(), builder.verifying_key())?;
    let package = package(dir.path())?;
    publish(&catalog, &package, author, builder).await?;

    let (sum, text) = load(&catalog).await?;
    println!("3 + 7 = {sum}");
    println!("{text}");
    assert_eq!((sum, text.as_str()), (10, "Hello, Ada!"));
    versions(&catalog).await?;
    manage(catalog).await
}
