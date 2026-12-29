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

//! A publish of a folder does its steps in this order: prepare, sign, pack
//! (FIDIUS-T-0232).
//!
//! Alone in its file: it puts a stand-in for pip on the `PATH` of the process.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

use async_trait::async_trait;
use fidius_catalog::{Catalog, FileBlobStore, FileIndex, Signer, SigningKey};

/// Keeps what it signs.
struct Recorder(SigningKey, Mutex<Vec<Vec<u8>>>);

#[async_trait]
impl Signer for Recorder {
    async fn sign_message(
        &self,
        message: &[u8],
    ) -> Result<[u8; 64], Box<dyn std::error::Error + Send + Sync>> {
        self.1.lock().unwrap().push(message.to_vec());
        self.0.sign_message(message).await
    }
}

#[tokio::test]
async fn the_signature_covers_the_dependencies() {
    let tmp = tempfile::TempDir::new().unwrap();
    // `python3 -m pip install -r <requirements> --target <dir> --quiet`
    let python = tmp.path().join("bin/python3");
    std::fs::create_dir(tmp.path().join("bin")).unwrap();
    std::fs::write(
        &python,
        "#!/bin/sh\nmkdir -p \"$7\"\necho 'x = 1' > \"$7/dep.py\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&python, PermissionsExt::from_mode(0o755)).unwrap();
    let mut path = vec![tmp.path().join("bin")];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    std::env::set_var("PATH", std::env::join_paths(path).unwrap());

    let package = tmp.path().join("package");
    std::fs::create_dir(&package).unwrap();
    std::fs::write(
        package.join("package.toml"),
        "[package]\nname = \"blur\"\nversion = \"1.0.0\"\ninterface = \"i\"\n\
         interface_version = 1\nruntime = \"python\"\n[metadata]\n\
         [python]\nentry_module = \"blur\"\n",
    )
    .unwrap();
    std::fs::write(package.join("blur.py"), "import dep\n").unwrap();
    std::fs::write(package.join("requirements.txt"), "dep==1.0\n").unwrap();

    let signer = Recorder(SigningKey::from_bytes(&[1; 32]), Mutex::default());
    let catalog = Catalog::builder()
        .namespace("ns")
        .index(FileIndex::new(tmp.path().join("index")))
        .blobs(FileBlobStore::new(tmp.path().join("blobs")))
        .cache(tmp.path().join("cache"))
        .author_keys([signer.0.verifying_key()])
        .build()
        .unwrap();
    let publication = catalog
        .publish_folder::<serde_json::Value>(&package, Some(&signer))
        .await
        .unwrap();
    // The folder of the author is the same.
    assert!(!package.join("vendor").exists());
    assert!(!package.join("package.sig").exists());

    // What a host fetches has the dependencies, and verifies.
    let fetched = catalog
        .fetch("blur", "1.0.0", tmp.path().join("source"))
        .await
        .unwrap();
    assert!(fetched.dir.join("vendor/dep.py").exists());
    // One signature, over the digest with the dependencies.
    let signed = signer.1.into_inner().unwrap();
    assert_eq!(signed, [publication.digest.as_bytes().to_vec()]);
}
