-- One row for each version. `entry` is the JSON of `fidius_catalog::Entry`. It
-- is text, because `jsonb` refuses some strings that a manifest can have.
CREATE TABLE {schema}.fidius_catalog_versions (
    namespace text NOT NULL,
    name text NOT NULL,
    version text NOT NULL,
    entry text NOT NULL,
    PRIMARY KEY (namespace, name, version)
);

-- The active version of each package. The foreign key keeps it from a delete.
CREATE TABLE {schema}.fidius_catalog_active (
    namespace text NOT NULL,
    name text NOT NULL,
    version text NOT NULL,
    PRIMARY KEY (namespace, name),
    FOREIGN KEY (namespace, name, version)
        REFERENCES {schema}.fidius_catalog_versions (namespace, name, version)
);

-- The bytes, by their SHA-256 digest. `size` is there so that a list does not
-- read them.
CREATE TABLE {schema}.fidius_catalog_blobs (
    digest text PRIMARY KEY,
    bytes bytea NOT NULL,
    size bigint NOT NULL,
    stored_at timestamptz NOT NULL
);
