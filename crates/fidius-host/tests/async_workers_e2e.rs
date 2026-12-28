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

//! The worker count of a native plugin's async runtime (FIDIUS-T-0209): the
//! host's value, else the author's default, else 1.
//!
//! A plugin's runtime is process-wide state of its library. Each test loads
//! its own copy of the library file, so each copy has its own runtime.

use std::path::{Path, PathBuf};

use fidius_host::{LoadError, PluginHandle, PluginHost};
use fidius_test::dylib_fixture;

fn fixture(name: &str) -> PathBuf {
    dylib_fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests")
            .join(name),
    )
    .build()
    .dylib_path()
    .to_path_buf()
}

/// A fresh copy of the library in its own directory: a new runtime.
fn copy_of(dylib: &Path) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::copy(dylib, dir.path().join(dylib.file_name().unwrap())).unwrap();
    dir
}

fn lib_in(dir: &Path) -> PathBuf {
    std::fs::read_dir(dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
}

/// Call the plugin's `fidius_set_async_workers` with `n` and give its status.
/// After the runtime has started, 0 means "runs with n", -2 "runs with
/// another count".
fn probe(dir: &Path, n: u32) -> i32 {
    let lib = unsafe { libloading::Library::new(lib_in(dir)) }.unwrap();
    let set: libloading::Symbol<unsafe extern "C" fn(u32) -> i32> =
        unsafe { lib.get(b"fidius_set_async_workers") }.unwrap();
    unsafe { set(n) }
}

fn host(dir: &Path, workers: Option<u32>) -> PluginHost {
    let b = PluginHost::builder().search_path(dir);
    match workers {
        Some(n) => b.async_workers(n),
        None => b,
    }
    .build()
    .unwrap()
}

/// Load `plugin` and call its async method through the sync shim, which
/// starts the runtime. Keep the handle while the test probes: when the last
/// reference drops, the runtime is stopped and the library unloaded
/// (FIDIUS-T-0220).
#[must_use]
fn start_runtime(dir: &Path, workers: Option<u32>, plugin: &str, method: usize) -> PluginHandle {
    let h = PluginHandle::from_loaded(host(dir, workers).load(plugin).expect("load")).unwrap();
    let v: u64 = h.call_method(method, &(1u64,)).expect("nap");
    assert_eq!(v, 1);
    h
}

/// `SoakSlow::nap` in `test-plugin-soak`; `Napper::nap` in the other fixture.
const SOAK_NAP: usize = 1;
const NAPPER_NAP: usize = 0;

#[test]
fn with_no_setting_the_runtime_has_one_worker() {
    let dir = copy_of(&fixture("test-plugin-soak"));
    let _h = start_runtime(dir.path(), None, "SoakSlowImpl", SOAK_NAP);
    assert_eq!(probe(dir.path(), 2), -2);
    assert_eq!(probe(dir.path(), 1), 0);
}

#[test]
fn the_host_sets_the_count_at_load() {
    let dir = copy_of(&fixture("test-plugin-soak"));
    let _h = start_runtime(dir.path(), Some(3), "SoakSlowImpl", SOAK_NAP);
    assert_eq!(probe(dir.path(), 1), -2);
    assert_eq!(probe(dir.path(), 3), 0);
}

#[test]
fn the_author_default_applies_without_a_host_value() {
    let dir = copy_of(&fixture("test-plugin-async-workers"));
    let _h = start_runtime(dir.path(), None, "NapperImpl", NAPPER_NAP);
    assert_eq!(probe(dir.path(), 1), -2);
    assert_eq!(probe(dir.path(), 2), 0);
}

#[test]
fn the_host_value_wins_over_the_author_default() {
    let dir = copy_of(&fixture("test-plugin-async-workers"));
    let _h = start_runtime(dir.path(), Some(3), "NapperImpl", NAPPER_NAP);
    assert_eq!(probe(dir.path(), 2), -2);
    assert_eq!(probe(dir.path(), 3), 0);
}

#[test]
fn a_plugin_without_the_export_loads_and_the_setting_is_skipped() {
    // test-plugin-hostcall is built without the `async` feature: no runtime,
    // no `fidius_set_async_workers` export.
    let dir = copy_of(&fixture("test-plugin-hostcall"));
    let lib = unsafe { libloading::Library::new(lib_in(dir.path())) }.unwrap();
    assert!(
        unsafe { lib.get::<unsafe extern "C" fn(u32) -> i32>(b"fidius_set_async_workers") }
            .is_err()
    );
    host(dir.path(), Some(2))
        .load("DeferrablePlugin")
        .expect("loads with the setting skipped");
}

#[test]
fn a_count_out_of_range_is_refused_at_load() {
    let dir = copy_of(&fixture("test-plugin-soak"));
    for bad in [0, 257] {
        match host(dir.path(), Some(bad)).load("SoakSlowImpl") {
            Err(LoadError::AsyncWorkersRefused { requested, reason }) => {
                assert_eq!(requested, bad);
                assert!(reason.contains("from 1 to 256"), "{reason}");
            }
            other => panic!("expected AsyncWorkersRefused, got {:?}", other.map(|_| ())),
        }
    }
}

#[test]
fn a_different_count_after_the_runtime_started_is_refused_with_a_clear_error() {
    let dir = copy_of(&fixture("test-plugin-soak"));
    let _h = start_runtime(dir.path(), None, "SoakSlowImpl", SOAK_NAP); // runs with 1
    match host(dir.path(), Some(4)).load("SoakSlowImpl") {
        Err(e @ LoadError::AsyncWorkersRefused { .. }) => {
            assert!(
                e.to_string()
                    .contains("already runs with a different count"),
                "{e}"
            );
        }
        other => panic!("expected AsyncWorkersRefused, got {:?}", other.map(|_| ())),
    }
    // The same count again is fine: a second load of the library works.
    host(dir.path(), Some(1))
        .load("SoakSlowImpl")
        .expect("same count loads");
}
