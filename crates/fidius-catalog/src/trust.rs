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

//! The trust rules (FIDIUS-A-0014). Publish and load both use them.
//!
//! Authors sign packages, and builders sign builds. The storage is not
//! trusted: nothing here believes the index. Each check reads the bytes that
//! will load, and compares them with what a trusted key signed.

use std::fmt;
use std::fs;
use std::path::Path;

use async_trait::async_trait;
use bytes::Bytes;
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use fidius_core::package::{load_manifest, package_digest};
use serde::{Deserialize, Serialize};

use crate::files::failed;
use crate::{CatalogError, Digest, Manifest, Name, PackageId};

/// The value of `format` in `build.json`.
pub(crate) const BUILD_FORMAT: &str = "fidius-build-v1";

/// The signature of the author, in the package folder.
pub(crate) const PACKAGE_SIGNATURE: &str = "package.sig";

/// Signs with an Ed25519 key. The key can be in a key service: the catalog
/// sees the signature only.
///
/// A [`SigningKey`] in memory is a signer.
#[async_trait]
pub trait Signer: Send + Sync {
    /// The Ed25519 signature over exactly `message`.
    async fn sign_message(
        &self,
        message: &[u8],
    ) -> Result<[u8; 64], Box<dyn std::error::Error + Send + Sync>>;
}

#[async_trait]
impl Signer for SigningKey {
    async fn sign_message(
        &self,
        message: &[u8],
    ) -> Result<[u8; 64], Box<dyn std::error::Error + Send + Sync>> {
        Ok(ed25519_dalek::Signer::sign(self, message).to_bytes())
    }
}

/// `build.json`: what a builder says about a library that it built. The
/// builder signs the exact bytes of the file, as `build.sig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BuildStatement {
    /// [`BUILD_FORMAT`].
    pub(crate) format: String,
    /// The package name.
    pub(crate) package: Name,
    /// The package version.
    pub(crate) version: Name,
    /// The target triple, such as `aarch64-apple-darwin`.
    pub(crate) platform: String,
    /// The package digest of the source.
    pub(crate) source_digest: Digest,
    /// The digest of the library.
    pub(crate) library_digest: Digest,
    /// The fidius ABI version of the library.
    pub(crate) abi_version: u32,
}

impl BuildStatement {
    /// The bytes to sign and to store.
    pub(crate) fn to_json(&self) -> Result<Vec<u8>, CatalogError> {
        serde_json::to_vec_pretty(self).map_err(|e| CatalogError::storage("write build.json", e))
    }

    /// Read `build.json`, after [`Trust::verify`] passed its bytes.
    fn from_json(json: &[u8]) -> Result<Self, CatalogError> {
        // First, and without the other fields: a later format can have others.
        #[derive(Deserialize)]
        struct Format {
            format: String,
        }
        let invalid = |e: serde_json::Error| CatalogError::InvalidBuild {
            reason: e.to_string(),
        };
        let Format { format } = serde_json::from_slice(json).map_err(invalid)?;
        if format != BUILD_FORMAT {
            return Err(CatalogError::InvalidBuild {
                reason: format!("its format is '{format}', not '{BUILD_FORMAT}'"),
            });
        }
        serde_json::from_slice(json).map_err(invalid)
    }
}

/// A `build.json` and its `build.sig`.
#[derive(Debug, Clone)]
pub(crate) struct SignedBuild {
    /// The exact bytes of `build.json`.
    pub(crate) json: Bytes,
    /// `build.sig`. `None` only when the build never had one: a signature that
    /// the storage lost is an error for the caller.
    pub(crate) signature: Option<Bytes>,
}

impl SignedBuild {
    /// Sign a statement. With no signer, there is no signature.
    pub(crate) async fn new(
        statement: &BuildStatement,
        signer: Option<&dyn Signer>,
    ) -> Result<Self, CatalogError> {
        let json = statement.to_json()?;
        let signature = match signer {
            Some(signer) => Some(sign(signer, &json).await?),
            None => None,
        };
        Ok(Self {
            json: json.into(),
            signature,
        })
    }
}

pub(crate) async fn sign(signer: &dyn Signer, message: &[u8]) -> Result<Bytes, CatalogError> {
    let signature = signer.sign_message(message).await;
    let signature = signature.map_err(CatalogError::Signing)?;
    Ok(Bytes::copy_from_slice(&signature))
}

/// What a host needs a build to be: the package that it was asked for, and its
/// own platform and ABI version. A value from the index would prove nothing.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExpectedBuild<'a> {
    pub(crate) id: &'a PackageId,
    pub(crate) platform: &'a str,
    pub(crate) abi_version: u32,
}

impl fmt::Display for ExpectedBuild<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            id,
            platform,
            abi_version,
        } = self;
        write!(f, "the build of {id} for {platform}, ABI {abi_version}")
    }
}

/// The keys that a catalog trusts.
#[derive(Debug, Clone, Default)]
pub(crate) struct Trust {
    /// For packages only.
    pub(crate) authors: Vec<VerifyingKey>,
    /// For builds only.
    pub(crate) builders: Vec<VerifyingKey>,
    pub(crate) allow_unsigned: bool,
}

impl Trust {
    /// Fail when nothing could ever pass, so a host cannot forget the keys.
    pub(crate) fn check(&self) -> Result<(), CatalogError> {
        if self.authors.is_empty() && self.builders.is_empty() && !self.allow_unsigned {
            return Err(CatalogError::NoKeys);
        }
        Ok(())
    }

    /// Verify the package in `dir`: the signature of the author over the
    /// files, and then that it is the package `id`. Gives its manifest and its
    /// digest. Take the runtime and the capabilities from this manifest, not
    /// from the index.
    ///
    /// The signature does not cover the namespace.
    ///
    /// Nobody may change `dir` between this call and the load.
    pub(crate) fn verify_package(
        &self,
        dir: &Path,
        id: &PackageId,
    ) -> Result<(Manifest, Digest), CatalogError> {
        let what = || format!("the package {id}");
        refuse_uncovered(dir, dir)?;
        let digest = package_digest(dir).map_err(CatalogError::Package)?;
        let path = dir.join(PACKAGE_SIGNATURE);
        let signature = match fs::read(&path) {
            Ok(signature) => Some(signature),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(failed("read", &path)(e)),
        };
        self.verify(&self.authors, &digest, signature.as_deref(), what)?;

        // Only now: before, the bytes could be from anybody.
        let manifest: Manifest = load_manifest(dir).map_err(CatalogError::Package)?;
        let package = &manifest.package;
        require(what, "name", id.name.as_str(), &package.name)?;
        require(what, "version", id.version.as_str(), &package.version)?;
        Ok((manifest, Digest::from_bytes(digest)))
    }

    /// Verify a build: the signature of the builder over the bytes of
    /// `build.json`, and then that it names `expected` and `library`. Load
    /// exactly these bytes.
    ///
    /// It does not compare the source digest, which is in the result.
    pub(crate) fn verify_build(
        &self,
        build: &SignedBuild,
        library: &[u8],
        expected: ExpectedBuild<'_>,
    ) -> Result<BuildStatement, CatalogError> {
        let ExpectedBuild {
            id,
            platform,
            abi_version,
        } = expected;
        let what = || expected.to_string();
        self.verify(
            &self.builders,
            &build.json,
            build.signature.as_deref(),
            what,
        )?;

        // Only now: before, the bytes could be from anybody.
        let statement = BuildStatement::from_json(&build.json)?;
        require(
            what,
            "package",
            id.name.as_str(),
            statement.package.as_str(),
        )?;
        require(
            what,
            "version",
            id.version.as_str(),
            statement.version.as_str(),
        )?;
        require(what, "platform", platform, &statement.platform)?;
        require(what, "ABI version", &abi_version, &statement.abi_version)?;
        require(
            what,
            "library digest",
            &Digest::of(library),
            &statement.library_digest,
        )?;
        Ok(statement)
    }

    /// A missing signature passes only with `allow_unsigned`. A signature that
    /// is there must be of one of `keys`, always.
    fn verify(
        &self,
        keys: &[VerifyingKey],
        message: &[u8],
        signature: Option<&[u8]>,
        what: impl Fn() -> String,
    ) -> Result<(), CatalogError> {
        let Some(signature) = signature else {
            if self.allow_unsigned {
                return Ok(());
            }
            return Err(CatalogError::SignatureMissing { what: what() });
        };
        // Strict, unlike the checks of `fidius-host`: it also refuses weak keys
        // and a second form of a signature. What fidius signs passes both.
        let trusted = Signature::from_slice(signature).is_ok_and(|signature| {
            keys.iter()
                .any(|key| key.verify_strict(message, &signature).is_ok())
        });
        if trusted {
            return Ok(());
        }
        Err(CatalogError::SignatureInvalid { what: what() })
    }
}

/// Fail when a signed value is not the expected one.
pub(crate) fn require<T: PartialEq + ToString + ?Sized>(
    what: impl Fn() -> String,
    field: &'static str,
    expected: &T,
    got: &T,
) -> Result<(), CatalogError> {
    if expected == got {
        return Ok(());
    }
    Err(CatalogError::Mismatch {
        what: what(),
        field,
        expected: expected.to_string(),
        got: got.to_string(),
    })
}

/// Refuse a package with something that its digest leaves out or does not name
/// exactly. The digest skips each folder `target` and `.git`, each `*.sig` file
/// and each empty folder (Python can import one). A person who can write to the
/// storage could add these, and the signature of the author would still verify.
///
/// It must refuse each thing that `package_digest` skips.
fn refuse_uncovered(root: &Path, dir: &Path) -> Result<(), CatalogError> {
    let uncovered = |path: &Path| CatalogError::UncoveredFile {
        path: path
            .strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string(),
    };
    let mut empty = true;
    for item in fs::read_dir(dir).map_err(failed("read", dir))? {
        let item = item.map_err(failed("read", dir))?;
        let path = item.path();
        let kind = item.file_type().map_err(failed("read", &path))?;
        let file_name = item.file_name();
        // The digest replaces what is not UTF-8, and gives `a\b` as `a/b`.
        let name = file_name.to_str().filter(|name| !name.contains('\\'));
        let covered = match name {
            None => false,
            Some("target" | ".git") if kind.is_dir() => false,
            Some(PACKAGE_SIGNATURE) if dir == root => kind.is_file(),
            Some(name) => !name.ends_with(".sig") && (kind.is_file() || kind.is_dir()),
        };
        if !covered {
            return Err(uncovered(&path));
        }
        if kind.is_dir() {
            refuse_uncovered(root, &path)?;
        }
        empty = false;
    }
    if empty && dir != root {
        return Err(uncovered(dir));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLATFORM: &str = "x86_64-unknown-linux-gnu";
    const LIBRARY: &[u8] = b"the library";

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn id(name: &str, version: &str) -> PackageId {
        PackageId {
            namespace: Name::new("ns").unwrap(),
            name: Name::new(name).unwrap(),
            version: Name::new(version).unwrap(),
        }
    }

    /// Trusts author key 1 and builder key 2.
    fn trust() -> Trust {
        Trust {
            authors: vec![key(1).verifying_key()],
            builders: vec![key(2).verifying_key()],
            allow_unsigned: false,
        }
    }

    fn unsigned_allowed() -> Trust {
        Trust {
            allow_unsigned: true,
            ..trust()
        }
    }

    fn statement() -> BuildStatement {
        BuildStatement {
            format: BUILD_FORMAT.into(),
            package: Name::new("blur").unwrap(),
            version: Name::new("1.2.0").unwrap(),
            platform: PLATFORM.into(),
            source_digest: Digest::of(b"the source"),
            library_digest: Digest::of(LIBRARY),
            abi_version: 600,
        }
    }

    async fn signed(statement: &BuildStatement, seed: u8) -> SignedBuild {
        SignedBuild::new(statement, Some(&key(seed))).await.unwrap()
    }

    /// Sign any bytes with the trusted builder key.
    async fn signed_bytes(json: &str) -> SignedBuild {
        SignedBuild {
            json: Bytes::copy_from_slice(json.as_bytes()),
            signature: Some(sign(&key(2), json.as_bytes()).await.unwrap()),
        }
    }

    fn verify(trust: &Trust, build: &SignedBuild) -> Result<BuildStatement, CatalogError> {
        let id = id("blur", "1.2.0");
        let expected = ExpectedBuild {
            id: &id,
            platform: PLATFORM,
            abi_version: 600,
        };
        trust.verify_build(build, LIBRARY, expected)
    }

    #[tokio::test]
    async fn a_signed_build_verifies() {
        let build = signed(&statement(), 2).await;
        assert_eq!(verify(&trust(), &build).unwrap(), statement());
        // The fields of FIDIUS-A-0014, and an Ed25519 signature over the bytes.
        let json: serde_json::Value = serde_json::from_slice(&build.json).unwrap();
        let mut fields: Vec<_> = json.as_object().unwrap().keys().collect();
        fields.sort();
        assert_eq!(
            fields,
            [
                "abi_version",
                "format",
                "library_digest",
                "package",
                "platform",
                "source_digest",
                "version"
            ]
        );
        assert_eq!(json["format"], "fidius-build-v1");
        let signature = Signature::from_slice(build.signature.as_ref().unwrap()).unwrap();
        let key = key(2).verifying_key();
        key.verify_strict(&build.json, &signature).unwrap();
    }

    #[tokio::test]
    async fn each_wrong_field_fails() {
        let wrong = |field: &str, value: serde_json::Value| {
            let mut json = serde_json::to_value(statement()).unwrap();
            json[field] = value;
            serde_json::from_value::<BuildStatement>(json).unwrap()
        };
        for (statement, field) in [
            (wrong("package", "other".into()), "package"),
            (wrong("version", "1.2.1".into()), "version"),
            (wrong("platform", "aarch64-apple-darwin".into()), "platform"),
            (wrong("abi_version", 700.into()), "ABI version"),
            (
                wrong("library_digest", Digest::of(b"x").to_string().into()),
                "library digest",
            ),
        ] {
            // Also without a signature, when that is allowed.
            let unsigned = SignedBuild::new(&statement, None).await.unwrap();
            for (trust, build) in [
                (trust(), signed(&statement, 2).await),
                (unsigned_allowed(), unsigned),
            ] {
                let e = verify(&trust, &build).unwrap_err();
                assert!(
                    matches!(&e, CatalogError::Mismatch { field: f, .. } if *f == field),
                    "{field}: {e}"
                );
            }
        }
    }

    #[tokio::test]
    async fn the_signature_is_checked_before_the_file_is_read() {
        // Not JSON. With a bad signature, the error is about the signature.
        let mut build = signed_bytes("not json").await;
        let e = verify(&trust(), &build).unwrap_err();
        assert!(matches!(e, CatalogError::InvalidBuild { .. }), "{e}");
        build.signature = Some(Bytes::from_static(&[0; 64]));
        let e = verify(&trust(), &build).unwrap_err();
        assert!(matches!(e, CatalogError::SignatureInvalid { .. }), "{e}");
        build.signature = None;
        let e = verify(&trust(), &build).unwrap_err();
        assert!(matches!(e, CatalogError::SignatureMissing { .. }), "{e}");
    }

    #[tokio::test]
    async fn a_different_format_or_content_fails() {
        let good = serde_json::to_string(&statement()).unwrap();
        verify(&trust(), &signed_bytes(&good).await).unwrap();
        for (json, reason) in [
            (good.replace("build-v1", "build-v2"), "fidius-build-v2"),
            // A later format with fields that this one does not know.
            (r#"{"format":"fidius-build-v9","x":1}"#.into(), "v9"),
            (good.replace('{', r#"{"extra":1,"#), "extra"),
            (good.replace('{', r#"{"abi_version":700,"#), "duplicate"),
            (good.replace(r#""abi_version":600"#, r#""x":1"#), "x"),
            (good.replace("}", "} {}"), "trailing"),
            ("{}".into(), "format"),
        ] {
            let e = verify(&trust(), &signed_bytes(&json).await).unwrap_err();
            assert!(
                matches!(e, CatalogError::InvalidBuild { .. }),
                "{json}: {e}"
            );
            assert!(e.to_string().contains(reason), "{json}: {e}");
        }
    }

    #[tokio::test]
    async fn one_changed_byte_fails() {
        let good = signed(&statement(), 2).await;
        for i in 0..good.json.len() {
            let mut bytes = good.json.to_vec();
            bytes[i] ^= 1;
            let build = SignedBuild {
                json: bytes.into(),
                ..good.clone()
            };
            let e = verify(&trust(), &build).unwrap_err();
            assert!(
                matches!(e, CatalogError::SignatureInvalid { .. }),
                "{i}: {e}"
            );
        }
    }

    #[tokio::test]
    async fn an_author_key_does_not_verify_a_build() {
        let e = verify(&trust(), &signed(&statement(), 1).await).unwrap_err();
        assert!(matches!(e, CatalogError::SignatureInvalid { .. }), "{e}");
        // One key can be in both lists.
        let both = Trust {
            builders: trust().authors,
            ..trust()
        };
        verify(&both, &signed(&statement(), 1).await).unwrap();
    }

    #[tokio::test]
    async fn with_allow_unsigned_a_wrong_signature_still_fails() {
        let unsigned = SignedBuild::new(&statement(), None).await.unwrap();
        verify(&unsigned_allowed(), &unsigned).unwrap();
        let no_keys = Trust {
            allow_unsigned: true,
            ..Trust::default()
        };
        verify(&no_keys, &unsigned).unwrap();
        for (trust, signature) in [
            (unsigned_allowed(), signed(&statement(), 3).await.signature),
            (unsigned_allowed(), Some(Bytes::from_static(b"short"))),
            (unsigned_allowed(), Some(Bytes::new())),
            (no_keys, signed(&statement(), 2).await.signature),
        ] {
            let build = SignedBuild {
                signature,
                ..unsigned.clone()
            };
            let e = verify(&trust, &build).unwrap_err();
            assert!(matches!(e, CatalogError::SignatureInvalid { .. }), "{e}");
        }
    }

    #[test]
    fn a_catalog_needs_keys_or_the_opt_out() {
        let none = Trust::default();
        assert!(matches!(none.check(), Err(CatalogError::NoKeys)));
        trust().check().unwrap();
        Trust {
            allow_unsigned: true,
            ..none
        }
        .check()
        .unwrap();
    }

    /// A package in a folder, signed with key `seed`.
    fn package(seed: Option<u8>) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rs"), "code").unwrap();
        fs::write(
            dir.path().join("package.toml"),
            "[package]\nname = \"blur\"\nversion = \"1.2.0\"\ninterface = \"i\"\n\
             interface_version = 1\n[metadata]\n",
        )
        .unwrap();
        if let Some(seed) = seed {
            let digest = package_digest(dir.path()).unwrap();
            let signature = ed25519_dalek::Signer::sign(&key(seed), &digest);
            fs::write(dir.path().join("package.sig"), signature.to_bytes()).unwrap();
        }
        dir
    }

    #[test]
    fn a_signed_package_verifies() {
        let dir = package(Some(1));
        let (manifest, digest) = trust()
            .verify_package(dir.path(), &id("blur", "1.2.0"))
            .unwrap();
        assert_eq!(manifest.package.name, "blur");
        assert_eq!(digest.as_bytes(), &package_digest(dir.path()).unwrap());
    }

    #[test]
    fn a_package_that_does_not_verify_fails() {
        let blur = id("blur", "1.2.0");
        // A builder key, a key of nobody.
        for seed in [2, 3] {
            for trust in [trust(), unsigned_allowed()] {
                let e = trust.verify_package(package(Some(seed)).path(), &blur);
                assert!(matches!(e, Err(CatalogError::SignatureInvalid { .. })));
            }
        }
        // No signature.
        let e = trust().verify_package(package(None).path(), &blur);
        assert!(matches!(e, Err(CatalogError::SignatureMissing { .. })));
        unsigned_allowed()
            .verify_package(package(None).path(), &blur)
            .unwrap();
        // A changed file, and a new one.
        for file in ["src/lib.rs", "src/new.rs"] {
            let dir = package(Some(1));
            fs::write(dir.path().join(file), "evil").unwrap();
            let e = trust().verify_package(dir.path(), &blur);
            assert!(matches!(e, Err(CatalogError::SignatureInvalid { .. })));
        }
    }

    /// A signed package under a different name or version is a swap.
    #[test]
    fn a_signed_package_of_a_different_name_or_version_fails() {
        for (id, field) in [
            (id("sharpen", "1.2.0"), "name"),
            (id("blur", "1.3.0"), "version"),
        ] {
            for (trust, seed) in [(trust(), Some(1)), (unsigned_allowed(), None)] {
                let e = trust.verify_package(package(seed).path(), &id).unwrap_err();
                assert!(
                    matches!(&e, CatalogError::Mismatch { field: f, .. } if *f == field),
                    "{e}"
                );
            }
        }
    }

    /// The digest leaves these out, or gives them a different name.
    #[test]
    fn files_that_the_signature_does_not_cover_are_refused() {
        for file in [
            "target/evil.py",
            "src/target/evil.py",
            ".git/config",
            "src/evil.sig",
            "src/package.sig",
            #[cfg(unix)]
            "src\\evil.py",
        ] {
            let dir = package(Some(1));
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "evil").unwrap();
            for trust in [trust(), unsigned_allowed()] {
                let e = trust
                    .verify_package(dir.path(), &id("blur", "1.2.0"))
                    .unwrap_err();
                assert!(
                    matches!(e, CatalogError::UncoveredFile { .. }),
                    "{file}: {e}"
                );
            }
        }
    }

    /// The digest covers a file with these names.
    #[test]
    fn a_file_named_target_is_covered() {
        let dir = package(None);
        fs::write(dir.path().join("target"), "a file").unwrap();
        let blur = id("blur", "1.2.0");
        unsigned_allowed()
            .verify_package(dir.path(), &blur)
            .unwrap();
        let signed = package(Some(1));
        fs::write(signed.path().join("target"), "evil").unwrap();
        let e = trust().verify_package(signed.path(), &blur);
        assert!(matches!(e, Err(CatalogError::SignatureInvalid { .. })));
    }

    #[test]
    fn an_empty_folder_is_refused() {
        for folder in ["numpy", "src/a/b"] {
            let dir = package(Some(1));
            fs::create_dir_all(dir.path().join(folder)).unwrap();
            let e = trust().verify_package(dir.path(), &id("blur", "1.2.0"));
            assert!(
                matches!(e, Err(CatalogError::UncoveredFile { .. })),
                "{folder}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_a_package_is_refused() {
        let other = package(None);
        for (from, to) in [
            (other.path().join("src/lib.rs"), "link.rs"),
            (other.path().join("src"), "folder"),
        ] {
            let dir = package(Some(1));
            std::os::unix::fs::symlink(from, dir.path().join(to)).unwrap();
            let e = trust().verify_package(dir.path(), &id("blur", "1.2.0"));
            assert!(matches!(e, Err(CatalogError::UncoveredFile { .. })));
        }
    }

    /// The CLI of fidius 0.6.1 signed it (`fidius package sign`).
    #[test]
    fn a_package_signed_with_0_6_1_verifies() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/signed-by-0.6.1");
        let key: [u8; 32] = fs::read(fixture.join("author.public"))
            .unwrap()
            .try_into()
            .unwrap();
        let trust = Trust {
            authors: vec![VerifyingKey::from_bytes(&key).unwrap()],
            ..Trust::default()
        };
        trust
            .verify_package(&fixture.join("blur"), &id("blur", "1.2.0"))
            .unwrap();
    }
}
