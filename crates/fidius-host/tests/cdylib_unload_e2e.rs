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

//! A native plugin library whose async runtime started is stopped and
//! unloaded when the host drops it (FIDIUS-T-0220).
//!
//! A runtime is process-wide state of its library image, so each test loads
//! its own copy of the library file. Host-side calls run on a thread of their
//! own that ends before the check: glibc and macOS keep a library loaded while
//! a thread with its thread-local destructors lives, and the sync shim's
//! `block_on` sets plugin thread-locals on the calling thread.
//!
//! macOS: dyld never unloads an image that has thread-local variables, and
//! each Rust cdylib has them (checked on macOS 26.2: a C dylib with one
//! `__thread` variable stays loaded after `dlclose`, one without it does
//! not). So on macOS `dlclose` of a plugin is a no-op, and these tests check
//! the safe part there: the runtime stopped and each of its threads that ran
//! plugin code has ended. Elsewhere they also check the real unload: the
//! image is gone, and a reload starts its statics again.

#![cfg(all(feature = "async", unix))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fidius_host::{PluginHandle, PluginHost};
use fidius_test::dylib_fixture;

// Method indices of `Unloader` in tests/test-plugin-unload.
const BUMP: usize = 0;
const NAP: usize = 1;
const LOCAL_NAP: usize = 2;
const HOLD: usize = 3;
const HOLDS_STARTED: usize = 4;
const WEDGE: usize = 5;
const WORKERS: usize = 6;
const THREADS_SEEN: usize = 7;
const WEDGES_STARTED: usize = 8;

const PLUGIN: &str = "UnloaderImpl";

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

/// A copy of the library in a directory of its own: a separate image.
struct Copy {
    _dir: tempfile::TempDir,
    dir: PathBuf,
    lib: PathBuf,
}

fn copy_of(name: &str) -> Copy {
    let src = fixture(name);
    let tmp = tempfile::TempDir::new().unwrap();
    // The canonical path: the loader and `is_loaded` name the same file.
    let dir = tmp.path().canonicalize().unwrap();
    let lib = dir.join(src.file_name().unwrap());
    std::fs::copy(&src, &lib).unwrap();
    Copy {
        _dir: tmp,
        dir,
        lib,
    }
}

#[cfg(target_os = "macos")]
const RTLD_NOLOAD: i32 = 0x10;
#[cfg(not(target_os = "macos"))]
const RTLD_NOLOAD: i32 = 0x4;
const RTLD_LAZY: i32 = 0x1;

extern "C" {
    fn dlopen(path: *const std::ffi::c_char, mode: i32) -> *mut std::ffi::c_void;
    fn dlclose(handle: *mut std::ffi::c_void) -> i32;
}

/// Whether the image of `lib` is loaded in this process.
fn is_loaded(lib: &Path) -> bool {
    let c = std::ffi::CString::new(lib.as_os_str().as_encoded_bytes()).unwrap();
    let h = unsafe { dlopen(c.as_ptr(), RTLD_NOLOAD | RTLD_LAZY) };
    if h.is_null() {
        false
    } else {
        unsafe { dlclose(h) };
        true
    }
}

/// Wait until the image of `lib` is unloaded, at most `limit`.
fn unloaded_within(lib: &Path, limit: Duration) -> bool {
    let t = Instant::now();
    while is_loaded(lib) {
        if t.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// After the last drop: the library is unloaded (not on macOS: see the
/// module docs), and each runtime thread that ran plugin code has ended.
fn expect_stopped_and_unloaded(copy: &Copy, what: &str) {
    if cfg!(target_os = "macos") {
        assert!(is_loaded(&copy.lib), "{what}: macOS keeps it");
        // The same image again: read its thread marks, until the reaper
        // has stopped the runtime.
        let dir = copy.dir.clone();
        let ok = on_own_thread(move |_| {
            let h = load(&dir, None);
            let t = Instant::now();
            loop {
                let (marked, ended): (u64, u64) = h.call_method(THREADS_SEEN, &()).unwrap();
                if marked == ended {
                    return true;
                }
                if t.elapsed() > Duration::from_secs(10) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        assert!(ok, "{what}: a runtime thread still runs");
    } else {
        assert!(
            unloaded_within(&copy.lib, Duration::from_secs(10)),
            "{what}: the library is still loaded"
        );
    }
}

/// The value `bump` gives on the first call of a round: 1 on a fresh image.
/// On macOS the image stays (see the module docs), so the count goes on.
fn expect_fresh(first: u64, earlier_bumps: u64, what: &str) {
    if cfg!(target_os = "macos") {
        assert_eq!(first, earlier_bumps + 1, "{what}");
    } else {
        assert_eq!(first, 1, "{what}: the image was not fresh");
    }
}

fn load(dir: &Path, workers: Option<u32>) -> PluginHandle {
    let b = PluginHost::builder().search_path(dir);
    let host = match workers {
        Some(n) => b.async_workers(n),
        None => b,
    }
    .build()
    .unwrap();
    PluginHandle::from_loaded(host.load(PLUGIN).expect("load")).unwrap()
}

/// Run `f` on a thread of its own, with a host tokio runtime, and wait for
/// the thread to end.
fn on_own_thread<R: Send + 'static>(
    f: impl FnOnce(&tokio::runtime::Runtime) -> R + Send + 'static,
) -> R {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        f(&rt)
    })
    .join()
    .expect("host thread")
}

/// Call the plugin's `fidius_stop_async_runtime` on a thread of its own.
fn stop(lib: &Arc<fidius_host::PluginLibrary>, timeout_ms: u32) -> i32 {
    type StopFn = unsafe extern "C" fn(u32) -> i32;
    let f: StopFn = *unsafe { lib.get::<StopFn>(b"fidius_stop_async_runtime") }.unwrap();
    std::thread::spawn(move || unsafe { f(timeout_ms) })
        .join()
        .unwrap()
}

/// One round: load, call (async, cancelled, sync shim of an async method),
/// drop. Gives the value of `bump` at the start: 1 on a fresh image.
fn round(dir: PathBuf) -> u64 {
    on_own_thread(move |rt| {
        let h = Arc::new(load(&dir, None));
        let first: u64 = h.call_method(BUMP, &()).unwrap();
        rt.block_on(async {
            // Async, on a runtime task.
            let v: u64 = h.call_method_async(NAP, &(2u64,)).await.unwrap();
            assert_eq!(v, 2);
            // Async, a future that is not `Send` (a blocking thread).
            let v: u64 = h.call_method_async(LOCAL_NAP, &(2u64,)).await.unwrap();
            assert_eq!(v, 2);
            // Cancelled: once the call runs in the plugin, drop it.
            let before: u64 = h.call_method(HOLDS_STARTED, &()).unwrap();
            let call = Box::pin(h.call_method_async::<_, u64>(HOLD, &()));
            let call = tokio::spawn(call);
            let t = Instant::now();
            while h.call_method::<_, u64>(HOLDS_STARTED, &()).unwrap() == before {
                assert!(t.elapsed() < Duration::from_secs(5), "hold did not start");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            call.abort();
            let _ = call.await;
        });
        // The sync shim of an async method (`block_on` on this thread).
        let v: u64 = h.call_method(NAP, &(1u64,)).unwrap();
        assert_eq!(v, 1);
        // The cancelled call may still hold the instance; the last reference
        // drops here or in its completion callback, on a plugin thread.
        drop(h);
        first
    })
}

#[test]
fn a_library_is_loaded_called_dropped_and_reloaded_many_times() {
    let copy = copy_of("test-plugin-unload");
    let rounds: u64 = std::env::var("FIDIUS_UNLOAD_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(25);
    for i in 0..rounds {
        let first = round(copy.dir.clone());
        expect_stopped_and_unloaded(&copy, &format!("round {i}"));
        // A fresh image: the static counter starts again.
        expect_fresh(first, i, &format!("round {i}"));
    }
}

#[test]
fn a_stop_joins_the_runtime_threads_and_the_next_call_starts_it_again() {
    let copy = copy_of("test-plugin-unload");
    let dir = copy.dir.clone();
    on_own_thread(move |rt| {
        let loaded = PluginHost::builder()
            .search_path(&dir)
            .build()
            .unwrap()
            .load(PLUGIN)
            .unwrap();
        let lib = Arc::clone(&loaded.library);
        let h = PluginHandle::from_loaded(loaded).unwrap();
        // Before any call: never started.
        assert_eq!(stop(&lib, 1000), 0);
        rt.block_on(async {
            for _ in 0..3 {
                let n: u64 = h.call_method_async(WORKERS, &()).await.unwrap();
                assert_eq!(n, 2, "author default");
                let _: u64 = h.call_method_async(NAP, &(1u64,)).await.unwrap();
                let _: u64 = h.call_method_async(LOCAL_NAP, &(1u64,)).await.unwrap();
                let (marked, ended): (u64, u64) = h.call_method(THREADS_SEEN, &()).unwrap();
                assert!(marked > ended, "runtime threads run: {marked} {ended}");

                assert_eq!(stop(&lib, 5000), 0, "stopped");
                // Each runtime thread that ran plugin code has ended: its
                // thread-local destructor ran.
                let (marked, ended): (u64, u64) = h.call_method(THREADS_SEEN, &()).unwrap();
                assert_eq!(marked, ended, "all runtime threads ended");
                // A second stop: nothing runs.
                assert_eq!(stop(&lib, 1000), 0);
            }
        });
    });
}

#[test]
fn after_a_stop_the_runtime_starts_again_with_the_host_worker_count() {
    let copy = copy_of("test-plugin-unload");
    let dir = copy.dir.clone();
    on_own_thread(move |rt| {
        let loaded = PluginHost::builder()
            .search_path(&dir)
            .async_workers(3)
            .build()
            .unwrap()
            .load(PLUGIN)
            .unwrap();
        let lib = Arc::clone(&loaded.library);
        let h = PluginHandle::from_loaded(loaded).unwrap();
        rt.block_on(async {
            let n: u64 = h.call_method_async(WORKERS, &()).await.unwrap();
            assert_eq!(n, 3);
            assert_eq!(stop(&lib, 5000), 0);
            let n: u64 = h.call_method_async(WORKERS, &()).await.unwrap();
            assert_eq!(n, 3, "same count after a restart");
        });
        // A different count is still refused after the restart.
        type SetFn = unsafe extern "C" fn(u32) -> i32;
        let set: SetFn = *unsafe { lib.get::<SetFn>(b"fidius_set_async_workers") }.unwrap();
        assert_eq!(unsafe { set(2) }, -2);
        assert_eq!(unsafe { set(3) }, 0);
    });
}

#[test]
fn the_last_reference_dropped_in_a_completion_callback_unloads_the_library() {
    let copy = copy_of("test-plugin-unload");
    let dir = copy.dir.clone();
    for i in 0..10 {
        let dir = dir.clone();
        on_own_thread(move |rt| {
            let h = load(&dir, None);
            let first: u64 = h.call_method(BUMP, &()).unwrap();
            expect_fresh(first, i, &format!("round {i}"));
            let call = h.call_method_async::<_, u64>(NAP, &(50u64,));
            // The handle goes first: the call in flight holds the last
            // reference, and its completion callback drops it on a plugin
            // thread.
            drop(h);
            let v = rt.block_on(call).unwrap();
            assert_eq!(v, 50);
        });
        // The stop export refuses to run on a runtime thread, so a stop
        // also shows that it ran on a host thread.
        expect_stopped_and_unloaded(&copy, &format!("round {i}"));
    }
}

#[test]
fn a_runtime_that_does_not_stop_in_time_leaves_the_library_loaded() {
    let copy = copy_of("test-plugin-unload");
    let dir = copy.dir.clone();
    let t = Instant::now();
    on_own_thread(move |rt| {
        let h = load(&dir, None);
        assert_eq!(h.call_method::<_, u64>(BUMP, &()).unwrap(), 1);
        // A task stuck in sync code for 8 s; the stop's limit is 5 s.
        let v: u64 = rt
            .block_on(h.call_method_async(WEDGE, &(8000u64,)))
            .unwrap();
        assert_eq!(v, 8000);
        // Wait until the stuck task has really started. A stop drops a task
        // that has not started, so dropping too early would test the wrong
        // case (seen in CI on a Linux release build).
        let t0 = Instant::now();
        while h.call_method::<_, u64>(WEDGES_STARTED, &()).unwrap() == 0 {
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "the wedge task did not start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // The drop waits for the reaper: about 5 s.
        drop(h);
    });
    let waited = t.elapsed();
    assert!(
        waited >= Duration::from_secs(4),
        "the stop waited {waited:?}"
    );
    // Kept loaded (on macOS it always is: see the module docs).
    assert!(is_loaded(&copy.lib), "kept loaded");
    // A reload gets the same image: the static counter goes on.
    let dir = copy.dir.clone();
    let second = on_own_thread(move |_| load(&dir, None).call_method::<_, u64>(BUMP, &()).unwrap());
    assert_eq!(second, 2);
    // Let the stuck task end inside the loaded library.
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        is_loaded(&copy.lib),
        "still loaded for the rest of the process"
    );
}

#[test]
fn a_library_without_the_stop_export_unloads_as_before() {
    // test-plugin-hostcall has no `async` feature: no runtime, no export.
    let copy = copy_of("test-plugin-hostcall");
    {
        let lib = unsafe { libloading::Library::new(&copy.lib) }.unwrap();
        assert!(unsafe {
            lib.get::<unsafe extern "C" fn(u32) -> i32>(b"fidius_stop_async_runtime")
        }
        .is_err());
    }
    for i in 0..5 {
        let dir = copy.dir.clone();
        on_own_thread(move |_| {
            let host = PluginHost::builder().search_path(&dir).build().unwrap();
            let h =
                PluginHandle::from_loaded(host.load("DeferrablePlugin").expect("load")).unwrap();
            assert!(h.info().name == "DeferrablePlugin");
        });
        if cfg!(target_os = "macos") {
            assert!(is_loaded(&copy.lib), "round {i}: macOS keeps it");
        } else {
            assert!(
                unloaded_within(&copy.lib, Duration::from_secs(10)),
                "round {i}: still loaded"
            );
        }
    }
}

#[test]
fn two_loads_of_one_file_share_the_runtime_until_the_last_one_drops() {
    let copy = copy_of("test-plugin-unload");
    let dir = copy.dir.clone();
    on_own_thread(move |rt| {
        let first = load(&dir, None);
        let second = load(&dir, None);
        rt.block_on(async {
            let _: u64 = first.call_method_async(NAP, &(1u64,)).await.unwrap();
            // The first handle goes: the image and its runtime stay.
            drop(first);
            let v: u64 = second.call_method_async(NAP, &(1u64,)).await.unwrap();
            assert_eq!(v, 1);
            let (marked, ended): (u64, u64) = second.call_method(THREADS_SEEN, &()).unwrap();
            assert!(marked > ended, "the runtime still runs: {marked} {ended}");
        });
        drop(second);
    });
    expect_stopped_and_unloaded(&copy, "after the last drop");
}
