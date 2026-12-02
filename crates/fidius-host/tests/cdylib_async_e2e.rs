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

//! Host-side async calls to a native plugin (FIDIUS-A-0012, FIDIUS-T-0208):
//! `PluginHandle::call_method_async` over the plugin's async entry points,
//! and the blocking fallback.

#![cfg(feature = "async")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fidius_core::PluginError;
use fidius_host::{CallError, PluginHandle, PluginHost};
use fidius_test::dylib_fixture;

// Method indices of `AsyncWork` in tests/test-plugin-async.
const NAP: usize = 0;
const HOLD: usize = 1;
const HOLD_DROPPED: usize = 2;
const BOOM: usize = 3;
const FAIL: usize = 4;
const NAME: usize = 5;
const HOLD_STARTED: usize = 6;

fn handle() -> PluginHandle {
    let fixture = dylib_fixture(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/test-plugin-async"),
    )
    .build();
    let host = PluginHost::builder()
        .search_path(fixture.dir())
        .build()
        .unwrap();
    PluginHandle::from_loaded(host.load("AsyncWorkImpl").expect("load"))
}

fn flag(h: &PluginHandle, method: usize, id: u32) -> bool {
    h.call_method::<_, bool>(method, &(id,)).unwrap()
}

/// Wait until `flag(method, id)` is true, at most `limit`.
async fn wait_flag(h: &PluginHandle, method: usize, id: u32, limit: Duration, what: &str) {
    let t = Instant::now();
    while !flag(h, method, id) {
        assert!(t.elapsed() < limit, "{what} (id {id}) after {limit:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[test]
fn a_hundred_calls_in_flight_complete_on_a_host_runtime_with_two_workers() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let h = Arc::new(handle());
    let t = Instant::now();
    let results: Vec<u64> = rt.block_on(async {
        let calls = (0..100u64).map(|_| {
            let h = Arc::clone(&h);
            async move {
                h.call_method_async::<_, u64>(NAP, &(300u64,))
                    .await
                    .unwrap()
            }
        });
        futures::future::join_all(calls).await
    });
    let took = t.elapsed();
    assert!(results.iter().all(|v| *v == 300));
    // If each call held a host thread, two workers (and two blocking
    // threads) would need about 100 × 300 ms / 2 = 15 s.
    assert!(took < Duration::from_secs(3), "100 calls took {took:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn an_async_call_holds_no_host_thread_while_the_plugin_awaits() {
    // One host thread only. If the call held it, the ticker could not run.
    let h = handle();
    let ticks = Arc::new(AtomicU64::new(0));
    let t2 = Arc::clone(&ticks);
    let ticker = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            t2.fetch_add(1, Ordering::SeqCst);
        }
    });
    let v: u64 = h.call_method_async(NAP, &(400u64,)).await.unwrap();
    ticker.abort();
    assert_eq!(v, 400);
    let n = ticks.load(Ordering::SeqCst);
    // If the call held this one host thread, the ticker could not run at
    // all: 0 ticks. A few ticks prove it ran during the call. Not a count of
    // 400 / 10: the macOS CI runners' timers fire far later than 10 ms (6 and
    // 10 ticks seen at the v0.6.0 release).
    assert!(
        n >= 3,
        "the host thread ran only {n} ticks during the call"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_future_stops_the_plugin_task_at_its_next_await() {
    let h = handle();
    let id = 1001;
    // Boxed, so that `drop(call)` drops the future itself (a `pin!`ned
    // future would live to the end of the scope).
    let mut call = h.call_method_async::<_, u32>(HOLD, &(id,));
    // Run the call until it has started in the plugin. A cancel before the
    // plugin first polls the task drops it before its guard exists.
    tokio::select! {
        _ = &mut call => panic!("hold runs for 30 s"),
        _ = wait_flag(&h, HOLD_STARTED, id, Duration::from_secs(5), "hold did not start") => {}
    }
    assert!(!flag(&h, HOLD_DROPPED, id));
    drop(call); // the cancel
    wait_flag(
        &h,
        HOLD_DROPPED,
        id,
        Duration::from_secs(2),
        "the guard was not dropped",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_in_flight_keeps_the_instance_alive_after_the_handle_is_dropped() {
    let h = handle();
    let id = 2002;
    let h2 = handle();
    let task = tokio::spawn(async move { h2.call_method_async::<_, u32>(HOLD, &(id,)).await });
    wait_flag(
        &h,
        HOLD_STARTED,
        id,
        Duration::from_secs(5),
        "hold did not start",
    )
    .await;
    // Cancel: the task owns the handle h2 and the future; abort drops both,
    // while the plugin task still runs.
    task.abort();
    wait_flag(
        &h,
        HOLD_DROPPED,
        id,
        Duration::from_secs(2),
        "the guard was not dropped",
    )
    .await;
    // The library is still loaded and callable through another handle.
    let v: u64 = h.call_method_async(NAP, &(1u64,)).await.unwrap();
    assert_eq!(v, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_method_uses_the_blocking_fallback() {
    let h = handle();
    let name: String = h.call_method_async(NAME, &()).await.unwrap();
    assert_eq!(name, "async-work");
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_and_panics_are_the_same_call_errors_as_the_sync_call() {
    let h = handle();
    let async_err = h
        .call_method_async::<_, u32>(FAIL, &("nope".to_string(),))
        .await
        .unwrap_err();
    let sync_err = h
        .call_method::<_, u32>(FAIL, &("nope".to_string(),))
        .unwrap_err();
    match (&async_err, &sync_err) {
        (CallError::Plugin(a), CallError::Plugin(b)) => {
            assert_eq!(a, b);
            assert_eq!(*a, PluginError::new("WORK_FAIL", "nope"));
        }
        other => panic!("expected two plugin errors, got {other:?}"),
    }

    let async_panic = h.call_method_async::<_, u32>(BOOM, &()).await.unwrap_err();
    let sync_panic = h.call_method::<_, u32>(BOOM, &()).unwrap_err();
    match (&async_panic, &sync_panic) {
        (CallError::Panic(a), CallError::Panic(b)) => {
            assert_eq!(a, "async boom");
            assert_eq!(b, "async boom");
        }
        other => panic!("expected two panics, got {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn the_sync_call_of_an_async_method_inside_a_host_tokio_runtime() {
    // Records today's behaviour (an open point of FIDIUS-A-0012): the sync
    // shim's `block_on` runs on the plugin's own tokio copy, so it does not
    // see the host's runtime context and does not panic. It blocks this host
    // thread for the call.
    let h = handle();
    let t = Instant::now();
    let v: u64 = h.call_method(NAP, &(50u64,)).unwrap();
    assert_eq!(v, 50);
    assert!(t.elapsed() >= Duration::from_millis(50));
}
