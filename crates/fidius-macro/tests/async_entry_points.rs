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

//! Native async entry points (FIDIUS-A-0012, FIDIUS-T-0207): start, the
//! completion callback, and `async_drop`, called through the descriptor as a
//! host does.

extern crate fidius_core as fidius;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fidius_core::descriptor::{PluginDescriptor, ABI_VERSION};
use fidius_core::status::{STATUS_CANCELLED, STATUS_OK, STATUS_PANIC, STATUS_PLUGIN_ERROR};
use fidius_core::PluginError;
use fidius_macro::{plugin_impl, plugin_interface};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
#[allow(async_fn_in_trait)]
pub trait Worker: Send + Sync {
    /// Sync; has no async entry point.
    fn name(&self) -> String;
    /// Awaits a timer for `ms`.
    async fn nap(&self, ms: u64) -> u64;
    /// Holds a guard, then awaits for a long time: for cancel.
    async fn hold(&self, id: u32) -> u32;
    /// Returns at once: for the cancel/completion race.
    async fn quick(&self, x: u32) -> u32;
    /// Panics after an await.
    async fn boom(&self) -> u32;
    /// Fails with a plugin error.
    async fn fail(&self, msg: String) -> Result<u32, PluginError>;
    /// Holds an `Rc` across an await: its future is not `Send`.
    async fn local(&self, x: u32) -> u32;
}

/// Set when a `hold` guard is dropped.
static HOLD_DROPPED: AtomicBool = AtomicBool::new(false);

struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        HOLD_DROPPED.store(true, Ordering::SeqCst);
    }
}

pub struct WorkerImpl;

#[plugin_impl(Worker)]
impl Worker for WorkerImpl {
    fn name(&self) -> String {
        "worker".into()
    }

    async fn nap(&self, ms: u64) -> u64 {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        ms
    }

    async fn hold(&self, id: u32) -> u32 {
        let _g = Guard;
        tokio::time::sleep(Duration::from_secs(30)).await;
        id
    }

    async fn quick(&self, x: u32) -> u32 {
        x + 1
    }

    async fn boom(&self) -> u32 {
        tokio::task::yield_now().await;
        // `resume_unwind` skips the panic hook: no message in the test output.
        std::panic::resume_unwind(Box::new("async boom".to_string()));
    }

    async fn fail(&self, msg: String) -> Result<u32, PluginError> {
        tokio::task::yield_now().await;
        Err(PluginError::new("WORKER_FAIL", msg))
    }

    async fn local(&self, x: u32) -> u32 {
        let rc = std::rc::Rc::new(x);
        tokio::time::sleep(Duration::from_millis(5)).await;
        *rc * 2
    }
}

fidius_core::fidius_plugin_registry!();

use __fidius_Worker::{
    METHOD_BOOM, METHOD_FAIL, METHOD_HOLD, METHOD_LOCAL, METHOD_NAME, METHOD_NAP, METHOD_QUICK,
};

fn desc() -> &'static PluginDescriptor {
    let reg = fidius_core::registry::get_registry();
    unsafe { &**reg.descriptors }
}

/// What one completion callback saw.
#[derive(Debug, Clone)]
struct Done {
    status: i32,
    out: Option<Vec<u8>>,
    hold_dropped: bool,
}

/// The host side of one call: counts completions and records them.
struct Rec {
    calls: AtomicU32,
    tx: Mutex<mpsc::Sender<Done>>,
}

unsafe extern "C" fn on_done(ctx: *mut c_void, status: i32, out_ptr: *const u8, out_len: u32) {
    let rec = unsafe { &*(ctx as *const Rec) };
    rec.calls.fetch_add(1, Ordering::SeqCst);
    let out = (!out_ptr.is_null())
        .then(|| unsafe { std::slice::from_raw_parts(out_ptr, out_len as usize) }.to_vec());
    let _ = rec.tx.lock().unwrap().send(Done {
        status,
        out,
        hold_dropped: HOLD_DROPPED.load(Ordering::SeqCst),
    });
}

/// A started call: its handle, its recorder, and the receiver.
struct Started {
    handle: *mut c_void,
    rec: &'static Rec,
    rx: mpsc::Receiver<Done>,
}

fn start<A: serde::Serialize>(index: usize, args: &A) -> Started {
    let d = desc();
    let entry = unsafe { d.async_methods() }
        .iter()
        .find(|e| e.method_index as usize == index)
        .expect("async entry for the method");
    let input = fidius_core::wire::serialize(args).unwrap();
    let (tx, rx) = mpsc::channel();
    let rec: &'static Rec = Box::leak(Box::new(Rec {
        calls: AtomicU32::new(0),
        tx: Mutex::new(tx),
    }));
    // A zero-config plugin: one instance for the test process.
    static INSTANCE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let inst =
        *INSTANCE.get_or_init(|| unsafe { (d.construct.unwrap())(std::ptr::null(), 0) } as usize);
    let handle = unsafe {
        (entry.start)(
            inst as *mut c_void,
            input.as_ptr(),
            input.len() as u32,
            on_done,
            rec as *const Rec as *mut c_void,
        )
    };
    drop(input); // the plugin decoded it already
    assert!(!handle.is_null());
    Started { handle, rec, rx }
}

fn drop_call(handle: *mut c_void) {
    unsafe { (desc().async_drop_fn().unwrap())(handle) };
}

fn wait(s: &Started) -> Done {
    s.rx.recv_timeout(Duration::from_secs(5))
        .expect("completion within 5 s")
}

#[test]
fn descriptor_lists_each_async_method_and_no_sync_one() {
    let d = desc();
    let mut idx: Vec<usize> = unsafe { d.async_methods() }
        .iter()
        .map(|e| e.method_index as usize)
        .collect();
    idx.sort();
    let mut want = vec![
        METHOD_NAP,
        METHOD_HOLD,
        METHOD_QUICK,
        METHOD_BOOM,
        METHOD_FAIL,
        METHOD_LOCAL,
    ];
    want.sort();
    assert_eq!(idx, want);
    assert!(!idx.contains(&METHOD_NAME));
    assert!(d.async_drop_fn().is_some());
}

#[test]
fn start_returns_at_once_and_the_completion_gives_the_result() {
    let t = Instant::now();
    let s = start(METHOD_NAP, &(300u64,));
    let started_in = t.elapsed();
    assert!(
        started_in < Duration::from_millis(100),
        "start took {started_in:?}"
    );
    let done = wait(&s);
    assert!(t.elapsed() >= Duration::from_millis(300));
    assert_eq!(done.status, STATUS_OK);
    let v: u64 = fidius_core::wire::deserialize(&done.out.unwrap()).unwrap();
    assert_eq!(v, 300);
    drop_call(s.handle);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        s.rec.calls.load(Ordering::SeqCst),
        1,
        "exactly one completion"
    );
}

#[test]
fn cancel_stops_the_task_at_its_await_and_runs_its_destructors() {
    let s = start(METHOD_HOLD, &(7u32,));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!HOLD_DROPPED.load(Ordering::SeqCst));
    let t = Instant::now();
    drop_call(s.handle);
    let done = wait(&s);
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "cancel took {:?}",
        t.elapsed()
    );
    assert_eq!(done.status, STATUS_CANCELLED);
    assert!(done.out.is_none(), "no output after a cancel");
    assert!(
        done.hold_dropped,
        "the guard was dropped before the completion fired"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(s.rec.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn a_cancel_that_races_the_completion_gives_exactly_one_completion() {
    let mut cancelled = 0;
    let mut finished = 0;
    let runs: Vec<Started> = (0..2000u32)
        .map(|i| {
            let s = start(METHOD_QUICK, &(i,));
            // Jitter so both orders occur: drop before the call ends, or after.
            if i % 2 == 1 {
                std::thread::sleep(Duration::from_micros((i % 100) as u64));
            }
            drop_call(s.handle);
            s
        })
        .collect();
    for (i, s) in runs.iter().enumerate() {
        let done = wait(s);
        match done.status {
            STATUS_OK => {
                let v: u32 = fidius_core::wire::deserialize(&done.out.unwrap()).unwrap();
                assert_eq!(v, i as u32 + 1);
                finished += 1;
            }
            STATUS_CANCELLED => {
                assert!(done.out.is_none());
                cancelled += 1;
            }
            other => panic!("status {other}"),
        }
    }
    std::thread::sleep(Duration::from_millis(100));
    for s in &runs {
        assert_eq!(
            s.rec.calls.load(Ordering::SeqCst),
            1,
            "exactly one completion"
        );
        assert!(s.rx.try_recv().is_err(), "no second completion");
    }
    println!("race: {finished} finished, {cancelled} cancelled");
    assert!(finished > 0 && cancelled > 0, "both orders must occur");
}

#[test]
fn a_panic_reaches_the_host_as_a_typed_status() {
    let s = start(METHOD_BOOM, &());
    let done = wait(&s);
    assert_eq!(done.status, STATUS_PANIC);
    let msg: String = fidius_core::wire::deserialize(&done.out.unwrap()).unwrap();
    assert_eq!(msg, "async boom");
    drop_call(s.handle);
}

#[test]
fn a_plugin_error_reaches_the_host_as_a_typed_error() {
    let s = start(METHOD_FAIL, &("nope".to_string(),));
    let done = wait(&s);
    assert_eq!(done.status, STATUS_PLUGIN_ERROR);
    let err: PluginError = fidius_core::wire::deserialize(&done.out.unwrap()).unwrap();
    assert_eq!(err.code, "WORKER_FAIL");
    assert_eq!(err.message, "nope");
    drop_call(s.handle);
}

#[test]
fn a_future_that_is_not_send_completes_and_cancels() {
    let s = start(METHOD_LOCAL, &(21u32,));
    let done = wait(&s);
    assert_eq!(done.status, STATUS_OK);
    let v: u32 = fidius_core::wire::deserialize(&done.out.unwrap()).unwrap();
    assert_eq!(v, 42);
    drop_call(s.handle);

    // Cancel before it ends: the local path stops at its next await.
    let s = start(METHOD_LOCAL, &(1u32,));
    drop_call(s.handle);
    let done = wait(&s);
    assert!(done.status == STATUS_CANCELLED || done.status == STATUS_OK);
}

#[test]
fn the_sync_shim_of_an_async_method_still_works() {
    let d = desc();
    let vtable = unsafe { &*(d.vtable as *const __fidius_Worker::Worker_VTable) };
    let input = fidius_core::wire::serialize(&(5u64,)).unwrap();
    let mut out_ptr: *mut u8 = std::ptr::null_mut();
    let mut out_len: u32 = 0;
    let inst = unsafe { (d.construct.unwrap())(std::ptr::null(), 0) };
    let status = unsafe {
        (vtable.nap)(
            inst,
            input.as_ptr(),
            input.len() as u32,
            &mut out_ptr,
            &mut out_len,
        )
    };
    assert_eq!(status, STATUS_OK);
    let v: u64 = fidius_core::wire::deserialize(unsafe {
        std::slice::from_raw_parts(out_ptr, out_len as usize)
    })
    .unwrap();
    assert_eq!(v, 5);
    unsafe { (d.free_buffer.unwrap())(out_ptr, out_len as usize) };
    unsafe { (d.destroy.unwrap())(inst) };
}

#[test]
fn a_descriptor_from_before_the_async_fields_reads_as_having_none() {
    // A 0.5.10 plugin's descriptor ends at `destroy`: model it by its size.
    let mut old: PluginDescriptor = unsafe { std::ptr::read(desc()) };
    old.descriptor_size = std::mem::offset_of!(PluginDescriptor, async_methods) as u32;
    assert!(unsafe { old.async_methods() }.is_empty());
    assert!(old.async_drop_fn().is_none());
}

#[test]
fn abi_version_and_interface_hash_do_not_change() {
    // ABI_VERSION follows the crate version (FIDIUS-A-0002); the async entry
    // points do not change it further.
    let major: u32 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap();
    let minor: u32 = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap();
    let expected = if major == 0 {
        minor * 100
    } else {
        major * 10000
    };
    assert_eq!(ABI_VERSION, expected);

    // The same shapes, sync: `async` is not part of the hash.
    #[plugin_interface(version = 1, buffer = PluginAllocated)]
    #[allow(async_fn_in_trait, dead_code)]
    pub trait SyncShape: Send + Sync {
        fn name(&self) -> String;
        fn nap(&self, ms: u64) -> u64;
        fn hold(&self, id: u32) -> u32;
        fn quick(&self, x: u32) -> u32;
        fn boom(&self) -> u32;
        fn fail(&self, msg: String) -> Result<u32, PluginError>;
        fn local(&self, x: u32) -> u32;
    }
    assert_eq!(
        __fidius_Worker::Worker_INTERFACE_HASH,
        __fidius_SyncShape::SyncShape_INTERFACE_HASH
    );
}
