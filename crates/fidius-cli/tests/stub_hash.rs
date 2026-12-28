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

//! The hash of a Python stub is the hash that the interface macro makes
//! (FIDIUS-T-0255). The two write a type with different code, so this compares
//! them on the same source, with the compiler that runs the test.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};

use assert_cmd::Command;
use fidius::PluginError;

include!("fixtures/stub_types.rs");

const HASHES: &[(&str, u64)] = &[
    ("T0", __fidius_T0::T0_INTERFACE_HASH),
    ("T1", __fidius_T1::T1_INTERFACE_HASH),
    ("T2", __fidius_T2::T2_INTERFACE_HASH),
    ("T3", __fidius_T3::T3_INTERFACE_HASH),
    ("T4", __fidius_T4::T4_INTERFACE_HASH),
    ("T5", __fidius_T5::T5_INTERFACE_HASH),
    ("T6", __fidius_T6::T6_INTERFACE_HASH),
    ("T7", __fidius_T7::T7_INTERFACE_HASH),
    ("T8", __fidius_T8::T8_INTERFACE_HASH),
    ("T9", __fidius_T9::T9_INTERFACE_HASH),
    ("T10", __fidius_T10::T10_INTERFACE_HASH),
    ("T11", __fidius_T11::T11_INTERFACE_HASH),
    ("T12", __fidius_T12::T12_INTERFACE_HASH),
    ("T13", __fidius_T13::T13_INTERFACE_HASH),
    ("T14", __fidius_T14::T14_INTERFACE_HASH),
    ("T15", __fidius_T15::T15_INTERFACE_HASH),
    ("T16", __fidius_T16::T16_INTERFACE_HASH),
    ("T17", __fidius_T17::T17_INTERFACE_HASH),
    ("T18", __fidius_T18::T18_INTERFACE_HASH),
    ("T19", __fidius_T19::T19_INTERFACE_HASH),
    ("T20", __fidius_T20::T20_INTERFACE_HASH),
    ("T21", __fidius_T21::T21_INTERFACE_HASH),
    ("T22", __fidius_T22::T22_INTERFACE_HASH),
];

#[test]
fn the_stub_has_the_hash_of_the_macro() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stub_types.rs");
    let tmp = tempfile::TempDir::new().unwrap();
    let mut wrong = Vec::new();
    for (name, hash) in HASHES {
        let stub = tmp.path().join("stub.py");
        Command::cargo_bin("fidius")
            .unwrap()
            .args([
                "python-stub",
                "--interface",
                source,
                "--trait-name",
                name,
                "--out",
            ])
            .arg(&stub)
            .assert()
            .success();
        let stub = std::fs::read_to_string(stub).unwrap();
        if !stub.contains(&format!("__interface_hash__ = {hash:#018x}\n")) {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "another hash for {wrong:?}");
}
