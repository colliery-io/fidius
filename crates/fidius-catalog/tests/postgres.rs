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

//! The Postgres backend, against a real Postgres (FIDIUS-T-0235).
//!
//! `FIDIUS_TEST_POSTGRES_URL` gives the database, for example:
//!
//! ```sh
//! docker run -d --rm --name fidius-catalog-test-pg \
//!     --tmpfs /var/lib/postgresql/data -e POSTGRES_PASSWORD=test \
//!     -p 127.0.0.1:55439:5432 postgres:16
//! export FIDIUS_TEST_POSTGRES_URL=postgres://postgres:test@127.0.0.1:55439/postgres
//! ```
//!
//! Each test makes schemas of its own, and leaves them. Do not use the database
//! of a live host.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use deadpool_diesel::postgres::{Manager, Pool, Runtime};
use diesel::connection::SimpleConnection;
use diesel::prelude::*;
use diesel::sql_types::{BigInt, Text};
use fidius_catalog::postgres::{migrate_postgres, PostgresBlobStore, PostgresIndex};
use fidius_catalog::{
    testing, BlobRef, BlobStore, Catalog, CatalogError, CatalogIndex, Digest, Entry, FileBlobStore,
    ListFilter, Manifest, Name, Published,
};

fn url() -> String {
    std::env::var("FIDIUS_TEST_POSTGRES_URL")
        .expect("set FIDIUS_TEST_POSTGRES_URL: see the top of tests/postgres.rs")
}

fn pool() -> Pool {
    pool_at(url())
}

fn pool_at(url: String) -> Pool {
    let manager = Manager::new(url, Runtime::Tokio1);
    Pool::builder(manager).max_size(8).build().unwrap()
}

/// A schema name that no other test and no other run uses.
fn new_schema() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    // A quote, a space and uppercase: the backend must quote the name.
    format!("Cat\"alog {nanos:x} {count}")
}

fn quoted(schema: &str) -> String {
    format!("\"{}\"", schema.replace('"', "\"\""))
}

async fn migrated() -> (Pool, String) {
    let (pool, schema) = (pool(), new_schema());
    migrate_postgres(&pool, &schema).await.unwrap();
    (pool, schema)
}

async fn execute(pool: &Pool, sql: String) {
    let connection = pool.get().await.unwrap();
    connection
        .interact(move |c| c.batch_execute(&sql))
        .await
        .unwrap()
        .unwrap();
}

/// Rows of one text column.
async fn texts(pool: &Pool, sql: String) -> Vec<String> {
    #[derive(QueryableByName)]
    struct Row {
        #[diesel(sql_type = Text)]
        value: String,
    }
    let connection = pool.get().await.unwrap();
    let rows: Vec<Row> = connection
        .interact(move |c| diesel::sql_query(sql).load(c))
        .await
        .unwrap()
        .unwrap();
    rows.into_iter().map(|r| r.value).collect()
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn entry(package: &str, version: &str, content: &str) -> Entry {
    let manifest: Manifest = toml::from_str(&format!(
        "[package]\nname = \"{package}\"\nversion = \"{version}\"\ninterface = \"i\"\n\
         interface_version = 1\n[metadata]\n"
    ))
    .unwrap();
    let archive = BlobRef::of(content.as_bytes());
    Entry::new(name("ns"), manifest, archive.digest, archive).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn passes_the_blob_store_suite() {
    let (first, schema) = migrated().await;
    // Two pools: two clients with their own connections.
    let store = |pool| Arc::new(PostgresBlobStore::new(pool, &schema).unwrap());
    testing::test_blob_store(store(first), store(pool())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn passes_the_index_suite() {
    let (first, schema) = migrated().await;
    let index = |pool| Arc::new(PostgresIndex::new(pool, &schema).unwrap());
    testing::test_catalog_index(index(first), index(pool())).await;
}

/// A host can set a stricter default for its own work.
#[tokio::test(flavor = "multi_thread")]
async fn passes_the_suites_with_a_serializable_default() {
    let strict = || {
        let options = "options=-c%20default_transaction_isolation%3Dserializable";
        pool_at(format!("{}?{options}", url()))
    };
    let first = strict();
    let setting = texts(
        &first,
        "SELECT current_setting('default_transaction_isolation') AS value".into(),
    );
    assert_eq!(setting.await, ["serializable"]);
    let schema = new_schema();
    let runs: Vec<_> = (0..6)
        .map(|_| {
            let (pool, schema) = (strict(), schema.clone());
            tokio::spawn(async move { migrate_postgres(&pool, &schema).await })
        })
        .collect();
    for run in runs {
        run.await.unwrap().unwrap();
    }
    let index = |pool| Arc::new(PostgresIndex::new(pool, &schema).unwrap());
    testing::test_catalog_index(index(strict()), index(strict())).await;
    let store = |pool| Arc::new(PostgresBlobStore::new(pool, &schema).unwrap());
    testing::test_blob_store(store(strict()), store(strict())).await;
}

/// The owner migrates. The role of the host can use the tables, and make none.
#[tokio::test(flavor = "multi_thread")]
async fn a_role_with_few_rights_can_run_the_host() {
    let (owner, schema) = migrated().await;
    let q = quoted(&schema);
    // Lowercase letters and digits only.
    let role = format!("fidius_{}", Digest::of(schema.as_bytes()).to_hex());
    let role = &role[..40];
    execute(
        &owner,
        format!(
            "CREATE ROLE {role} LOGIN PASSWORD 'test';
             GRANT USAGE ON SCHEMA {q} TO {role};
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {q} TO {role};"
        ),
    )
    .await;
    let host = pool_at(url().replace("//postgres:", &format!("//{role}:")));
    let user = texts(&host, "SELECT current_user::text AS value".into());
    assert_eq!(user.await, [role]);
    migrate_postgres(&host, &schema).await.unwrap();
    let index = || Arc::new(PostgresIndex::new(host.clone(), &schema).unwrap());
    testing::test_catalog_index(index(), index()).await;
    let store = PostgresBlobStore::new(host.clone(), &schema).unwrap();
    let bytes = Bytes::from_static(b"x");
    store.put(&Digest::of(&bytes), bytes).await.unwrap();
    // The first migration needs more.
    let e = migrate_postgres(&host, &new_schema()).await.unwrap_err();
    assert!(e.to_string().contains("permission denied"), "{e}");
    drop(host);
    execute(&owner, format!("DROP OWNED BY {role}; DROP ROLE {role};")).await;
}

#[tokio::test]
async fn tables_of_a_newer_fidius_are_refused() {
    let (pool, schema) = migrated().await;
    let q = quoted(&schema);
    execute(
        &pool,
        format!("INSERT INTO {q}.fidius_catalog_migrations (version) VALUES (99)"),
    )
    .await;
    let e = migrate_postgres(&pool, &schema).await.unwrap_err();
    assert!(
        matches!(e, CatalogError::NewerTables { found: 99, .. }),
        "{e}"
    );
}

#[tokio::test]
async fn the_index_works_with_the_file_blob_store() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (pool, schema) = migrated().await;
    let blobs = FileBlobStore::new(tmp.path().join("blobs"));
    let index = PostgresIndex::new(pool.clone(), &schema).unwrap();
    for (version, content) in [("1.0.0", "one"), ("2.0.0", "two")] {
        let entry = entry("blur", version, content);
        blobs
            .put(&entry.archive.digest, Bytes::from(content))
            .await
            .unwrap();
        index.publish(&entry).await.unwrap();
    }
    let catalog = Catalog::builder()
        .namespace("ns")
        .index(index.clone())
        .blobs(blobs.clone())
        .cache(tmp.path().join("cache"))
        .allow_unsigned()
        .build()
        .unwrap();
    catalog.activate("blur", "2.0.0").await.unwrap();
    catalog.remove("blur", "1.0.0").await.unwrap();
    let list = catalog.list(&ListFilter::default()).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].active);
    // The bytes are in the files, and the prune reads what the index uses.
    let pruned = catalog.prune(Duration::ZERO).await.unwrap();
    assert_eq!(pruned, [BlobRef::of(b"one")]);
    let entry = index.resolve(&name("ns"), &name("blur"), None).await;
    let digest = entry.unwrap().archive.digest;
    assert_eq!(blobs.get(&digest).await.unwrap(), "two");
    let in_postgres = PostgresBlobStore::new(pool, &schema).unwrap();
    assert!(in_postgres.list().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_migration_changes_nothing() {
    let (pool, schema) = (pool(), new_schema());
    // Also many at once.
    let runs: Vec<_> = (0..6)
        .map(|_| {
            let (pool, schema) = (pool.clone(), schema.clone());
            tokio::spawn(async move { migrate_postgres(&pool, &schema).await })
        })
        .collect();
    for run in runs {
        run.await.unwrap().unwrap();
    }
    let index = PostgresIndex::new(pool.clone(), &schema).unwrap();
    index.publish(&entry("blur", "1.0.0", "one")).await.unwrap();
    let state = || {
        let q = quoted(&schema);
        let literal = schema.replace('\'', "''");
        texts(
            &pool,
            format!(
                "SELECT version || ' ' || applied_at AS value FROM {q}.fidius_catalog_migrations
                 UNION ALL SELECT name || entry FROM {q}.fidius_catalog_versions
                 UNION ALL SELECT relname || ' ' || c.oid || ' ' || relkind::text FROM pg_class c
                     JOIN pg_namespace n ON n.oid = relnamespace WHERE nspname = '{literal}'
                 ORDER BY 1"
            ),
        )
    };
    let before = state().await;
    assert!(before.len() > 5);
    migrate_postgres(&pool, &schema).await.unwrap();
    assert_eq!(state().await, before);
}

#[tokio::test]
async fn a_migration_leaves_the_tables_of_the_host() {
    let (pool, schema) = (pool(), new_schema());
    let q = quoted(&schema);
    // The migration table of diesel, in the same schema.
    execute(
        &pool,
        format!(
            "CREATE SCHEMA {q};
             CREATE TABLE {q}.__diesel_schema_migrations (version text PRIMARY KEY);
             INSERT INTO {q}.__diesel_schema_migrations VALUES ('host-1');"
        ),
    )
    .await;
    migrate_postgres(&pool, &schema).await.unwrap();
    let versions = texts(
        &pool,
        format!("SELECT version AS value FROM {q}.__diesel_schema_migrations"),
    );
    assert_eq!(versions.await, ["host-1"]);
    let literal = schema.replace('\'', "''");
    let tables = texts(
        &pool,
        format!(
            "SELECT tablename::text AS value FROM pg_tables
             WHERE schemaname = '{literal}' ORDER BY 1"
        ),
    )
    .await;
    assert_eq!(
        tables,
        [
            "__diesel_schema_migrations",
            "fidius_catalog_active",
            "fidius_catalog_blobs",
            "fidius_catalog_migrations",
            "fidius_catalog_packages",
            "fidius_catalog_removed",
            "fidius_catalog_versions",
        ]
    );
}

#[tokio::test]
async fn two_schemas_do_not_see_each_other() {
    let (pool, a) = migrated().await;
    let b = new_schema();
    migrate_postgres(&pool, &b).await.unwrap();
    let index = |schema: &str| PostgresIndex::new(pool.clone(), schema).unwrap();
    let blobs = |schema: &str| PostgresBlobStore::new(pool.clone(), schema).unwrap();
    let one = entry("blur", "1.0.0", "one");
    index(&a).publish(&one).await.unwrap();
    let bytes = Bytes::from_static(b"one");
    blobs(&a).put(&one.archive.digest, bytes).await.unwrap();

    assert!(index(&b).list(&name("ns")).await.unwrap().is_empty());
    assert!(index(&b).blobs_in_use().await.unwrap().is_empty());
    let e = blobs(&b).get(&one.archive.digest).await.unwrap_err();
    assert!(matches!(e, CatalogError::BlobNotFound(_)), "{e}");
    // The same version, with different content.
    let published = index(&b).publish(&entry("blur", "1.0.0", "other")).await;
    assert_eq!(published.unwrap(), Published::New);
    // Also when the `search_path` names the other schema.
    execute(&pool, format!("SET search_path TO {}, public", quoted(&b))).await;
    let got = index(&a)
        .resolve(&name("ns"), &name("blur"), Some(&name("1.0.0")))
        .await
        .unwrap();
    assert_eq!(got.digest, one.digest);
}

/// The key of the table refuses it, not only the code of the backend.
#[tokio::test]
async fn a_unique_key_refuses_a_second_version() {
    let (pool, schema) = migrated().await;
    let index = PostgresIndex::new(pool.clone(), &schema).unwrap();
    index.publish(&entry("blur", "1.0.0", "one")).await.unwrap();
    let q = quoted(&schema);
    let connection = pool.get().await.unwrap();
    let result = connection
        .interact(move |c| {
            c.batch_execute(&format!(
                "INSERT INTO {q}.fidius_catalog_versions (namespace, name, version, entry)
                 VALUES ('ns', 'blur', '1.0.0', '{{}}')"
            ))
        })
        .await
        .unwrap();
    let e = result.unwrap_err().to_string();
    assert!(e.contains("unique"), "{e}");
}

#[tokio::test]
async fn damaged_rows_are_found() {
    let (pool, schema) = migrated().await;
    let q = quoted(&schema);
    let index = PostgresIndex::new(pool.clone(), &schema).unwrap();
    let blobs = PostgresBlobStore::new(pool.clone(), &schema).unwrap();
    for version in ["1.0.0", "2.0.0"] {
        index
            .publish(&entry("blur", version, version))
            .await
            .unwrap();
    }
    let digest = Digest::of(b"1");
    blobs.put(&digest, Bytes::from_static(b"1")).await.unwrap();
    execute(
        &pool,
        format!(
            "UPDATE {q}.fidius_catalog_versions SET entry = '{{' WHERE version = '1.0.0';
             UPDATE {q}.fidius_catalog_blobs SET bytes = 'evil'"
        ),
    )
    .await;
    let list = index.list(&name("ns")).await.unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].entry.is_err() && list[1].entry.is_ok());
    let e = index.blobs_in_use().await.unwrap_err();
    assert!(matches!(e, CatalogError::BrokenEntry { .. }), "{e}");
    let e = blobs.get(&digest).await.unwrap_err();
    assert!(matches!(e, CatalogError::DigestMismatch { .. }), "{e}");
    // A broken entry can be removed.
    let id = entry("blur", "1.0.0", "1.0.0").id;
    index.remove(&id).await.unwrap();
    index.blobs_in_use().await.unwrap();
}

/// A list must not read the bytes: they are in a table that it does not name.
#[tokio::test]
async fn a_list_does_not_need_the_table_of_the_bytes() {
    let (pool, schema) = migrated().await;
    let index = PostgresIndex::new(pool.clone(), &schema).unwrap();
    index.publish(&entry("blur", "1.0.0", "one")).await.unwrap();
    let q = quoted(&schema);
    execute(&pool, format!("DROP TABLE {q}.fidius_catalog_blobs")).await;
    assert_eq!(index.list(&name("ns")).await.unwrap().len(), 1);
}

#[tokio::test]
async fn schema_names_and_missing_tables_give_errors() {
    for schema in ["", "a\0b", &"x".repeat(64)] {
        let e = PostgresIndex::new(pool(), schema).err().unwrap();
        assert!(matches!(e, CatalogError::InvalidName { .. }), "{e}");
    }
    // No migration ran.
    let index = PostgresIndex::new(pool(), &new_schema()).unwrap();
    let e = index.list(&name("ns")).await.unwrap_err().to_string();
    assert!(e.contains("does not exist"), "{e}");
}

/// The connections go back to the pool, also after an error.
#[tokio::test]
async fn an_error_leaves_the_connection_usable() {
    #[derive(QueryableByName)]
    struct Count {
        #[diesel(sql_type = BigInt)]
        count: i64,
    }
    let (_, schema) = migrated().await;
    let pool = Pool::builder(Manager::new(url(), Runtime::Tokio1))
        .max_size(1)
        .build()
        .unwrap();
    let index = PostgresIndex::new(pool.clone(), &schema).unwrap();
    for _ in 0..3 {
        let missing = entry("nope", "1.0.0", "x").id;
        index.activate(&missing).await.unwrap_err();
    }
    index.publish(&entry("blur", "1.0.0", "one")).await.unwrap();
    let connection = pool.get().await.unwrap();
    let q = quoted(&schema);
    let row: Count = connection
        .interact(move |c| {
            diesel::sql_query(format!(
                "SELECT count(*) AS count FROM {q}.fidius_catalog_versions"
            ))
            .get_result(c)
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.count, 1);
}
