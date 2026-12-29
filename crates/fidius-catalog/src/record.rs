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

//! All versions of one package in one document. A backend reads the record,
//! changes it here, and writes it back in one step.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    Build, CatalogError, Digest, Entry, Listed, Name, Package, PackageId, Published, Versioning,
};

const FORMAT: &str = "fidius-catalog-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PackageRecord {
    format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active: Option<Name>,
    /// Not parsed, so that a broken entry does not hide the others.
    versions: BTreeMap<Name, serde_json::Value>,
    #[serde(default)]
    versioning: Versioning,
    /// No publish can use these versions again.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    removed: BTreeSet<Name>,
    /// The random identifiers of the last writes, for a storage that can lose
    /// the answer to a write.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recent_writes: Vec<String>,
}

/// How many identifiers a record keeps. A client looks for its own one right
/// after the write.
#[cfg(feature = "object-store")]
const RECENT_WRITES: usize = 32;

impl PackageRecord {
    pub(crate) fn new() -> Self {
        Self {
            format: FORMAT.to_string(),
            active: None,
            versions: BTreeMap::new(),
            versioning: Versioning::default(),
            removed: BTreeSet::new(),
            recent_writes: Vec::new(),
        }
    }

    /// Mark the record with the identifier of the next write.
    #[cfg(feature = "object-store")]
    pub(crate) fn mark_write(&mut self, id: &str) {
        self.recent_writes.push(id.to_string());
        let old = self.recent_writes.len().saturating_sub(RECENT_WRITES);
        self.recent_writes.drain(..old);
    }

    /// If the write with this identifier is in the record.
    #[cfg(feature = "object-store")]
    pub(crate) fn has_write(&self, id: &str) -> bool {
        self.recent_writes.iter().any(|write| write == id)
    }

    pub(crate) fn from_json(json: &[u8]) -> Result<Self, String> {
        let record: Self = serde_json::from_slice(json).map_err(|e| e.to_string())?;
        if record.format != FORMAT {
            return Err(format!("its format is '{}', not '{FORMAT}'", record.format));
        }
        Ok(record)
    }

    pub(crate) fn to_json(&self) -> Result<Vec<u8>, CatalogError> {
        serde_json::to_vec_pretty(self).map_err(|e| CatalogError::storage("write an entry", e))
    }

    /// Gives [`Published::Existing`] when the record did not change.
    pub(crate) fn publish(&mut self, entry: &Entry) -> Result<Published, CatalogError> {
        entry.check()?;
        if self.versions.contains_key(&entry.id.version) {
            let existing = self.entry(&entry.id)?;
            if existing.digest == entry.digest {
                return Ok(Published::Existing);
            }
            return Err(CatalogError::VersionExists {
                id: Box::new(entry.id.clone()),
                published: existing.digest,
                offered: entry.digest,
            });
        }
        self.versioning.check_new(
            &entry.id,
            self.versions.keys().map(Name::as_str),
            self.removed.iter().map(Name::as_str),
        )?;
        self.store(entry)?;
        Ok(Published::New)
    }

    /// Gives whether the record changed.
    pub(crate) fn add_build(
        &mut self,
        id: &PackageId,
        build: &Build,
    ) -> Result<bool, CatalogError> {
        let mut entry = self.entry(id)?;
        let changed = entry.add_build(build)?;
        if changed {
            self.store(&entry)?;
        }
        Ok(changed)
    }

    pub(crate) fn resolve(
        &self,
        namespace: &Name,
        name: &Name,
        version: Option<&Name>,
    ) -> Result<Entry, CatalogError> {
        self.require_versions(name)?;
        let version =
            version
                .or(self.active.as_ref())
                .ok_or_else(|| CatalogError::NoActiveVersion {
                    name: name.to_string(),
                })?;
        self.entry(&PackageId {
            namespace: namespace.clone(),
            name: name.clone(),
            version: version.clone(),
        })
    }

    pub(crate) fn activate(&mut self, id: &PackageId) -> Result<(), CatalogError> {
        self.entry(id)?;
        self.active = Some(id.version.clone());
        Ok(())
    }

    pub(crate) fn deactivate(&mut self, name: &Name) -> Result<(), CatalogError> {
        self.require_versions(name)?;
        self.active = None;
        Ok(())
    }

    pub(crate) fn remove(&mut self, id: &PackageId) -> Result<(), CatalogError> {
        self.require_versions(&id.name)?;
        if self.active.as_ref() == Some(&id.version) {
            return Err(CatalogError::VersionActive {
                id: Box::new(id.clone()),
            });
        }
        match self.versions.remove(&id.version) {
            Some(_) => {
                self.removed.insert(id.version.clone());
                Ok(())
            }
            None => Err(version_not_found(id)),
        }
    }

    pub(crate) fn package(&self, namespace: &Name, name: &Name) -> Package {
        Package {
            versioning: self.versioning,
            versions: self.list(namespace, name),
        }
    }

    pub(crate) fn set_versioning(
        &mut self,
        name: &Name,
        versioning: Versioning,
    ) -> Result<(), CatalogError> {
        versioning.check_published(name, self.versions.keys().map(Name::as_str))?;
        self.versioning = versioning;
        Ok(())
    }

    pub(crate) fn list(&self, namespace: &Name, name: &Name) -> Vec<Listed> {
        self.versions
            .iter()
            .map(|(version, stored)| Listed {
                name: name.to_string(),
                version: Some(version.to_string()),
                active: self.active.as_ref() == Some(version),
                entry: Entry::from_stored(
                    stored.clone(),
                    &PackageId {
                        namespace: namespace.clone(),
                        name: name.clone(),
                        version: version.clone(),
                    },
                ),
            })
            .collect()
    }

    /// Add the blobs of each entry to `blobs`.
    pub(crate) fn blobs(
        &self,
        namespace: &Name,
        name: &Name,
        blobs: &mut BTreeSet<Digest>,
    ) -> Result<(), CatalogError> {
        for listed in self.list(namespace, name) {
            let entry = listed.entry.map_err(|reason| CatalogError::BrokenEntry {
                namespace: namespace.to_string(),
                name: format!("{name}@{}", listed.version.unwrap_or_default()),
                reason,
            })?;
            blobs.extend(entry.blobs());
        }
        Ok(())
    }

    fn entry(&self, id: &PackageId) -> Result<Entry, CatalogError> {
        self.require_versions(&id.name)?;
        let stored = self
            .versions
            .get(&id.version)
            .ok_or_else(|| version_not_found(id))?;
        Entry::from_stored(stored.clone(), id).map_err(|reason| CatalogError::BrokenEntry {
            namespace: id.namespace.to_string(),
            name: id.to_string(),
            reason,
        })
    }

    fn store(&mut self, entry: &Entry) -> Result<(), CatalogError> {
        let stored =
            serde_json::to_value(entry).map_err(|e| CatalogError::storage("write an entry", e))?;
        self.versions.insert(entry.id.version.clone(), stored);
        Ok(())
    }

    /// A package whose versions were all removed does not exist.
    fn require_versions(&self, name: &Name) -> Result<(), CatalogError> {
        if self.versions.is_empty() {
            return Err(CatalogError::PackageNotFound {
                name: name.to_string(),
            });
        }
        Ok(())
    }
}

fn version_not_found(id: &PackageId) -> CatalogError {
    CatalogError::VersionNotFound {
        name: id.name.to_string(),
        version: id.version.to_string(),
    }
}

/// One document of an index.
pub(crate) struct StoredPackage {
    /// The name of the package, or the name of the document when it is not of a
    /// package.
    pub(crate) name: String,
    /// What the document has, or why it cannot be read.
    pub(crate) record: Result<(Name, PackageRecord), String>,
}

/// The lines of a list, from each document of a namespace.
pub(crate) fn list_packages(packages: Vec<StoredPackage>, namespace: &Name) -> Vec<Listed> {
    let mut list = Vec::new();
    for StoredPackage { name, record } in packages {
        match record {
            Ok((name, record)) => list.extend(record.list(namespace, &name)),
            Err(reason) => list.push(Listed {
                name,
                version: None,
                active: false,
                entry: Err(reason),
            }),
        }
    }
    list.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    list
}

/// What an index has in use, from the documents of each namespace.
#[derive(Default)]
pub(crate) struct InUse {
    blobs: BTreeSet<Digest>,
    /// If a version was ever published, also one that is removed.
    ever_published: bool,
}

impl InUse {
    /// Fails at a broken document or entry.
    pub(crate) fn add(
        &mut self,
        packages: Vec<StoredPackage>,
        namespace: &Name,
    ) -> Result<(), CatalogError> {
        for StoredPackage { name, record } in packages {
            let (name, record) = record.map_err(|reason| CatalogError::BrokenEntry {
                namespace: namespace.to_string(),
                name,
                reason,
            })?;
            record.blobs(namespace, &name, &mut self.blobs)?;
            self.ever_published |= !record.versions.is_empty() || !record.removed.is_empty();
        }
        Ok(())
    }

    /// The blobs. In an index that never had a version, each blob would look
    /// unused. So it is an error: a wrong path must not empty the store.
    pub(crate) fn blobs(self, index: &str) -> Result<BTreeSet<Digest>, CatalogError> {
        if !self.ever_published {
            let missing = format!("no version was ever published in {index}");
            return Err(CatalogError::storage("read the index", missing));
        }
        Ok(self.blobs)
    }
}

/// The namespace of a folder of the index.
pub(crate) fn decode_namespace(folder: &str, path: &str) -> Result<Name, CatalogError> {
    decode_name(folder).ok_or_else(|| CatalogError::BrokenEntry {
        namespace: folder.to_string(),
        name: String::new(),
        reason: format!("{path} is not of the index"),
    })
}

/// A name as one part of a path or of an object key. Lowercase letters,
/// digits, `-`, `_` and inner dots stay; each other byte becomes `%XX`. So two
/// names stay different on a file system that ignores case or changes Unicode
/// forms, and no part starts with a dot.
pub(crate) fn encode_name(name: &Name) -> String {
    let bytes = name.as_str().as_bytes();
    let mut out = String::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        let inner = i > 0 && i + 1 < bytes.len();
        match b {
            b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => out.push(b as char),
            b'.' if inner => out.push('.'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The name that [`encode_name`] encoded. `None` for any other text.
pub(crate) fn decode_name(encoded: &str) -> Option<Name> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let [first, tail @ ..] = rest {
        if *first == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(*first);
            rest = tail;
        }
    }
    let name = Name::new(String::from_utf8(bytes).ok()?).ok()?;
    (encode_name(&name) == encoded).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_names_come_back_and_stay_different() {
        for (name, encoded) in [
            ("blur-2_x", "blur-2_x"),
            ("1.2.0", "1.2.0"),
            ("Blur", "%42lur"),
            (".hidden", "%2Ehidden"),
            ("end.", "end%2E"),
            ("1.0+b%", "1.0%2Bb%25"),
            ("é", "%C3%A9"),
        ] {
            let name = Name::new(name).unwrap();
            assert_eq!(encode_name(&name), encoded);
            assert_eq!(decode_name(encoded), Some(name));
        }
        for other in [
            "", "Blur", ".hidden", "%", "%4", "%zz", "%2f", "a%2Fb", "%+1",
        ] {
            assert_eq!(decode_name(other), None, "{other}");
        }
    }
}
