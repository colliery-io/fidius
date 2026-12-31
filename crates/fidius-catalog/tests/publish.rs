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

//! Publish, fetch and add builds (FIDIUS-T-0232), on the file backend.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use fidius_catalog::{
    BlobRef, BlobStore, Build, Catalog, CatalogBuilder, CatalogError, CatalogIndex, Digest, Entry,
    FileBlobStore, FileIndex, ListFilter, Listed, Name, NewBuild, Package, PackageId, Published,
    Signer, SigningKey, UnpackOptions, Versioning,
};
use fidius_core::package::{pack_package, package_digest, PackageError};

const PLATFORM: &str = "aarch64-apple-darwin";

#[derive(serde::Deserialize)]
#[allow(dead_code)]
struct Metadata {
    category: String,
}

/// For a test that does not look at the metadata.
type Any = serde_json::Value;

fn author() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

fn builder() -> SigningKey {
    SigningKey::from_bytes(&[2; 32])
}

struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            tmp: tempfile::TempDir::new().unwrap(),
        }
    }

    fn index(&self) -> FileIndex {
        FileIndex::new(self.tmp.path().join("index"))
    }

    fn blobs(&self) -> FileBlobStore {
        FileBlobStore::new(self.tmp.path().join("blobs"))
    }

    fn settings(&self) -> CatalogBuilder {
        Catalog::builder()
            .namespace("ns")
            .index(self.index())
            .blobs(self.blobs())
            .cache(self.tmp.path().join("cache"))
    }

    /// Trusts the author and the builder.
    fn catalog(&self) -> Catalog {
        self.settings()
            .author_keys([author().verifying_key()])
            .builder_keys([builder().verifying_key()])
            .build()
            .unwrap()
    }

    /// Fail when the store or the index has anything.
    async fn assert_empty(&self) {
        assert!(self.blobs().list().await.unwrap().is_empty(), "bytes");
        assert!(!self.tmp.path().join("index").exists(), "an entry");
    }
}

/// A package folder of the runtime.
fn package(runtime: &str) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    let section = match runtime {
        "python" => "[python]\nentry_module = \"m\"\n",
        "wasm" => "[wasm]\ncomponent = \"m.wasm\"\n",
        _ => "",
    };
    write(
        dir.path(),
        "package.toml",
        &format!(
            "[package]\nname = \"blur\"\nversion = \"1.2.0\"\ninterface = \"i\"\n\
             interface_version = 1\nruntime = \"{runtime}\"\n[metadata]\ncategory = \"image\"\n\
             {section}"
        ),
    );
    write(dir.path(), "src/lib.rs", "code");
    dir
}

fn write(dir: &Path, file: &str, content: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Sign a folder and pack it, as the CLI does.
fn signed_archive(dir: &Path, key: &SigningKey) -> Bytes {
    use ed25519_dalek::Signer as _;
    let signature = key.sign(&package_digest(dir).unwrap());
    std::fs::write(dir.join("package.sig"), signature.to_bytes()).unwrap();
    pack(dir)
}

fn pack(dir: &Path) -> Bytes {
    let out = tempfile::TempDir::new().unwrap();
    let path = out.path().join("p.fid");
    pack_package(dir, Some(&path)).unwrap();
    std::fs::read(path).unwrap().into()
}

fn build(library: &str, source_digest: Digest) -> NewBuild {
    NewBuild {
        library: Bytes::copy_from_slice(library.as_bytes()),
        source_digest,
        platform: PLATFORM.into(),
        abi_version: 600,
    }
}

fn all_files(dir: &Path) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    for item in std::fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            files.extend(all_files(&path));
        }
        files.insert(path);
    }
    files
}

#[tokio::test]
async fn publishes_a_folder_and_fetches_it() {
    let f = Fixture::new();
    let (catalog, dir) = (f.catalog(), package("rust"));
    // What a pack leaves out does not matter, and an old signature is replaced.
    write(dir.path(), "target/debug/lib.so", "binary");
    write(dir.path(), "package.sig", "old");
    std::fs::create_dir(dir.path().join("empty")).unwrap();
    let before = all_files(dir.path());

    let publication = catalog
        .publish_folder::<Metadata>(dir.path(), Some(&author()))
        .await
        .unwrap();
    assert_eq!(publication.published, Published::New);
    assert_eq!(publication.id.to_string(), "blur@1.2.0");
    // The folder of the author is the same.
    assert_eq!(all_files(dir.path()), before);
    assert_eq!(
        std::fs::read(dir.path().join("package.sig")).unwrap(),
        b"old"
    );

    // The version is in the list, and not active.
    let list = catalog.list(&ListFilter::default()).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(!list[0].active);
    let entry = list[0].entry.as_ref().unwrap();
    assert_eq!(entry.digest, publication.digest);

    let dest = f.tmp.path().join("source");
    let fetched = catalog.fetch("blur", "1.2.0", &dest).await.unwrap();
    assert!(fetched.dir.starts_with(&dest));
    assert_eq!(fetched.digest, publication.digest);
    assert_eq!(fetched.manifest.package.name, "blur");
    let source = std::fs::read(fetched.dir.join("src/lib.rs")).unwrap();
    assert_eq!(source, b"code");
    assert!(!fetched.dir.join("target").exists());

    // A second fetch does not touch what the builder did.
    write(&fetched.dir, "target/debug/lib.so", "built");
    let e = catalog.fetch("blur", "1.2.0", &dest).await.unwrap_err();
    assert!(e.to_string().contains("blur-1.2.0"), "{e}");
    assert!(fetched.dir.join("target/debug/lib.so").exists());
    let items = std::fs::read_dir(&dest).unwrap().count();
    assert_eq!(items, 1, "no temporary folder is left");
}

#[tokio::test]
async fn publishes_an_archive_that_its_author_signed() {
    let f = Fixture::new();
    for runtime in ["rust", "python", "wasm"] {
        let dir = package(runtime);
        let toml = std::fs::read_to_string(dir.path().join("package.toml")).unwrap();
        let toml = toml.replace("name = \"blur\"", &format!("name = \"{runtime}-blur\""));
        write(dir.path(), "package.toml", &toml);
        let archive = signed_archive(dir.path(), &author());
        let publication = f.catalog().publish_archive::<Metadata>(archive).await;
        assert_eq!(publication.unwrap().published, Published::New);
    }
}

#[tokio::test]
async fn a_package_that_does_not_verify_stores_nothing() {
    let f = Fixture::new();
    let catalog = f.catalog();
    // A signer that the catalog does not trust, and a builder key.
    for key in [SigningKey::from_bytes(&[9; 32]), builder()] {
        let dir = package("rust");
        let e = catalog.publish_folder::<Any>(dir.path(), Some(&key)).await;
        assert!(matches!(e, Err(CatalogError::SignatureInvalid { .. })));
        let e = catalog.publish_archive::<Any>(signed_archive(dir.path(), &key));
        assert!(matches!(
            e.await,
            Err(CatalogError::SignatureInvalid { .. })
        ));
    }
    // No signature.
    let dir = package("rust");
    let e = catalog.publish_folder::<Any>(dir.path(), None).await;
    assert!(matches!(e, Err(CatalogError::SignatureMissing { .. })));
    // Changed after the signature.
    signed_archive(dir.path(), &author());
    write(dir.path(), "src/lib.rs", "evil");
    let e = catalog.publish_folder::<Any>(dir.path(), None).await;
    assert!(matches!(e, Err(CatalogError::SignatureInvalid { .. })));
    f.assert_empty().await;

    // With the opt-out, a package with no signature passes.
    let unsigned = f.settings().allow_unsigned().build().unwrap();
    let dir = package("rust");
    unsigned
        .publish_folder::<Any>(dir.path(), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_signer_that_fails_stores_nothing() {
    struct Broken;
    #[async_trait]
    impl Signer for Broken {
        async fn sign_message(
            &self,
            _: &[u8],
        ) -> Result<[u8; 64], Box<dyn std::error::Error + Send + Sync>> {
            Err("the key service is down".into())
        }
    }
    let f = Fixture::new();
    let dir = package("rust");
    let e = f
        .catalog()
        .publish_folder::<Any>(dir.path(), Some(&Broken))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("the key service is down"), "{e}");
    f.assert_empty().await;
}

#[tokio::test]
async fn a_wrong_manifest_stores_nothing() {
    #[derive(serde::Deserialize, Debug)]
    #[allow(dead_code)]
    struct Other {
        rank: u32,
    }
    let f = Fixture::new();
    let catalog = f.catalog();
    let dir = package("rust");
    // The metadata of a different host.
    let archive = signed_archive(dir.path(), &author());
    let e = catalog.publish_archive::<Other>(archive).await.unwrap_err();
    assert!(e.to_string().contains("rank"), "{e}");
    let e = catalog
        .publish_folder::<Other>(dir.path(), Some(&author()))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("rank"), "{e}");

    let good = std::fs::read_to_string(dir.path().join("package.toml")).unwrap();
    for (from, to, reason) in [
        ("name = \"blur\"", "name = \"a::b\"", "invalid name"),
        ("name = \"blur\"", "name = \"a@b\"", "invalid name"),
        ("version = \"1.2.0\"", "version = \"1 2\"", "invalid name"),
        ("runtime = \"rust\"", "runtime = \"java\"", "java"),
        ("runtime = \"rust\"", "runtime = \"python\"", "python"),
        ("[metadata]", "[other]", "metadata"),
    ] {
        write(dir.path(), "package.toml", &good.replace(from, to));
        let e = catalog
            .publish_folder::<Any>(dir.path(), Some(&author()))
            .await
            .unwrap_err();
        assert!(e.to_string().contains(reason), "{to}: {e}");
    }
    f.assert_empty().await;
}

/// An archive that no `pack` makes.
fn archive_with(entries: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Bytes {
    let mut tar = tar::Builder::new(Vec::new());
    entries(&mut tar);
    let tar = tar.into_inner().unwrap();
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    std::io::Write::write_all(&mut encoder, &tar).unwrap();
    encoder.finish().unwrap().into()
}

fn header(size: u64, kind: tar::EntryType) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_size(size);
    header.set_mode(0o644);
    header.set_entry_type(kind);
    header
}

#[tokio::test]
async fn a_refused_archive_stores_nothing() {
    let f = Fixture::new();
    let traversal = archive_with(|tar| {
        let mut header = header(4, tar::EntryType::Regular);
        header.as_old_mut().name[..9].copy_from_slice(b"../escape");
        header.set_cksum();
        tar.append(&header, &b"evil"[..]).unwrap();
    });
    let link = archive_with(|tar| {
        let mut header = header(0, tar::EntryType::Symlink);
        tar.append_link(&mut header, "p/link", "/etc/passwd")
            .unwrap();
    });
    let bomb = archive_with(|tar| {
        let zeros = vec![0; 4 << 20];
        let mut header = header(zeros.len() as u64, tar::EntryType::Regular);
        tar.append_data(&mut header, "p/zeros", &zeros[..]).unwrap();
    });
    for (archive, what) in [
        (traversal, "traversal"),
        (link, "link"),
        (bomb, "bomb"),
        (Bytes::from_static(b"not an archive"), "noise"),
        (Bytes::new(), "nothing"),
    ] {
        let e = f.catalog().publish_archive::<Any>(archive).await;
        match e.unwrap_err() {
            CatalogError::Package(e) => assert!(
                match what {
                    "traversal" => matches!(e, PackageError::PathTraversal { .. }),
                    "link" => matches!(e, PackageError::SymlinkRejected { .. }),
                    "bomb" => matches!(e, PackageError::SizeLimitExceeded { .. }),
                    _ => true,
                },
                "{what}: {e}"
            ),
            e => panic!("{what}: {e}"),
        }
    }
    f.assert_empty().await;
}

#[tokio::test]
async fn the_unpack_limits_of_the_host_count() {
    let f = Fixture::new();
    let limited = |options| {
        let settings = f.settings().author_keys([author().verifying_key()]);
        settings.unpack_options(options).build().unwrap()
    };
    let defaults = UnpackOptions::default;
    let size = limited(UnpackOptions {
        max_decompressed: 100,
        ..defaults()
    });
    // The package has three files, with its signature.
    let entries = |max_entries| {
        limited(UnpackOptions {
            max_entries,
            ..defaults()
        })
    };
    let dir = package("rust");
    let archive = signed_archive(dir.path(), &author());
    let two = entries(2);
    for (catalog, limit) in [(&size, "limit of 100 bytes"), (&two, "more than 2 entries")] {
        let e = catalog.publish_archive::<Any>(archive.clone()).await;
        let e = e.unwrap_err().to_string();
        assert!(e.contains(limit), "{e}");
        let e = catalog.publish_folder::<Any>(dir.path(), None).await;
        let e = e.unwrap_err().to_string();
        assert!(e.contains(limit), "{e}");
    }
    f.assert_empty().await;

    entries(3).publish_archive::<Any>(archive).await.unwrap();
    let dest = f.tmp.path().join("source");
    for (catalog, limit) in [(&size, "limit of 100 bytes"), (&two, "more than 2 entries")] {
        let e = catalog.fetch("blur", "1.2.0", &dest).await.unwrap_err();
        assert!(e.to_string().contains(limit), "{e}");
        assert!(all_files(&dest).is_empty(), "no source is left");
    }
    entries(3).fetch("blur", "1.2.0", &dest).await.unwrap();
}

/// A host can also raise a limit.
#[tokio::test]
async fn a_package_above_the_default_limits_needs_other_ones() {
    let f = Fixture::new();
    let dir = package("rust");
    write(dir.path(), "zeros", &"0".repeat(1 << 20));
    let archive = signed_archive(dir.path(), &author());
    let e = f.catalog().publish_archive::<Any>(archive.clone()).await;
    let e = e.unwrap_err();
    assert!(
        matches!(
            e,
            CatalogError::Package(PackageError::SizeLimitExceeded { .. })
        ),
        "{e}"
    );
    let settings = f.settings().author_keys([author().verifying_key()]);
    let raised = settings.unpack_options(UnpackOptions {
        max_ratio: 0,
        ..UnpackOptions::default()
    });
    raised
        .build()
        .unwrap()
        .publish_archive::<Any>(archive)
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_with_a_link_or_a_signature_file_is_refused() {
    let f = Fixture::new();
    let dir = package("rust");
    std::os::unix::fs::symlink("/etc/passwd", dir.path().join("src/link")).unwrap();
    let e = f
        .catalog()
        .publish_folder::<Any>(dir.path(), Some(&author()))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("src/link"), "{e}");
    let dir = package("rust");
    write(dir.path(), "src/data.sig", "x");
    let e = f
        .catalog()
        .publish_folder::<Any>(dir.path(), Some(&author()))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("src/data.sig"), "{e}");
    f.assert_empty().await;
}

#[tokio::test]
async fn a_version_does_not_change() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let dir = package("rust");
    let author = author();
    let publish = || catalog.publish_folder::<Any>(dir.path(), Some(&author as &dyn Signer));
    let first = publish().await.unwrap();
    // New times in the archive: the same files are the same version.
    std::thread::sleep(Duration::from_millis(1100));
    write(dir.path(), "src/lib.rs", "code");
    let again = publish().await.unwrap();
    assert_eq!(again.published, Published::Existing);
    assert_eq!(again.digest, first.digest);
    // One archive, not two.
    assert_eq!(f.blobs().list().await.unwrap().len(), 1);

    write(dir.path(), "src/lib.rs", "changed");
    let e = publish().await.unwrap_err();
    assert!(matches!(e, CatalogError::VersionExists { .. }), "{e}");
    assert_eq!(f.blobs().list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn adds_builds_to_a_published_version() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let dir = package("rust");
    let digest = catalog
        .publish_folder::<Any>(dir.path(), Some(&author()))
        .await
        .unwrap()
        .digest;
    let builder = builder();
    let add = |new| catalog.add_build("blur", "1.2.0", new, Some(&builder as &dyn Signer));
    add(build("mac", digest)).await.unwrap();
    add(NewBuild {
        platform: "x86_64-unknown-linux-gnu".into(),
        ..build("linux", digest)
    })
    .await
    .unwrap();
    add(NewBuild {
        abi_version: 700,
        ..build("newer", digest)
    })
    .await
    .unwrap();
    // The same again.
    add(build("mac", digest)).await.unwrap();

    let stored = f.blobs().list().await.unwrap().len();
    assert_eq!(
        stored,
        1 + 3 * 3,
        "one archive, and three blobs for each build"
    );
    let e = add(build("different", digest)).await.unwrap_err();
    assert!(matches!(e, CatalogError::BuildExists { .. }), "{e}");
    assert_eq!(f.blobs().list().await.unwrap().len(), stored);

    let list = catalog.list(&ListFilter::default()).await.unwrap();
    let entry = list[0].entry.as_ref().unwrap();
    assert_eq!(entry.digest, digest, "the package is the same");
    assert_eq!(entry.builds.len(), 3);
    let mac = entry.build(PLATFORM, 600).unwrap();
    assert_eq!(f.blobs().get(&mac.library.digest).await.unwrap(), "mac");
    let json = f.blobs().get(&mac.statement.digest).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(json["source_digest"], digest.to_string());
    assert_eq!(json["platform"], PLATFORM);
    // A publish of the package keeps them.
    catalog
        .publish_folder::<Any>(dir.path(), Some(&author()))
        .await
        .unwrap();
    let list = catalog.list(&ListFilter::default()).await.unwrap();
    assert_eq!(list[0].entry.as_ref().unwrap().builds.len(), 3);
}

#[tokio::test]
async fn a_wrong_build_stores_nothing() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let dir = package("rust");
    let digest = catalog
        .publish_folder::<Any>(dir.path(), Some(&author()))
        .await
        .unwrap()
        .digest;
    let good = || build("library", digest);
    let builder: &dyn Signer = &builder();
    let e = catalog
        .add_build(
            "blur",
            "1.2.0",
            build("x", Digest::of(b"other")),
            Some(builder),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &e,
            CatalogError::Mismatch {
                field: "source digest",
                ..
            }
        ),
        "{e}"
    );
    // The key of an author, and no key.
    let e = catalog
        .add_build("blur", "1.2.0", good(), Some(&author()))
        .await;
    assert!(matches!(e, Err(CatalogError::SignatureInvalid { .. })));
    let e = catalog.add_build("blur", "1.2.0", good(), None).await;
    assert!(matches!(e, Err(CatalogError::SignatureMissing { .. })));
    let e = catalog
        .add_build("blur", "9.0.0", good(), Some(builder))
        .await;
    assert!(matches!(e, Err(CatalogError::VersionNotFound { .. })));
    let no_platform = NewBuild {
        platform: String::new(),
        ..good()
    };
    let e = catalog
        .add_build("blur", "1.2.0", no_platform, Some(builder))
        .await;
    assert!(matches!(e, Err(CatalogError::InvalidName { .. })));
    assert_eq!(f.blobs().list().await.unwrap().len(), 1, "the archive only");
}

#[tokio::test]
async fn a_python_or_wasm_package_has_no_builds() {
    for runtime in ["python", "wasm"] {
        let f = Fixture::new();
        let dir = package(runtime);
        let digest = f
            .catalog()
            .publish_folder::<Any>(dir.path(), Some(&author()))
            .await
            .unwrap()
            .digest;
        let e = f
            .catalog()
            .add_build("blur", "1.2.0", build("x", digest), Some(&builder()))
            .await
            .unwrap_err();
        assert!(
            matches!(&e, CatalogError::NoBuilds { runtime: r, .. } if *r == runtime),
            "{e}"
        );
    }
}

/// The index and the store are not trusted: a fetch gives no source that the
/// author did not sign.
#[tokio::test]
async fn a_fetch_refuses_what_the_author_did_not_sign() {
    let f = Fixture::new();
    // A person who can write to the storage has a catalog with no checks.
    let evil = f.settings().allow_unsigned().build().unwrap();
    let dir = package("rust");
    evil.publish_folder::<Any>(dir.path(), None).await.unwrap();
    let dest = f.tmp.path().join("source");
    let e = f.catalog().fetch("blur", "1.2.0", &dest).await.unwrap_err();
    assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
    assert!(all_files(&dest).is_empty(), "no source is left");
}

/// The archive names its folder. A person who can write to the storage must not
/// choose a folder of the builder with it.
#[tokio::test]
async fn a_fetch_does_not_touch_the_folder_that_the_archive_names() {
    let f = Fixture::new();
    let (tmp, dir) = (tempfile::TempDir::new().unwrap(), package("rust"));
    let path = tmp.path().join("evil.fid");
    let file = std::fs::File::create(&path).unwrap();
    let encoder = bzip2::write::BzEncoder::new(file, bzip2::Compression::best());
    let mut tar = tar::Builder::new(encoder);
    tar.append_dir_all("precious", dir.path()).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    let evil = f.settings().allow_unsigned().build().unwrap();
    let archive = std::fs::read(path).unwrap();
    evil.publish_archive::<Any>(archive.into()).await.unwrap();

    let dest = f.tmp.path().join("source");
    write(&dest, "precious/work.rs", "mine");
    f.catalog().fetch("blur", "1.2.0", &dest).await.unwrap_err();
    let fetched = evil.fetch("blur", "1.2.0", &dest).await.unwrap();
    assert_eq!(fetched.dir, dest.join("blur-1.2.0"));
    let mine = std::fs::read(dest.join("precious/work.rs")).unwrap();
    assert_eq!(mine, b"mine");
}

/// The index says that the package is a different one, with a good signature.
#[tokio::test]
async fn a_fetch_refuses_a_package_that_the_index_does_not_name() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let dir = package("rust");
    let author = author();
    let publish = || catalog.publish_folder::<Any>(dir.path(), Some(&author as &dyn Signer));
    let first = publish().await.unwrap().digest;
    let index = f.tmp.path().join("index/ns/blur.json");
    let json = std::fs::read_to_string(&index).unwrap();
    let json = json.replace(&first.to_string(), &Digest::of(b"other").to_string());
    std::fs::write(&index, json).unwrap();
    let dest = f.tmp.path().join("source");
    let e = catalog.fetch("blur", "1.2.0", &dest).await.unwrap_err();
    assert!(matches!(e, CatalogError::Mismatch { .. }), "{e}");
}

/// So a second publish can put back lost bytes.
#[tokio::test]
async fn a_folder_gives_the_same_archive_each_time() {
    let dir = package("rust");
    let archive = || async {
        let f = Fixture::new();
        let author = author();
        let publish = f.catalog();
        let publish = publish.publish_folder::<Any>(dir.path(), Some(&author));
        publish.await.unwrap();
        f.blobs().list().await.unwrap()[0].digest
    };
    let first = archive().await;
    let file = std::fs::File::open(dir.path().join("src/lib.rs")).unwrap();
    file.set_modified(std::time::UNIX_EPOCH).unwrap();
    // The archive has whole seconds.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(archive().await, first);
}

/// The bytes of a version that is there are lost. The same archive puts them
/// back, and a different archive cannot: it must not say that all is well.
#[tokio::test]
async fn a_second_publish_repairs_lost_bytes_or_fails() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let dir = package("rust");
    let archive = signed_archive(dir.path(), &author());
    let publish = |archive: &Bytes| catalog.publish_archive::<Any>(archive.clone());
    publish(&archive).await.unwrap();
    let digest = Digest::of(&archive);
    f.blobs().delete(&digest).await.unwrap();
    let again = publish(&archive).await.unwrap();
    assert_eq!(again.published, Published::Existing);
    assert_eq!(f.blobs().get(&digest).await.unwrap(), archive);

    // The same files with a different time.
    let file = std::fs::File::open(dir.path().join("src/lib.rs")).unwrap();
    file.set_modified(std::time::UNIX_EPOCH).unwrap();
    let other = pack(dir.path());
    assert_ne!(other, archive);
    let again = publish(&other).await.unwrap();
    assert_eq!(again.published, Published::Existing);
    f.blobs().delete(&digest).await.unwrap();
    let e = publish(&other).await.unwrap_err();
    assert!(
        matches!(e, CatalogError::BlobNotFound(lost) if lost == digest),
        "{e}"
    );
}

/// A store and an index that fail or lose bytes at one step.
struct Faulty<T> {
    inner: T,
    /// The index fails each write.
    fails: Arc<AtomicBool>,
    /// The store loses the bytes of this many puts, as a prune at the same time
    /// can.
    loses: Arc<AtomicU32>,
}

#[async_trait]
impl BlobStore for Faulty<FileBlobStore> {
    async fn put(&self, digest: &Digest, bytes: Bytes) -> Result<(), CatalogError> {
        self.inner.put(digest, bytes).await?;
        let lose = self
            .loses
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        if lose.is_ok() {
            self.inner.delete(digest).await?;
        }
        Ok(())
    }
    async fn get(&self, digest: &Digest) -> Result<Bytes, CatalogError> {
        self.inner.get(digest).await
    }
    async fn delete(&self, digest: &Digest) -> Result<(), CatalogError> {
        self.inner.delete(digest).await
    }
    async fn delete_older(&self, digest: &Digest, min_age: Duration) -> Result<bool, CatalogError> {
        self.inner.delete_older(digest, min_age).await
    }
    async fn list(&self) -> Result<Vec<BlobRef>, CatalogError> {
        self.inner.list().await
    }
}

impl Faulty<FileIndex> {
    fn check(&self) -> Result<(), CatalogError> {
        if self.fails.load(Ordering::SeqCst) {
            return Err(CatalogError::storage("write the index", "a test"));
        }
        Ok(())
    }
}

#[async_trait]
impl CatalogIndex for Faulty<FileIndex> {
    async fn publish(&self, entry: &Entry) -> Result<Published, CatalogError> {
        self.check()?;
        self.inner.publish(entry).await
    }
    async fn add_build(&self, id: &PackageId, build: &Build) -> Result<(), CatalogError> {
        self.check()?;
        self.inner.add_build(id, build).await
    }
    async fn list(&self, namespace: &Name) -> Result<Vec<Listed>, CatalogError> {
        self.inner.list(namespace).await
    }
    async fn resolve(
        &self,
        namespace: &Name,
        name: &Name,
        version: Option<&Name>,
    ) -> Result<Entry, CatalogError> {
        self.inner.resolve(namespace, name, version).await
    }
    async fn activate(&self, id: &PackageId) -> Result<(), CatalogError> {
        self.inner.activate(id).await
    }
    async fn deactivate(&self, namespace: &Name, name: &Name) -> Result<(), CatalogError> {
        self.inner.deactivate(namespace, name).await
    }
    async fn remove(&self, id: &PackageId) -> Result<(), CatalogError> {
        self.inner.remove(id).await
    }
    async fn package(&self, namespace: &Name, name: &Name) -> Result<Package, CatalogError> {
        self.inner.package(namespace, name).await
    }
    async fn set_versioning(
        &self,
        namespace: &Name,
        name: &Name,
        versioning: Versioning,
    ) -> Result<(), CatalogError> {
        self.inner.set_versioning(namespace, name, versioning).await
    }
    async fn blobs_in_use(&self) -> Result<BTreeSet<Digest>, CatalogError> {
        self.inner.blobs_in_use().await
    }
}

fn faulty(f: &Fixture) -> (Catalog, Arc<AtomicBool>, Arc<AtomicU32>) {
    let (fails, loses) = (Arc::default(), Arc::default());
    let catalog = Catalog::builder()
        .namespace("ns")
        .index(Faulty {
            inner: f.index(),
            fails: Arc::clone(&fails),
            loses: Arc::clone(&loses),
        })
        .blobs(Faulty {
            inner: f.blobs(),
            fails: Arc::clone(&fails),
            loses: Arc::clone(&loses),
        })
        .cache(f.tmp.path().join("cache"))
        .author_keys([author().verifying_key()])
        .builder_keys([builder().verifying_key()])
        .build()
        .unwrap();
    (catalog, fails, loses)
}

#[tokio::test]
async fn a_version_that_breaks_the_rules_of_the_package_stores_nothing() {
    let f = Fixture::new();
    let catalog = f.catalog();
    let publish = |version: &str| {
        let dir = package("rust");
        let manifest = dir.path().join("package.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text.replace("1.2.0", version)).unwrap();
        let catalog = &catalog;
        async move {
            let author = author();
            catalog
                .publish_folder::<Any>(dir.path(), Some(&author))
                .await
        }
    };
    let e = publish("42").await.unwrap_err();
    assert!(matches!(e, CatalogError::VersionScheme { .. }), "{e}");
    f.assert_empty().await;

    let strict = Versioning::semver().strict();
    catalog.set_versioning("blur", strict).await.unwrap();
    publish("2.0.0").await.unwrap();
    let e = publish("1.9.0").await.unwrap_err();
    assert!(matches!(e, CatalogError::VersionNotHigher { .. }), "{e}");
    assert_eq!(f.blobs().list().await.unwrap().len(), 1);
    // The index knows which versions were removed, so it refuses this one.
    catalog.remove("blur", "2.0.0").await.unwrap();
    let e = publish("2.0.0").await.unwrap_err();
    assert!(matches!(e, CatalogError::VersionRemoved { .. }), "{e}");
}

/// The bytes come first. When the index fails after that, there is no entry, and
/// a prune takes the bytes.
#[tokio::test]
async fn a_failure_between_the_bytes_and_the_entry_leaves_no_entry() {
    let f = Fixture::new();
    let (catalog, fails, _) = faulty(&f);
    let dir = package("rust");
    fails.store(true, Ordering::SeqCst);
    let author = author();
    let publish = || catalog.publish_folder::<Any>(dir.path(), Some(&author as &dyn Signer));
    publish().await.unwrap_err();
    assert_eq!(
        f.blobs().list().await.unwrap().len(),
        1,
        "the bytes are there"
    );
    assert!(catalog
        .list(&ListFilter::default())
        .await
        .unwrap()
        .is_empty());

    // Later it works, and the same with a build.
    fails.store(false, Ordering::SeqCst);
    let digest = publish().await.unwrap().digest;
    fails.store(true, Ordering::SeqCst);
    let builder = builder();
    let add = || {
        let new = build("library", digest);
        catalog.add_build("blur", "1.2.0", new, Some(&builder as &dyn Signer))
    };
    add().await.unwrap_err();
    let list = catalog.list(&ListFilter::default()).await.unwrap();
    assert!(list[0].entry.as_ref().unwrap().builds.is_empty());
    assert_eq!(f.blobs().list().await.unwrap().len(), 4);
    assert_eq!(catalog.prune(Duration::ZERO).await.unwrap().len(), 3);
    fails.store(false, Ordering::SeqCst);
    add().await.unwrap();
}

/// A prune can take the bytes just before the index names them, on a store that
/// cannot check and delete in one step.
#[tokio::test]
async fn bytes_that_a_prune_took_are_stored_again() {
    let f = Fixture::new();
    let (catalog, _, loses) = faulty(&f);
    let dir = package("rust");
    loses.store(1, Ordering::SeqCst);
    let digest = catalog
        .publish_folder::<Any>(dir.path(), Some(&author()))
        .await
        .unwrap()
        .digest;
    loses.store(2, Ordering::SeqCst);
    catalog
        .add_build("blur", "1.2.0", build("library", digest), Some(&builder()))
        .await
        .unwrap();
    assert_eq!(loses.load(Ordering::SeqCst), 0);
    for digest in f.index().blobs_in_use().await.unwrap() {
        f.blobs().get(&digest).await.unwrap();
    }
    // A store that always loses them gives an error, and the publish ends.
    loses.store(u32::MAX, Ordering::SeqCst);
    let toml = std::fs::read_to_string(dir.path().join("package.toml")).unwrap();
    write(dir.path(), "package.toml", &toml.replace("1.2.0", "1.3.0"));
    let e = catalog
        .publish_folder::<Any>(dir.path(), Some(&author()))
        .await
        .unwrap_err();
    assert!(matches!(e, CatalogError::BlobNotFound(_)), "{e}");
}
