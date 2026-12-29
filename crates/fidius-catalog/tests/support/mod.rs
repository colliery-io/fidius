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

//! Packages, plugins and a catalog on local folders, for the tests that load.
//!
//! The interface is `Greeter` of `test-plugin-smoke`. A native, a Python and a
//! WASM plugin have it, and each one takes a config with a greeting.

#![allow(dead_code)] // Each test file uses a part of it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use fidius_catalog::{
    BlobRef, BlobStore, Catalog, CatalogBuilder, CatalogError, CatalogIndex, Digest, Entry,
    FileBlobStore, FileIndex, NewBuild, SigningKey,
};
use fidius_core::descriptor::InterfaceLayout;
use fidius_core::python_descriptor::PythonInterfaceDescriptor;
use fidius_core::wasm_descriptor::WasmInterfaceDescriptor;
use fidius_host::{LoadError, LoadOptions, PluginHandle, PluginInterface, TypedClient};
use fidius_test::dylib_fixture;
use test_plugin_smoke::{GreetConfig, GreeterClient};

pub type Any = serde_json::Value;

pub fn author() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

pub fn builder() -> SigningKey {
    SigningKey::from_bytes(&[2; 32])
}

pub fn greeting(text: &str) -> LoadOptions {
    LoadOptions::new().config(&GreetConfig {
        greeting: text.into(),
    })
}

pub fn greet(client: &GreeterClient) -> String {
    client.greet(&"Ada".to_string()).unwrap()
}

/// Counts the reads of a store.
#[derive(Clone)]
pub struct Counting(FileBlobStore, Arc<AtomicUsize>);

#[async_trait]
impl BlobStore for Counting {
    async fn put(&self, digest: &Digest, bytes: Bytes) -> Result<(), CatalogError> {
        self.0.put(digest, bytes).await
    }
    async fn get(&self, digest: &Digest) -> Result<Bytes, CatalogError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.get(digest).await
    }
    async fn contains(&self, digest: &Digest) -> Result<bool, CatalogError> {
        self.0.contains(digest).await
    }
    async fn delete(&self, digest: &Digest) -> Result<(), CatalogError> {
        self.0.delete(digest).await
    }
    async fn delete_older(&self, digest: &Digest, min_age: Duration) -> Result<bool, CatalogError> {
        self.0.delete_older(digest, min_age).await
    }
    async fn list(&self) -> Result<Vec<BlobRef>, CatalogError> {
        self.0.list().await
    }
}

pub struct Fixture {
    pub tmp: tempfile::TempDir,
    reads: Arc<AtomicUsize>,
}

impl Fixture {
    pub fn new() -> Self {
        Self {
            tmp: tempfile::TempDir::new().unwrap(),
            reads: Arc::default(),
        }
    }

    pub fn index(&self) -> FileIndex {
        FileIndex::new(self.tmp.path().join("index"))
    }

    pub fn blobs(&self) -> FileBlobStore {
        FileBlobStore::new(self.tmp.path().join("blobs"))
    }

    pub fn cache(&self) -> PathBuf {
        self.tmp.path().join("cache")
    }

    pub fn settings(&self) -> CatalogBuilder {
        Catalog::builder()
            .namespace("ns")
            .index(self.index())
            .blobs(Counting(self.blobs(), self.reads.clone()))
            .cache(self.cache())
    }

    /// Trusts the author and the builder.
    pub fn catalog(&self) -> Catalog {
        self.settings()
            .author_keys([author().verifying_key()])
            .builder_keys([builder().verifying_key()])
            .build()
            .unwrap()
    }

    /// The reads since the last call.
    pub fn reads(&self) -> usize {
        self.reads.swap(0, Ordering::SeqCst)
    }

    /// The files in the cache with this name.
    pub fn cached(&self, name: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut dirs = vec![self.cache()];
        while let Some(dir) = dirs.pop() {
            for item in std::fs::read_dir(dir).unwrap() {
                let path = item.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.file_name().unwrap() == name {
                    found.push(path);
                }
            }
        }
        found
    }

    pub async fn publish(&self, dir: &Path) -> Digest {
        let publication = self
            .catalog()
            .publish_folder::<Any>(dir, Some(&author()))
            .await;
        publication.unwrap().digest
    }

    /// Give a package this entry only, past the rules of the index: a person who
    /// can write to the storage can do this.
    pub async fn overwrite(&self, entry: &Entry) {
        let file = self
            .tmp
            .path()
            .join(format!("index/ns/{}.json", entry.id.name));
        std::fs::remove_file(file).unwrap();
        self.index().publish(entry).await.unwrap();
    }

    /// Publish a Rust package with the library of a fixture, and activate it.
    pub async fn publish_native(&self, name: &str, version: &str, library: &Path) {
        let digest = self
            .publish(package(name, version, "rust", "").path())
            .await;
        let build = NewBuild::for_this_platform(std::fs::read(library).unwrap(), digest);
        self.catalog()
            .add_build(name, version, build, Some(&builder()))
            .await
            .unwrap();
        self.catalog().activate(name, version).await.unwrap();
    }
}

pub fn package(name: &str, version: &str, runtime: &str, section: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("package.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\ninterface = \"greeter\"\n\
             interface_version = 1\nruntime = \"{runtime}\"\n[metadata]\n{section}"
        ),
    )
    .unwrap();
    dir
}

/// The library of a test plugin. The smoke library has `ConfiguredGreeter`,
/// `BasicCalculator` and more.
pub fn library(fixture: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    dylib_fixture(dir.join(fixture))
        .build()
        .dylib_path()
        .to_path_buf()
}

pub fn smoke() -> &'static Path {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY.get_or_init(|| library("test-plugin-smoke"))
}

pub fn err<T>(result: Result<T, CatalogError>) -> CatalogError {
    match result {
        Ok(_) => panic!("the load must fail"),
        Err(e) => e,
    }
}

pub const GREETER: &str = "hello::ConfiguredGreeter";

/// A client for the interface of [`one_plugin`]: what a plugin says about
/// itself.
pub struct Raw(pub PluginHandle);

static RAW: OnceLock<PluginInterface> = OnceLock::new();

impl TypedClient for Raw {
    fn interface() -> PluginInterface {
        *RAW.get().unwrap()
    }
    fn from_handle(handle: PluginHandle) -> Result<Self, LoadError> {
        Ok(Self(handle))
    }
}

/// A library with one plugin, and the name of the plugin.
pub fn one_plugin() -> (PathBuf, String) {
    let library = library("test-plugin-contract");
    let info = fidius_host::loader::load_library(&library).unwrap().plugins[0]
        .info
        .clone();
    let (name, hash) = (&*info.interface_name.leak(), info.interface_hash);
    RAW.get_or_init(|| {
        PluginInterface::new(
            Box::leak(Box::new(InterfaceLayout {
                name,
                hash,
                methods: &[],
            })),
            Box::leak(Box::new(PythonInterfaceDescriptor {
                interface_name: name,
                interface_hash: hash,
                methods: &[],
            })),
            Box::leak(Box::new(WasmInterfaceDescriptor {
                interface_name: name,
                interface_export: "",
                interface_hash: hash,
                methods: &[],
            })),
        )
    });
    (library, info.name)
}

/// A Rust package with the source of the smoke plugins, for a real build.
pub fn smoke_source(name: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let smoke = root.join("tests/test-plugin-smoke");
    let dir = package(name, "1.0.0", "rust", "");
    let crates = root.join("crates").canonicalize().unwrap();
    let manifest = std::fs::read_to_string(smoke.join("Cargo.toml")).unwrap();
    let manifest = manifest.replace("../../crates", crates.to_str().unwrap());
    std::fs::write(dir.path().join("Cargo.toml"), manifest).unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::copy(smoke.join("src/lib.rs"), dir.path().join("src/lib.rs")).unwrap();
    dir
}

/// A Python greeter. Each test has its own module: one process has one
/// interpreter.
pub fn greeter(name: &str, version: &str, module: &str, mark: &str) -> tempfile::TempDir {
    let section = format!("[python]\nentry_module = \"{module}\"\n");
    let dir = package(name, version, "python", &section);
    let hash = GreeterClient::interface().hash();
    std::fs::write(
        dir.path().join(format!("{module}.py")),
        format!(
            "__interface_hash__ = {hash}\n\
             class Greeter:\n    \
                 def __init__(self, config):\n        self.greeting = config['greeting']\n    \
                 def greet(self, name):\n        \
                     import {module}_later\n        \
                     return f'{{self.greeting}}, {{name}}!{mark}'\n\
             def __fidius_configure__(config):\n    return Greeter(config)\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.path().join(format!("{module}_later.py")), "").unwrap();
    dir
}

pub fn component(fixture: &str) -> Vec<u8> {
    static BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one_at_a_time = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/wasm-fixtures")
        .join(fixture);
    let status = Command::new("cargo")
        .args(["build", "--target", "wasm32-wasip2", "--release"])
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(status.success(), "{fixture} wasm build failed");
    let name = fixture.replace('-', "_");
    std::fs::read(dir.join(format!("target/wasm32-wasip2/release/{name}.wasm"))).unwrap()
}

pub fn wasm_package(fixture: &str, capabilities: &[&str]) -> tempfile::TempDir {
    let section = format!("[wasm]\ncomponent = \"plugin.wasm\"\ncapabilities = {capabilities:?}\n");
    let dir = package("hello", "1.0.0", "wasm", &section);
    std::fs::write(dir.path().join("plugin.wasm"), component(fixture)).unwrap();
    dir
}
