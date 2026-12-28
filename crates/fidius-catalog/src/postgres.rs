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

//! The index and the bytes in Postgres.
//!
//! The tables are in a schema that the host chooses, and each query names it:
//! the `search_path` of the connection does not matter. The bytes are in a
//! table of their own, so a list does not read them.
//!
//! # Versions
//!
//! The pool is a `deadpool_diesel::postgres::Pool`. The host must use the same
//! `deadpool-diesel` (0.7) and `diesel` (2.3 or a later 2.x) as this crate.
//! With others, its pool is a different type and does not compile here.
//!
//! # Limits
//!
//! Postgres keeps at most 1 GB in one value, and the client and the server
//! hold a blob in memory. For larger plugins, use a different [`BlobStore`]
//! with this index.

use std::collections::BTreeSet;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use deadpool_diesel::postgres::Pool;
use diesel::connection::SimpleConnection;
use diesel::pg::Pg;
use diesel::prelude::*;
use diesel::query_builder::{BoxedSqlQuery, SqlQuery};
use diesel::result::{DatabaseErrorKind, Error as DieselError};
use diesel::sql_types::{BigInt, Binary, Bool, Double, Integer, Text};

use crate::{
    BlobRef, BlobStore, Build, CatalogError, CatalogIndex, Digest, Entry, Listed, Name, Package,
    PackageId, Published, Versioning,
};

/// Each migration, in order. A published one never changes. `{schema}` is the
/// quoted schema.
const MIGRATIONS: [&str; 1] = [include_str!("postgres/1_tables.sql")];

/// The key of the lock that makes two migrations wait for each other.
const MIGRATION_LOCK: i64 = 0x6669_6469_7573_0001;

/// The connections of the host, and the schema of the tables.
#[derive(Clone)]
struct Database {
    pool: Pool,
    /// Quoted, for a query.
    schema: String,
}

/// An error in a transaction.
enum Failure {
    Catalog(CatalogError),
    Database(DieselError),
}

impl From<CatalogError> for Failure {
    fn from(e: CatalogError) -> Self {
        Self::Catalog(e)
    }
}

impl From<DieselError> for Failure {
    fn from(e: DieselError) -> Self {
        Self::Database(e)
    }
}

impl Failure {
    fn into_error(self, action: &str) -> CatalogError {
        match self {
            Self::Catalog(e) => e,
            Self::Database(e) => CatalogError::storage(format!("{action} in Postgres"), e),
        }
    }
}

impl Database {
    fn new(pool: Pool, schema: &str) -> Result<Self, CatalogError> {
        // Postgres cuts a longer name, so two names could be one schema.
        let reason = if schema.is_empty() {
            "it is empty"
        } else if schema.len() > 63 {
            "it is longer than 63 bytes"
        } else if schema.contains('\0') {
            "it contains a NUL"
        } else {
            return Ok(Self {
                pool,
                schema: format!("\"{}\"", schema.replace('"', "\"\"")),
            });
        };
        Err(CatalogError::InvalidName {
            name: schema.to_string(),
            reason: reason.to_string(),
        })
    }

    /// Run `work` in a transaction, on a blocking thread. `work` gets the
    /// quoted schema.
    ///
    /// The transaction is READ COMMITTED, whatever the default of the host is:
    /// a query after a wait for a lock must see what the other client did.
    async fn run<T: Send + 'static>(
        &self,
        action: &'static str,
        work: impl Fn(&mut PgConnection, &str) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, CatalogError> {
        let connection = self
            .pool
            .get()
            .await
            .map_err(|e| CatalogError::storage("connect to Postgres", e))?;
        let schema = self.schema.clone();
        connection
            .interact(move |connection| {
                connection
                    .build_transaction()
                    .read_committed()
                    .run(|connection| work(connection, &schema))
                    .map_err(|e| e.into_error(action))
            })
            .await
            .map_err(|e| CatalogError::storage(format!("{action} in Postgres"), e.to_string()))?
    }
}

#[derive(QueryableByName)]
struct Found {
    #[diesel(sql_type = Bool)]
    found: bool,
}

/// Make or update the tables of the catalog in `schema`. A host calls it
/// before it uses the catalog, for example at each start: when there is
/// nothing to do, it changes nothing. Several hosts can call it at once.
///
/// It makes the schema if it does not exist. All its tables, also the one that
/// says which migrations ran, have names that start with `fidius_catalog_`. It
/// does not touch the migrations of the host.
///
/// The role needs the right to make tables only when there is something to do.
/// After that, it needs `USAGE` on the schema, and `SELECT`, `INSERT`, `UPDATE`
/// and `DELETE` on the tables. Tables that a newer fidius made give
/// [`CatalogError::NewerTables`].
pub async fn migrate_postgres(pool: &Pool, schema: &str) -> Result<(), CatalogError> {
    #[derive(QueryableByName)]
    struct Version {
        #[diesel(sql_type = Integer)]
        version: i32,
    }
    let name = schema.to_string();
    Database::new(pool.clone(), schema)?
        .run("migrate the catalog", move |connection, schema| {
            // Until the transaction ends.
            diesel::sql_query("SELECT pg_advisory_xact_lock($1)")
                .bind::<BigInt, _>(MIGRATION_LOCK)
                .execute(connection)?;
            // `CREATE SCHEMA IF NOT EXISTS` needs the right to make schemas,
            // also when it exists.
            let exists: Found = diesel::sql_query(
                "SELECT EXISTS (SELECT FROM pg_namespace WHERE nspname = $1) AS found",
            )
            .bind::<Text, _>(&name)
            .get_result(connection)?;
            if !exists.found {
                connection.batch_execute(&format!("CREATE SCHEMA {schema}"))?;
            }
            // `CREATE TABLE IF NOT EXISTS` has the same trap.
            let exists: Found = diesel::sql_query("SELECT to_regclass($1) IS NOT NULL AS found")
                .bind::<Text, _>(format!("{schema}.fidius_catalog_migrations"))
                .get_result(connection)?;
            if !exists.found {
                connection.batch_execute(&format!(
                    "CREATE TABLE {schema}.fidius_catalog_migrations (
                         version integer PRIMARY KEY,
                         applied_at timestamptz NOT NULL DEFAULT now()
                     )"
                ))?;
            }
            let last: Version = diesel::sql_query(format!(
                "SELECT coalesce(max(version), 0) AS version
                 FROM {schema}.fidius_catalog_migrations"
            ))
            .get_result(connection)?;
            let known = MIGRATIONS.len() as i32;
            if last.version > known {
                return Err(CatalogError::NewerTables {
                    found: last.version,
                    known,
                }
                .into());
            }
            for (version, sql) in (1..).zip(MIGRATIONS) {
                if version <= last.version {
                    continue;
                }
                connection.batch_execute(&sql.replace("{schema}", schema))?;
                diesel::sql_query(format!(
                    "INSERT INTO {schema}.fidius_catalog_migrations (version) VALUES ($1)"
                ))
                .bind::<Integer, _>(version)
                .execute(connection)?;
            }
            Ok(())
        })
        .await
}

/// A [`CatalogIndex`] in Postgres. Run [`migrate_postgres`] first.
#[derive(Clone)]
pub struct PostgresIndex(Database);

impl PostgresIndex {
    /// Use the tables in `schema`, with the connections of the host.
    pub fn new(pool: Pool, schema: &str) -> Result<Self, CatalogError> {
        Database::new(pool, schema).map(Self)
    }
}

#[derive(QueryableByName)]
struct Row {
    #[diesel(sql_type = Text)]
    namespace: String,
    #[diesel(sql_type = Text)]
    name: String,
    #[diesel(sql_type = Text)]
    version: String,
    #[diesel(sql_type = Text)]
    entry: String,
    #[diesel(sql_type = Bool)]
    active: bool,
}

impl Row {
    fn entry(&self) -> Result<Entry, String> {
        let name = |name: &str| Name::new(name).map_err(|e| e.to_string());
        let id = PackageId {
            namespace: name(&self.namespace)?,
            name: name(&self.name)?,
            version: name(&self.version)?,
        };
        let stored = serde_json::from_str(&self.entry).map_err(|e| e.to_string())?;
        Entry::from_stored(stored, &id)
    }

    fn listed(self) -> Listed {
        Listed {
            entry: self.entry(),
            name: self.name,
            version: Some(self.version),
            active: self.active,
        }
    }

    fn valid_entry(&self) -> Result<Entry, CatalogError> {
        self.entry().map_err(|reason| CatalogError::BrokenEntry {
            namespace: self.namespace.clone(),
            name: format!("{}@{}", self.name, self.version),
            reason,
        })
    }
}

/// The start of a query for [`Row`]s.
fn select(schema: &str) -> String {
    format!(
        "SELECT v.namespace, v.name, v.version, v.entry, a.version IS NOT NULL AS active
         FROM {schema}.fidius_catalog_versions v
         LEFT JOIN {schema}.fidius_catalog_active a USING (namespace, name, version)"
    )
}

/// A query with the parts of `id` as `$1`, `$2` and `$3`.
fn with_id(sql: String, id: &PackageId) -> BoxedSqlQuery<'_, Pg, SqlQuery> {
    diesel::sql_query(sql)
        .into_boxed()
        .bind::<Text, _>(id.namespace.as_str())
        .bind::<Text, _>(id.name.as_str())
        .bind::<Text, _>(id.version.as_str())
}

/// The row of one version.
fn read_row(connection: &mut PgConnection, schema: &str, id: &PackageId) -> Result<Row, Failure> {
    find_row(connection, schema, id, "")
}

/// The row of one version. No other client can change it, remove it or lock it
/// until the transaction ends.
fn lock_row(connection: &mut PgConnection, schema: &str, id: &PackageId) -> Result<Row, Failure> {
    find_row(connection, schema, id, "FOR UPDATE OF v")
}

fn find_row(
    connection: &mut PgConnection,
    schema: &str,
    id: &PackageId,
    lock: &str,
) -> Result<Row, Failure> {
    if let Some(row) = get_row(connection, schema, id, lock)? {
        return Ok(row);
    }
    require_package(connection, schema, &id.namespace, &id.name)?;
    Err(CatalogError::VersionNotFound {
        name: id.name.to_string(),
        version: id.version.to_string(),
    }
    .into())
}

fn get_row(
    connection: &mut PgConnection,
    schema: &str,
    id: &PackageId,
    lock: &str,
) -> Result<Option<Row>, DieselError> {
    let sql = format!(
        "{} WHERE v.namespace = $1 AND v.name = $2 AND v.version = $3 {lock}",
        select(schema)
    );
    with_id(sql, id).get_result(connection).optional()
}

/// The version rules of a package. It locks the package: until the transaction
/// ends, no other client can publish or remove a version, or change the rules.
fn lock_package(
    connection: &mut PgConnection,
    schema: &str,
    namespace: &Name,
    name: &Name,
) -> Result<Versioning, Failure> {
    // There must be a row to lock. A failed transaction also undoes this.
    let default = Versioning::default();
    diesel::sql_query(format!(
        "INSERT INTO {schema}.fidius_catalog_packages (namespace, name, scheme, strict)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING"
    ))
    .bind::<Text, _>(namespace.as_str())
    .bind::<Text, _>(name.as_str())
    .bind::<Text, _>(default.scheme.to_string())
    .bind::<Bool, _>(default.strict)
    .execute(connection)?;
    read_versioning(connection, schema, namespace, name, "FOR UPDATE")
}

/// The version rules of a package, or the default ones.
fn read_versioning(
    connection: &mut PgConnection,
    schema: &str,
    namespace: &Name,
    name: &Name,
    lock: &str,
) -> Result<Versioning, Failure> {
    #[derive(QueryableByName)]
    struct Rules {
        #[diesel(sql_type = Text)]
        scheme: String,
        #[diesel(sql_type = Bool)]
        strict: bool,
    }
    let rules: Option<Rules> = diesel::sql_query(format!(
        "SELECT scheme, strict FROM {schema}.fidius_catalog_packages
         WHERE namespace = $1 AND name = $2 {lock}"
    ))
    .bind::<Text, _>(namespace.as_str())
    .bind::<Text, _>(name.as_str())
    .get_result(connection)
    .optional()?;
    let Some(Rules { scheme, strict }) = rules else {
        return Ok(Versioning::default());
    };
    let scheme = serde_json::from_value(scheme.into()).map_err(|e| CatalogError::BrokenEntry {
        namespace: namespace.to_string(),
        name: name.to_string(),
        reason: format!("its version scheme: {e}"),
    })?;
    Ok(Versioning { scheme, strict })
}

#[derive(QueryableByName)]
struct Version {
    #[diesel(sql_type = Text)]
    version: String,
    #[diesel(sql_type = Bool)]
    removed: bool,
}

/// Each published and each removed version of a package.
struct Versions(Vec<Version>);

impl Versions {
    fn published(&self) -> impl Iterator<Item = &str> {
        self.with_removed(false)
    }

    fn removed(&self) -> impl Iterator<Item = &str> {
        self.with_removed(true)
    }

    fn with_removed(&self, removed: bool) -> impl Iterator<Item = &str> {
        let versions = self.0.iter().filter(move |v| v.removed == removed);
        versions.map(|v| v.version.as_str())
    }
}

fn all_versions(
    connection: &mut PgConnection,
    schema: &str,
    namespace: &Name,
    name: &Name,
) -> Result<Versions, DieselError> {
    diesel::sql_query(format!(
        "SELECT version, false AS removed FROM {schema}.fidius_catalog_versions
         WHERE namespace = $1 AND name = $2
         UNION ALL
         SELECT version, true AS removed FROM {schema}.fidius_catalog_removed
         WHERE namespace = $1 AND name = $2"
    ))
    .bind::<Text, _>(namespace.as_str())
    .bind::<Text, _>(name.as_str())
    .load(connection)
    .map(Versions)
}

/// Fail when the package has no version.
fn require_package(
    connection: &mut PgConnection,
    schema: &str,
    namespace: &Name,
    name: &Name,
) -> Result<(), Failure> {
    let any: Found = diesel::sql_query(format!(
        "SELECT EXISTS (SELECT FROM {schema}.fidius_catalog_versions
                        WHERE namespace = $1 AND name = $2) AS found"
    ))
    .bind::<Text, _>(namespace.as_str())
    .bind::<Text, _>(name.as_str())
    .get_result(connection)?;
    if any.found {
        return Ok(());
    }
    Err(CatalogError::PackageNotFound {
        name: name.to_string(),
    }
    .into())
}

fn to_text(entry: &Entry) -> Result<String, CatalogError> {
    serde_json::to_string(entry).map_err(|e| CatalogError::storage("write an entry", e))
}

#[async_trait]
impl CatalogIndex for PostgresIndex {
    async fn publish(&self, entry: &Entry) -> Result<Published, CatalogError> {
        entry.check()?;
        let entry = entry.clone();
        let text = to_text(&entry)?;
        self.0
            .run("publish a version", move |connection, schema| {
                let id = &entry.id;
                let versioning = lock_package(connection, schema, &id.namespace, &id.name)?;
                if let Some(row) = get_row(connection, schema, id, "")? {
                    let existing = row.valid_entry()?;
                    if existing.digest == entry.digest {
                        return Ok(Published::Existing);
                    }
                    return Err(CatalogError::VersionExists {
                        id: Box::new(id.clone()),
                        published: existing.digest,
                        offered: entry.digest,
                    }
                    .into());
                }
                let versions = all_versions(connection, schema, &id.namespace, &id.name)?;
                versioning.check_new(id, versions.published(), versions.removed())?;
                with_id(
                    format!(
                        "INSERT INTO {schema}.fidius_catalog_versions
                         (namespace, name, version, entry) VALUES ($1, $2, $3, $4)"
                    ),
                    id,
                )
                .bind::<Text, _>(&text)
                .execute(connection)?;
                Ok(Published::New)
            })
            .await
    }

    async fn add_build(&self, id: &PackageId, build: &Build) -> Result<(), CatalogError> {
        let (id, build) = (id.clone(), build.clone());
        self.0
            .run("add a build", move |connection, schema| {
                let mut entry = lock_row(connection, schema, &id)?.valid_entry()?;
                if entry.add_build(&build)? {
                    with_id(
                        format!(
                            "UPDATE {schema}.fidius_catalog_versions SET entry = $4
                         WHERE namespace = $1 AND name = $2 AND version = $3"
                        ),
                        &id,
                    )
                    .bind::<Text, _>(to_text(&entry)?)
                    .execute(connection)?;
                }
                Ok(())
            })
            .await
    }

    async fn list(&self, namespace: &Name) -> Result<Vec<Listed>, CatalogError> {
        let namespace = namespace.clone();
        self.0
            .run("list the versions", move |connection, schema| {
                let rows: Vec<Row> = diesel::sql_query(format!(
                    "{} WHERE v.namespace = $1
                     ORDER BY v.name COLLATE \"C\", v.version COLLATE \"C\"",
                    select(schema)
                ))
                .bind::<Text, _>(namespace.as_str())
                .load(connection)?;
                Ok(rows.into_iter().map(Row::listed).collect())
            })
            .await
    }

    async fn resolve(
        &self,
        namespace: &Name,
        name: &Name,
        version: Option<&Name>,
    ) -> Result<Entry, CatalogError> {
        let (namespace, name, version) = (namespace.clone(), name.clone(), version.cloned());
        self.0
            .run("resolve a version", move |connection, schema| {
                if let Some(version) = &version {
                    let id = PackageId {
                        namespace: namespace.clone(),
                        name: name.clone(),
                        version: version.clone(),
                    };
                    return Ok(read_row(connection, schema, &id)?.valid_entry()?);
                }
                let active = diesel::sql_query(format!(
                    "{} WHERE v.namespace = $1 AND v.name = $2 AND a.version IS NOT NULL",
                    select(schema)
                ))
                .bind::<Text, _>(namespace.as_str())
                .bind::<Text, _>(name.as_str())
                .get_result::<Row>(connection)
                .optional()?;
                match active {
                    Some(row) => Ok(row.valid_entry()?),
                    None => {
                        require_package(connection, schema, &namespace, &name)?;
                        Err(CatalogError::NoActiveVersion {
                            name: name.to_string(),
                        }
                        .into())
                    }
                }
            })
            .await
    }

    async fn activate(&self, id: &PackageId) -> Result<(), CatalogError> {
        let id = id.clone();
        self.0
            .run("activate a version", move |connection, schema| {
                // The lock keeps a remove out until the version is active.
                lock_row(connection, schema, &id)?.valid_entry()?;
                with_id(
                    format!(
                        "INSERT INTO {schema}.fidius_catalog_active (namespace, name, version)
                     VALUES ($1, $2, $3)
                     ON CONFLICT (namespace, name) DO UPDATE SET version = EXCLUDED.version"
                    ),
                    &id,
                )
                .execute(connection)?;
                Ok(())
            })
            .await
    }

    async fn deactivate(&self, namespace: &Name, name: &Name) -> Result<(), CatalogError> {
        let (namespace, name) = (namespace.clone(), name.clone());
        self.0
            .run("deactivate a package", move |connection, schema| {
                require_package(connection, schema, &namespace, &name)?;
                diesel::sql_query(format!(
                    "DELETE FROM {schema}.fidius_catalog_active
                     WHERE namespace = $1 AND name = $2"
                ))
                .bind::<Text, _>(namespace.as_str())
                .bind::<Text, _>(name.as_str())
                .execute(connection)?;
                Ok(())
            })
            .await
    }

    async fn remove(&self, id: &PackageId) -> Result<(), CatalogError> {
        let id = id.clone();
        self.0
            .run("remove a version", move |connection, schema| {
                lock_package(connection, schema, &id.namespace, &id.name)?;
                lock_row(connection, schema, &id)?;
                with_id(
                    format!(
                        "DELETE FROM {schema}.fidius_catalog_versions
                     WHERE namespace = $1 AND name = $2 AND version = $3"
                    ),
                    &id,
                )
                .execute(connection)
                .map_err(|e| match e {
                    // The active version refers to it.
                    DieselError::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _) => {
                        CatalogError::VersionActive {
                            id: Box::new(id.clone()),
                        }
                        .into()
                    }
                    e => Failure::from(e),
                })?;
                with_id(
                    format!(
                        "INSERT INTO {schema}.fidius_catalog_removed (namespace, name, version)
                         VALUES ($1, $2, $3)"
                    ),
                    &id,
                )
                .execute(connection)?;
                Ok(())
            })
            .await
    }

    async fn package(&self, namespace: &Name, name: &Name) -> Result<Package, CatalogError> {
        let (namespace, name) = (namespace.clone(), name.clone());
        self.0
            .run("read a package", move |connection, schema| {
                // One snapshot for both queries: the rules and the versions
                // must be of the same moment.
                connection.batch_execute("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")?;
                let versioning = read_versioning(connection, schema, &namespace, &name, "")?;
                let rows: Vec<Row> = diesel::sql_query(format!(
                    "{} WHERE v.namespace = $1 AND v.name = $2
                     ORDER BY v.version COLLATE \"C\"",
                    select(schema)
                ))
                .bind::<Text, _>(namespace.as_str())
                .bind::<Text, _>(name.as_str())
                .load(connection)?;
                Ok(Package {
                    versioning,
                    versions: rows.into_iter().map(Row::listed).collect(),
                })
            })
            .await
    }

    async fn set_versioning(
        &self,
        namespace: &Name,
        name: &Name,
        versioning: Versioning,
    ) -> Result<(), CatalogError> {
        let (namespace, name) = (namespace.clone(), name.clone());
        self.0
            .run("set the version rules", move |connection, schema| {
                lock_package(connection, schema, &namespace, &name)?;
                let versions = all_versions(connection, schema, &namespace, &name)?;
                versioning.check_published(&name, versions.published())?;
                diesel::sql_query(format!(
                    "UPDATE {schema}.fidius_catalog_packages SET scheme = $3, strict = $4
                     WHERE namespace = $1 AND name = $2"
                ))
                .bind::<Text, _>(namespace.as_str())
                .bind::<Text, _>(name.as_str())
                .bind::<Text, _>(versioning.scheme.to_string())
                .bind::<Bool, _>(versioning.strict)
                .execute(connection)?;
                Ok(())
            })
            .await
    }

    async fn blobs_in_use(&self) -> Result<BTreeSet<Digest>, CatalogError> {
        self.0
            .run("read the entries", move |connection, schema| {
                let rows: Vec<Row> = diesel::sql_query(select(schema)).load(connection)?;
                let mut blobs = BTreeSet::new();
                for row in rows {
                    blobs.extend(row.valid_entry()?.blobs());
                }
                Ok(blobs)
            })
            .await
    }
}

/// A [`BlobStore`] in Postgres. Run [`migrate_postgres`] first.
#[derive(Clone)]
pub struct PostgresBlobStore(Database);

impl PostgresBlobStore {
    /// Use the table in `schema`, with the connections of the host.
    pub fn new(pool: Pool, schema: &str) -> Result<Self, CatalogError> {
        Database::new(pool, schema).map(Self)
    }
}

#[async_trait]
impl BlobStore for PostgresBlobStore {
    async fn put(&self, digest: &Digest, bytes: Bytes) -> Result<(), CatalogError> {
        let digest = *digest;
        self.0
            .run("store bytes", move |connection, schema| {
                digest.check(&bytes)?;
                // Not `now()`: that is the start of the transaction.
                diesel::sql_query(format!(
                    "INSERT INTO {schema}.fidius_catalog_blobs (digest, bytes, size, stored_at)
                     VALUES ($1, $2, $3, clock_timestamp())
                     ON CONFLICT (digest) DO UPDATE
                     SET bytes = EXCLUDED.bytes, size = EXCLUDED.size,
                         stored_at = clock_timestamp()"
                ))
                .bind::<Text, _>(digest.to_string())
                .bind::<Binary, _>(&bytes[..])
                .bind::<BigInt, _>(bytes.len() as i64)
                .execute(connection)?;
                Ok(())
            })
            .await
    }

    async fn get(&self, digest: &Digest) -> Result<Bytes, CatalogError> {
        #[derive(QueryableByName)]
        struct Blob {
            #[diesel(sql_type = Binary)]
            bytes: Vec<u8>,
        }
        let digest = *digest;
        self.0
            .run("read bytes", move |connection, schema| {
                let blob: Blob = diesel::sql_query(format!(
                    "SELECT bytes FROM {schema}.fidius_catalog_blobs WHERE digest = $1"
                ))
                .bind::<Text, _>(digest.to_string())
                .get_result(connection)
                .optional()?
                .ok_or(CatalogError::BlobNotFound(digest))?;
                digest.check(&blob.bytes)?;
                Ok(blob.bytes.into())
            })
            .await
    }

    async fn contains(&self, digest: &Digest) -> Result<bool, CatalogError> {
        let digest = *digest;
        self.0
            .run("look for bytes", move |connection, schema| {
                let any: Found = diesel::sql_query(format!(
                    "SELECT EXISTS (SELECT FROM {schema}.fidius_catalog_blobs
                                    WHERE digest = $1) AS found"
                ))
                .bind::<Text, _>(digest.to_string())
                .get_result(connection)?;
                Ok(any.found)
            })
            .await
    }

    async fn delete(&self, digest: &Digest) -> Result<(), CatalogError> {
        self.delete_older(digest, Duration::ZERO).await.map(|_| ())
    }

    async fn delete_older(&self, digest: &Digest, min_age: Duration) -> Result<bool, CatalogError> {
        let digest = *digest;
        self.0
            .run("delete bytes", move |connection, schema| {
                // One statement: a put at the same time gives the row a new
                // time, and Postgres checks the condition again.
                let deleted = diesel::sql_query(format!(
                    "DELETE FROM {schema}.fidius_catalog_blobs
                     WHERE digest = $1
                       AND ($2 = 0 OR extract(epoch FROM clock_timestamp() - stored_at) >= $2)"
                ))
                .bind::<Text, _>(digest.to_string())
                .bind::<Double, _>(min_age.as_secs_f64())
                .execute(connection)?;
                Ok(deleted > 0)
            })
            .await
    }

    async fn list(&self) -> Result<Vec<BlobRef>, CatalogError> {
        #[derive(QueryableByName)]
        struct Blob {
            #[diesel(sql_type = Text)]
            digest: String,
            #[diesel(sql_type = BigInt)]
            size: i64,
        }
        self.0
            .run("list the bytes", move |connection, schema| {
                let blobs: Vec<Blob> = diesel::sql_query(format!(
                    "SELECT digest, size FROM {schema}.fidius_catalog_blobs"
                ))
                .load(connection)?;
                Ok(blobs
                    .iter()
                    .filter_map(|b| {
                        Some(BlobRef {
                            digest: b.digest.parse().ok()?,
                            size: b.size.try_into().ok()?,
                        })
                    })
                    .collect())
            })
            .await
    }
}
