// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
//! The catalog in the facade (FIDIUS-T-0237).

/// Each type that a host names. The host needs no direct dependency on
/// `fidius-catalog`.
#[cfg(feature = "catalog")]
#[test]
fn catalog_types_are_reexported() {
    use fidius::catalog::*;
    fn assert_exists<T>() {}
    // Open, publish, load, unload.
    assert_exists::<(Catalog, CatalogBuilder, CatalogError)>();
    assert_exists::<(FileIndex, FileBlobStore)>();
    assert_exists::<(NewBuild, FetchedPackage, Publication, Published)>();
    assert_exists::<(CatalogManager, Unloaded)>();
    assert_exists::<(ListFilter, PackageRuntime, Listed, Versioning, Scheme)>();
    assert_exists::<(SigningKey, VerifyingKey)>();
    let _: &str = PLATFORM;
    // Its own backend, signer or manager.
    #[allow(dead_code)]
    fn traits(_: &dyn CatalogIndex, _: &dyn BlobStore, _: &dyn Signer, _: impl PluginManager) {}
    assert_exists::<(Entry, Build, BlobRef, Package, PackageId, Manifest)>();
    assert_exists::<(Name, PluginRef, Digest)>();
}

#[cfg(feature = "catalog-postgres")]
#[test]
fn postgres_types_are_reexported() {
    use fidius::catalog::postgres::{migrate_postgres, PostgresBlobStore, PostgresIndex};
    fn assert_exists<T>() {}
    assert_exists::<(PostgresIndex, PostgresBlobStore)>();
    let _ = migrate_postgres;
}

#[cfg(feature = "catalog-object-store")]
#[test]
fn object_store_types_are_reexported() {
    use fidius::catalog::object::{ObjectBlobStore, ObjectIndex};
    fn assert_exists<T>() {}
    assert_exists::<(ObjectIndex, ObjectBlobStore)>();
}

/// The catalog is off by default, and a host that does not turn it on gets no
/// dependency of it.
#[test]
fn without_its_features_the_catalog_adds_no_dependency() {
    let tree = |features: &str| {
        let output = std::process::Command::new(env!("CARGO"))
            .args(["tree", "-p", "fidius", "--edges", "normal"])
            .args([
                "--prefix",
                "none",
                "--format",
                "{p}",
                "--features",
                features,
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    for features in ["", "host", "host,async,streaming,wasm"] {
        let tree = tree(features);
        assert!(!tree.contains("fidius-catalog "), "{features}:\n{tree}");
    }
    let catalog = tree("catalog");
    assert!(catalog.contains("fidius-catalog "));
    for client in ["diesel ", "object_store "] {
        assert!(!catalog.contains(client), "{client}:\n{catalog}");
    }
    assert!(tree("catalog-postgres").contains("diesel "));
    assert!(tree("catalog-object-store").contains("object_store "));
}
