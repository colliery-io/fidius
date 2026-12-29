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

//! Which versions a package can have, and which one is the highest.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{CatalogError, Name, PackageId};

/// How the versions of a package look, and how they are ordered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    /// Semantic versions, such as `1.4.2` and `2.0.0-rc.1`. Semver gives no
    /// order to two versions that differ only in the build metadata, such as
    /// `1.0.0+a` and `1.0.0+b`. Here the metadata decides, so there is always
    /// one highest version.
    #[default]
    Semver,
    /// Whole numbers with no leading zero, such as `42`, up to `u64::MAX`.
    Increasing,
}

impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Semver => "semver",
            Self::Increasing => "increasing",
        })
    }
}

/// The version rules of a package. The author writes the version in
/// `package.toml`, and the catalog checks it at the publish.
///
/// The default is semver, not strict.
///
/// No signature covers these rules, or the list of the removed versions. A
/// person who can write to the storage can change them, as they can change the
/// active version.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Versioning {
    /// How a version looks.
    pub scheme: Scheme,
    /// If a new version must be higher than each earlier one, also than the
    /// removed ones. A removed version that does not fit the scheme, from
    /// before a change of the scheme, does not count. For semver, strict also
    /// refuses a fix for an old line, such as `1.2.5` after `2.0.0`.
    #[serde(default)]
    pub strict: bool,
}

/// The place of a version in the order of its scheme.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rank {
    Semver(semver::Version),
    Increasing(u64),
}

impl Rank {
    pub(crate) fn is_pre_release(&self) -> bool {
        matches!(self, Self::Semver(version) if !version.pre.is_empty())
    }
}

impl Versioning {
    /// Semantic versions.
    pub const fn semver() -> Self {
        Self {
            scheme: Scheme::Semver,
            strict: false,
        }
    }

    /// Whole numbers.
    pub const fn increasing() -> Self {
        Self {
            scheme: Scheme::Increasing,
            strict: false,
        }
    }

    /// Refuse a new version that is not higher than each earlier one.
    pub const fn strict(self) -> Self {
        Self {
            strict: true,
            ..self
        }
    }

    /// `None` when the version does not fit the scheme.
    pub(crate) fn rank(&self, version: &str) -> Option<Rank> {
        match self.scheme {
            Scheme::Semver => semver::Version::parse(version).ok().map(Rank::Semver),
            Scheme::Increasing => {
                let number: u64 = version.parse().ok()?;
                // `parse` also takes `+1` and `01`.
                (number.to_string() == version).then_some(Rank::Increasing(number))
            }
        }
    }

    fn require_rank(&self, name: &Name, version: &str) -> Result<Rank, CatalogError> {
        self.rank(version)
            .ok_or_else(|| CatalogError::VersionScheme {
                name: name.to_string(),
                version: version.to_string(),
                scheme: self.scheme,
            })
    }

    /// Check a version that is not published. For a
    /// [`CatalogIndex`](crate::CatalogIndex), in the step that adds it.
    /// `published` and `removed` have each version of the package. It fails
    /// with [`CatalogError::VersionRemoved`], [`CatalogError::VersionScheme`]
    /// or [`CatalogError::VersionNotHigher`].
    pub fn check_new<'a>(
        &self,
        id: &PackageId,
        published: impl IntoIterator<Item = &'a str>,
        removed: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), CatalogError> {
        let removed: Vec<_> = removed.into_iter().collect();
        if removed.contains(&id.version.as_str()) {
            return Err(CatalogError::VersionRemoved {
                id: Box::new(id.clone()),
            });
        }
        let new = self.require_rank(&id.name, id.version.as_str())?;
        if !self.strict {
            return Ok(());
        }
        // A removed version can be of an earlier scheme: it has no place here.
        let ranks = published
            .into_iter()
            .chain(removed)
            .filter_map(|version| Some((self.rank(version)?, version)));
        match ranks.max() {
            Some((highest, version)) if new <= highest => Err(CatalogError::VersionNotHigher {
                id: Box::new(id.clone()),
                highest: version.to_string(),
            }),
            _ => Ok(()),
        }
    }

    /// Check that a package with these published versions can get this
    /// versioning. For a [`CatalogIndex`](crate::CatalogIndex).
    pub fn check_published<'a>(
        &self,
        name: &Name,
        published: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), CatalogError> {
        for version in published {
            self.require_rank(name, version)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(version: &str) -> PackageId {
        PackageId {
            namespace: Name::new("ns").unwrap(),
            name: Name::new("blur").unwrap(),
            version: Name::new(version).unwrap(),
        }
    }

    #[test]
    fn a_version_fits_its_scheme() {
        for (versioning, good, bad) in [
            (
                Versioning::semver(),
                vec!["1.0.0", "0.0.0", "1.0.0-rc.1+b5"],
                vec!["1", "1.0", "v1.0.0", "01.0.0", "nightly"],
            ),
            (
                Versioning::increasing(),
                vec!["0", "42", "20261228120000", "18446744073709551615"],
                vec!["042", "+1", "-1", "1.0.0", "18446744073709551616", "a"],
            ),
        ] {
            for version in good {
                versioning.check_new(&id(version), [], []).unwrap();
            }
            for version in bad {
                let e = versioning.check_new(&id(version), [], []).unwrap_err();
                assert!(matches!(e, CatalogError::VersionScheme { .. }), "{e}");
                let text = e.to_string();
                assert!(text.contains(version), "{text}");
                assert!(text.contains(&versioning.scheme.to_string()), "{text}");
            }
        }
    }

    #[test]
    fn versions_have_an_order() {
        for (versioning, order) in [
            (
                Versioning::semver(),
                vec!["1.2.0", "1.10.0-rc.1", "1.10.0", "1.10.0+a", "1.10.0+b"],
            ),
            (Versioning::increasing(), vec!["9", "10", "100"]),
        ] {
            let ranks: Vec<_> = order.iter().map(|v| versioning.rank(v).unwrap()).collect();
            assert!(ranks.is_sorted_by(|a, b| a < b), "{order:?}");
        }
    }

    #[test]
    fn strict_needs_a_higher_version() {
        let strict = Versioning::increasing().strict();
        let check = |version: &str| strict.check_new(&id(version), ["9", "12"], ["10", "1.0.0"]);
        check("13").unwrap();
        for version in ["8", "11"] {
            let e = check(version).unwrap_err();
            assert!(
                matches!(&e, CatalogError::VersionNotHigher { highest, .. } if highest == "12"),
                "{e}"
            );
        }
        let e = strict.check_new(&id("9"), ["2"], ["10"]).unwrap_err();
        assert!(e.to_string().contains("version 10"), "{e}");
        let loose = Versioning::increasing();
        loose.check_new(&id("9"), ["12"], ["10"]).unwrap();
        // A removed version, whatever the rules are.
        for versioning in [strict, loose, Versioning::semver()] {
            let e = versioning.check_new(&id("10"), ["9"], ["10"]).unwrap_err();
            assert!(matches!(e, CatalogError::VersionRemoved { .. }), "{e}");
        }
    }
}
