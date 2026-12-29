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

//! Compile a published Rust package with one call (FIDIUS-T-0260).

mod support;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use fidius_catalog::{BlobStore, CatalogError, Entry, ListFilter, PLATFORM};
use fidius_core::descriptor::ABI_VERSION;
use support::*;
use test_plugin_smoke::GreeterClient;

/// The unfinished folders in the cache.
fn work_folders(f: &Fixture) -> usize {
    let items = std::fs::read_dir(f.cache()).unwrap();
    let names = items.map(|item| item.unwrap().file_name());
    names
        .filter(|name| name.to_string_lossy().starts_with(".tmp-"))
        .count()
}

fn write(dir: &Path, file: &str, content: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// A Rust package whose crate has this code and these dependencies.
fn source(code: &str, dependencies: &str) -> tempfile::TempDir {
    let dir = package("built", "1.0.0", "rust", "");
    write(
        dir.path(),
        "Cargo.toml",
        &format!(
            "[package]\nname = \"zz-built\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\
             [lib]\ncrate-type = [\"cdylib\"]\n[features]\nhost = []\n\
             [dependencies]\n{dependencies}"
        ),
    );
    write(dir.path(), "src/lib.rs", code);
    dir
}

/// The interface `Greeter` of `test-plugin-smoke`, with no config.
const GREETER_CODE: &str = r#"
use fidius::{plugin_impl, plugin_interface};
#[plugin_interface(version = 1, buffer = PluginAllocated)]
pub trait Greeter: Send + Sync {
    fn greet(&self, name: String) -> String;
}
pub struct Built;
#[plugin_impl(Greeter)]
impl Greeter for Built {
    fn greet(&self, name: String) -> String {
        format!("{}, {name}!", aa_helper::greeting())
    }
}
fidius::fidius_plugin_registry!();
"#;

async fn entry(f: &Fixture) -> Entry {
    let list = f.catalog().list(&ListFilter::default()).await.unwrap();
    list[0].entry.clone().unwrap()
}

/// One async thread: while the package compiles, a different task goes on.
#[tokio::test]
async fn a_build_makes_a_library_that_loads() {
    let f = Fixture::new();
    let fidius = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fidius");
    let dir = source(
        GREETER_CODE,
        &format!("fidius = {{ path = {fidius:?} }}\naa-helper = {{ path = \"helper\" }}\n"),
    );
    // A dependency that also makes a cdylib: it must not be taken.
    write(
        dir.path(),
        "helper/Cargo.toml",
        "[package]\nname = \"aa-helper\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\
         [lib]\ncrate-type = [\"lib\", \"cdylib\"]\n",
    );
    let helper = "pub fn greeting() -> &'static str { \"Hej\" }";
    write(dir.path(), "helper/src/lib.rs", helper);
    let digest = f.publish(dir.path()).await;
    let catalog = f.catalog();
    catalog.activate("built", "1.0.0").await.unwrap();
    let e = err(catalog.load::<GreeterClient>("built").await);
    assert!(matches!(e, CatalogError::NoBuild { .. }), "{e}");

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
    let builder = builder();
    let built = catalog.build("built", "1.0.0", Some(&builder)).await;
    ticker.abort();
    built.unwrap();
    assert!(ticks.load(Ordering::SeqCst) > 20);
    assert_eq!(work_folders(&f), 0, "nothing is left");

    let client: GreeterClient = catalog.load("built").await.unwrap();
    assert_eq!(greet(&client), "Hej, Ada!");
    // A second build has nothing to do, and needs no compile.
    let start = std::time::Instant::now();
    catalog
        .build("built", "1.0.0", Some(&builder))
        .await
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    // The version has the package and the library.
    let entry = entry(&f).await;
    assert_eq!(entry.digest, digest);
    assert_eq!(entry.builds.len(), 1);
    assert!(entry.build(PLATFORM, ABI_VERSION).is_some());
}

#[tokio::test]
async fn a_build_that_fails_adds_nothing() {
    let stale_lock = source("", "");
    write(stale_lock.path(), "Cargo.lock", "version = 4\n");
    for (dir, reason) in [
        (source("fn broken(", ""), "unclosed delimiter"),
        (source("", ""), "fidius_get_registry"),
        (stale_lock, "--locked"),
    ] {
        let f = Fixture::new();
        f.publish(dir.path()).await;
        let builder = builder();
        let build = f.catalog();
        let e = build.build("built", "1.0.0", Some(&builder)).await;
        let e = e.unwrap_err().to_string();
        assert!(e.contains(reason), "{reason}: {e}");
        assert!(entry(&f).await.builds.is_empty());
        assert_eq!(f.blobs().list().await.unwrap().len(), 1, "the package");
        assert_eq!(work_folders(&f), 0, "nothing is left");
    }
}

/// The build script would run before anything else of the package.
#[tokio::test]
async fn source_that_no_author_signed_does_not_run() {
    let f = Fixture::new();
    let dir = source("", "");
    let marker = f.tmp.path().join("ran");
    let script = format!("fn main() {{ std::fs::write({marker:?}, \"\").unwrap(); }}");
    write(dir.path(), "build.rs", &script);
    let anyone = f.settings().allow_unsigned().build().unwrap();
    anyone
        .publish_folder::<Any>(dir.path(), None)
        .await
        .unwrap();
    let builder = builder();
    let e = f.catalog().build("built", "1.0.0", Some(&builder)).await;
    let e = e.unwrap_err();
    assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
    assert!(!marker.exists());
    // With no check, it runs: the marker works.
    anyone.build("built", "1.0.0", None).await.unwrap_err();
    assert!(marker.exists());
}

#[tokio::test]
async fn a_python_package_is_not_compiled() {
    let f = Fixture::new();
    let dir = package(
        "built",
        "1.0.0",
        "python",
        "[python]\nentry_module = \"m\"\n",
    );
    write(dir.path(), "m.py", "");
    f.publish(dir.path()).await;
    let builder = builder();
    let e = f.catalog().build("built", "1.0.0", Some(&builder)).await;
    let e = e.unwrap_err();
    assert!(matches!(e, CatalogError::NoBuilds { .. }), "{e}");
    let e = f.catalog().build("built", "2.0.0", Some(&builder)).await;
    let e = e.unwrap_err();
    assert!(matches!(e, CatalogError::VersionNotFound { .. }), "{e}");
}

/// A `Cargo.toml` around the package would choose its versions and settings.
#[tokio::test]
async fn a_workspace_around_the_package_is_refused() {
    let f = Fixture::new();
    f.publish(source("", "").path()).await;
    std::fs::create_dir_all(f.tmp.path().join("cache")).unwrap();
    let workspace = "[workspace]\nmembers = [\"cache/.tmp*/*\"]\nresolver = \"2\"\n";
    write(f.tmp.path(), "Cargo.toml", workspace);
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(f.cache(), private).unwrap();
    let builder = builder();
    let e = f.catalog().build("built", "1.0.0", Some(&builder)).await;
    let e = e.unwrap_err().to_string();
    assert!(e.contains("a part of the workspace"), "{e}");
}

/// A signer that is missing fails before the compile.
#[tokio::test]
async fn a_build_needs_a_signer() {
    let f = Fixture::new();
    f.publish(source("fn broken(", "").path()).await;
    let e = f.catalog().build("built", "1.0.0", None).await.unwrap_err();
    assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
}
