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

//! A host that does not turn on a backend gets none of its dependencies.

use std::process::Command;

#[test]
fn the_default_build_has_no_storage_client() {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "-p", "fidius-catalog", "--edges", "normal"])
        .args(["--prefix", "none", "--format", "{p}"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let tree = String::from_utf8(output.stdout).unwrap();
    assert!(tree.contains("fidius-core "), "{tree}");
    for name in ["diesel", "deadpool", "pq-sys", "object_store", "reqwest"] {
        assert!(!tree.contains(name), "{name} is in the tree:\n{tree}");
    }
}
