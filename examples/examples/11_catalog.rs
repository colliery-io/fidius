// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//! The plugin catalog on local folders: an author publishes a package, a
//! builder adds the compiled library, and a host loads the plugin.
//!
//! The plugins are those of `tests/test-plugin-smoke`. The example builds the
//! library with cargo, into `target/example-catalog`. The keys, the store and
//! the cache are new for each run.
//!
//! Run: `cargo run -p fidius-examples --features catalog --example 11_catalog`

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    library: &Path,
    author: SigningKey,
    builder: SigningKey,
) -> Result<()> {
    // docs: begin publish
    use fidius::catalog::NewBuild;

    // The type of your `[metadata]`: a package that does not match is refused.
    #[derive(serde::Deserialize)]
    struct Metadata {
        #[allow(dead_code)]
        category: String,
    }

    let published = catalog
        .publish_folder::<Metadata>(package, Some(&author))
        .await?;

    // A Rust package also needs a library for each platform.
    let build = NewBuild::for_this_platform(std::fs::read(library)?, published.digest);
    catalog
        .add_build("smoke", "1.0.0", build, Some(&builder))
        .await?;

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

/// Build the plugin library with the cargo that runs this example.
fn build_library() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let target = root.join("target/example-catalog");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "--manifest-path"])
        .arg(root.join("tests/test-plugin-smoke/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .expect("run cargo build for tests/test-plugin-smoke");
    assert!(status.success(), "the build of the plugin failed");
    let (prefix, suffix) = (std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    target.join(format!("debug/{prefix}test_plugin_smoke{suffix}"))
}

/// The folder of the author. A real one also has the source of the plugin.
fn package(dir: &Path) -> std::io::Result<PathBuf> {
    let package = dir.join("package");
    std::fs::create_dir(&package)?;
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
    publish(&catalog, &package, &build_library(), author, builder).await?;

    let (sum, text) = load(&catalog).await?;
    println!("3 + 7 = {sum}");
    println!("{text}");
    assert_eq!((sum, text.as_str()), (10, "Hello, Ada!"));
    versions(&catalog).await?;
    manage(catalog).await
}
