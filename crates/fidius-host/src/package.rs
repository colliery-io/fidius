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

//! Host-side package integration: manifest loading, discovery, and building.

use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
/// The types that the functions of this module take and give.
pub use fidius_core::package::{PackageError, PackageManifest};
use serde::de::DeserializeOwned;

/// Load and validate a package manifest against a host-defined schema.
///
/// This is the primary entry point for host applications working with packages.
/// The type parameter `M` is the host's metadata schema — if the manifest's
/// `[metadata]` section doesn't deserialize into `M`, this returns an error.
///
/// # Example
///
/// ```ignore
/// #[derive(Deserialize)]
/// struct MySchema {
///     category: String,
///     min_host_version: String,
/// }
///
/// let manifest = load_package_manifest::<MySchema>(Path::new("./packages/blur/"))?;
/// assert_eq!(manifest.metadata.category, "image-processing");
/// ```
pub fn load_package_manifest<M: DeserializeOwned>(
    dir: &Path,
) -> Result<PackageManifest<M>, PackageError> {
    fidius_core::package::load_manifest(dir)
}

/// Discover packages in a directory.
///
/// Scans `dir` for subdirectories containing a `package.toml` file.
/// Returns the paths to each package directory found.
pub fn discover_packages(dir: &Path) -> Result<Vec<PathBuf>, PackageError> {
    let mut packages = Vec::new();

    if !dir.is_dir() {
        return Ok(packages);
    }

    let entries = std::fs::read_dir(dir).map_err(PackageError::Io)?;

    for entry in entries {
        let entry = entry.map_err(PackageError::Io)?;
        let path = entry.path();
        if path.is_dir() && path.join("package.toml").exists() {
            packages.push(path);
        }
    }

    packages.sort();
    Ok(packages)
}

/// Verify a source package's signature against trusted public keys.
///
/// Recomputes the package digest from files on disk and verifies the
/// `package.sig` signature against the provided trusted keys.
///
/// # Errors
///
/// - `PackageError::SignatureNotFound` — if `package.sig` doesn't exist
/// - `PackageError::SignatureInvalid` — if no trusted key verifies the signature
pub fn verify_package(dir: &Path, trusted_keys: &[VerifyingKey]) -> Result<(), PackageError> {
    let sig_path = dir.join("package.sig");
    if !sig_path.exists() {
        return Err(PackageError::SignatureNotFound {
            path: dir.display().to_string(),
        });
    }

    let sig_bytes: [u8; 64] =
        std::fs::read(&sig_path)?
            .try_into()
            .map_err(|_| PackageError::SignatureInvalid {
                path: dir.display().to_string(),
            })?;

    let signature = Signature::from_bytes(&sig_bytes);
    let digest = fidius_core::package::package_digest(dir)?;

    for key in trusted_keys {
        if key.verify(&digest, &signature).is_ok() {
            return Ok(());
        }
    }

    Err(PackageError::SignatureInvalid {
        path: dir.display().to_string(),
    })
}

/// Extract a `.fid` archive and validate its contents.
///
/// Delegates to [`fidius_core::package::unpack_package`], which applies strict
/// safety defaults: entries with `..` components, absolute paths, symlinks, or
/// hardlinks are rejected, and the cumulative decompressed size is capped to
/// guard against decompression bombs. Emits a `tracing::warn!` if the unpacked
/// package has no `package.sig`.
///
/// For archives that legitimately exceed the default caps, call
/// [`fidius_core::package::unpack_package_with_options`] directly.
///
/// # Example
///
/// ```ignore
/// let pkg_dir = unpack_fid(Path::new("blur-filter-1.0.0.fid"), Path::new("./plugins/"))?;
/// let manifest = load_package_manifest::<MySchema>(&pkg_dir)?;
/// ```
pub fn unpack_fid(archive: &Path, dest: &Path) -> Result<PathBuf, PackageError> {
    let pkg_dir = fidius_core::package::unpack_package(archive, dest)?;

    if !pkg_dir.join("package.sig").exists() {
        #[cfg(feature = "tracing")]
        tracing::warn!(
            package = %pkg_dir.display(),
            "unpacked package is unsigned (no package.sig found)"
        );
    }

    Ok(pkg_dir)
}

/// Build a package by running `cargo build` inside the package directory.
///
/// Returns the path to the compiled cdylib of the package on success. It can be
/// outside the directory, when the package is in a workspace or cargo has a
/// different target directory.
///
/// This runs code of the author and of each dependency: build scripts and
/// macros.
pub fn build_package(dir: &Path, release: bool) -> Result<PathBuf, PackageError> {
    let mut cargo = cargo_in(dir)?;
    cargo.arg("build");
    if release {
        cargo.arg("--release");
    }
    run_build(cargo, dir)
}

/// Build verified source for `target`, in release mode, so that only the
/// package decides the result. [`build_package`] is for development.
///
/// - The output is in the folder `target` of the package, and nowhere else.
/// - A `Cargo.lock` in the package is used as it is. The build fails when it does
///   not match `Cargo.toml`.
/// - It fails when a `Cargo.toml` in a parent folder makes the package a part of
///   its workspace: that one would choose the versions and the settings.
/// - `RUSTFLAGS` of the environment has no effect.
///
/// Cargo also reads `.cargo/config.toml` in each parent folder. So nobody else
/// may write to those.
pub fn build_package_isolated(dir: &Path, target: &str) -> Result<PathBuf, PackageError> {
    let dir = dir.canonicalize().map_err(PackageError::Io)?;
    let mut metadata = cargo_in(&dir)?;
    metadata.args(["metadata", "--no-deps", "--format-version", "1"]);
    let metadata: serde_json::Value = serde_json::from_slice(&run(metadata)?)
        .map_err(|e| PackageError::BuildFailed(format!("cargo metadata: {e}")))?;
    let root = metadata["workspace_root"].as_str().unwrap_or_default();
    if Path::new(root) != dir {
        return Err(PackageError::BuildFailed(format!(
            "{} is a part of the workspace in {root}",
            dir.display()
        )));
    }

    let mut cargo = cargo_in(&dir)?;
    cargo.args(["build", "--release", "--target", target]);
    cargo.arg("--target-dir").arg(dir.join("target"));
    if dir.join("Cargo.lock").exists() {
        cargo.arg("--locked");
    }
    cargo.env_remove("RUSTFLAGS");
    cargo.env_remove("CARGO_ENCODED_RUSTFLAGS");
    run_build(cargo, &dir)
}

/// Cargo with the package as its current folder. It takes the
/// `.cargo/config.toml` and the `rust-toolchain.toml` from there.
fn cargo_in(dir: &Path) -> Result<std::process::Command, PackageError> {
    if !dir.join("Cargo.toml").exists() {
        return Err(PackageError::BuildFailed(format!(
            "Cargo.toml not found in {}",
            dir.display()
        )));
    }
    let mut cargo = std::process::Command::new("cargo");
    cargo.current_dir(dir);
    Ok(cargo)
}

/// The stdout of cargo. When it fails, the error has its stderr.
fn run(mut cargo: std::process::Command) -> Result<Vec<u8>, PackageError> {
    let output = cargo.output().map_err(PackageError::Io)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PackageError::BuildFailed(stderr.to_string()));
    }
    Ok(output.stdout)
}

fn run_build(mut cargo: std::process::Command, dir: &Path) -> Result<PathBuf, PackageError> {
    // On stdout, the files that cargo made. The errors stay text, on stderr.
    cargo.arg("--message-format=json-render-diagnostics");
    let stdout = run(cargo)?;
    let manifest = dir.join("Cargo.toml");
    let manifest = manifest.canonicalize().map_err(PackageError::Io)?;
    String::from_utf8_lossy(&stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .find_map(|message| cdylib_of(&message, &manifest))
        .ok_or_else(|| {
            PackageError::BuildFailed(format!(
                "the build made no cdylib of {}: set `crate-type = [\"cdylib\"]`",
                manifest.display()
            ))
        })
}

/// The cdylib in a message of cargo, when it is of the package with this
/// manifest. A dependency can make one too.
fn cdylib_of(message: &serde_json::Value, manifest: &Path) -> Option<PathBuf> {
    let of_package = message["reason"] == "compiler-artifact"
        && Path::new(message["manifest_path"].as_str()?)
            .canonicalize()
            .is_ok_and(|path| path == manifest);
    let kinds = message["target"]["crate_types"].as_array()?;
    if !of_package || !kinds.iter().any(|kind| kind == "cdylib") {
        return None;
    }
    let mut files = message["filenames"].as_array()?.iter();
    files.find_map(|file| {
        let file = Path::new(file.as_str()?);
        let dylib = file.extension()? == std::env::consts::DLL_EXTENSION;
        dylib.then(|| file.to_path_buf())
    })
}
