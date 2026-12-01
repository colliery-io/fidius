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

//! Per-dylib async runtime for plugin methods.
//!
//! When the `async` feature is enabled, this module provides a tokio runtime
//! shared across all plugin implementations in the dylib. It starts at the
//! first async call. The generated sync shims call [`block_on`] for async
//! methods.
//!
//! The runtime can stop and start again (FIDIUS-T-0220): [`stop_runtime`],
//! behind the optional `fidius_stop_async_runtime` export, stops it and joins
//! its threads, so that the host can unload the library. The next async call
//! starts a new runtime with the same worker count.
//!
//! It also runs the native async entry points (FIDIUS-A-0012, FIDIUS-T-0207):
//! [`start_send`] or [`start_local`] starts a call and gives a handle; the
//! completion callback fires exactly once, after the task has stopped;
//! [`async_drop`] is the host's last use of the handle, and cancels a call
//! that still runs.
//!
//! The runtime's worker count (FIDIUS-T-0209) is, in this order: the host's
//! value (the `fidius_set_async_workers` export, [`set_host_workers`]), the
//! plugin author's default (`fidius_plugin_registry!(async_workers = N)`,
//! [`set_author_workers`]), or 1. It is fixed when the runtime starts, at the
//! first async call.

/// The most worker threads a plugin runtime may have.
pub const MAX_ASYNC_WORKERS: u32 = 256;

/// [`set_host_workers`]: the value is in effect.
pub const WORKERS_OK: i32 = 0;
/// [`set_host_workers`]: 0, or more than [`MAX_ASYNC_WORKERS`].
pub const WORKERS_INVALID: i32 = -1;
/// [`set_host_workers`]: the runtime already runs with a different count.
pub const WORKERS_TOO_LATE: i32 = -2;

#[derive(Default)]
struct WorkerConfig {
    author: Option<u32>,
    host: Option<u32>,
    /// The count the runtime was built with; `None` until it starts.
    built: Option<u32>,
}

static WORKER_CONFIG: std::sync::Mutex<WorkerConfig> = std::sync::Mutex::new(WorkerConfig {
    author: None,
    host: None,
    built: None,
});

fn worker_config() -> std::sync::MutexGuard<'static, WorkerConfig> {
    WORKER_CONFIG.lock().unwrap_or_else(|e| e.into_inner())
}

/// The plugin author's default worker count. Called by
/// `fidius_plugin_registry!(async_workers = N)` when the host reads the
/// registry; the macro checks `N` at compile time.
#[doc(hidden)]
pub fn set_author_workers(n: u32) {
    if (1..=MAX_ASYNC_WORKERS).contains(&n) {
        worker_config().author = Some(n);
    }
}

/// The host's worker count, behind the `fidius_set_async_workers` export.
/// Gives [`WORKERS_OK`], [`WORKERS_INVALID`] or [`WORKERS_TOO_LATE`]. After
/// the runtime has started, the same count is accepted and a different one
/// is refused.
pub fn set_host_workers(n: u32) -> i32 {
    if !(1..=MAX_ASYNC_WORKERS).contains(&n) {
        return WORKERS_INVALID;
    }
    let mut cfg = worker_config();
    match cfg.built {
        Some(built) if built != n => WORKERS_TOO_LATE,
        _ => {
            cfg.host = Some(n);
            WORKERS_OK
        }
    }
}

/// The worker count the runtime runs with, or `None` before it starts.
pub fn workers_in_effect() -> Option<u32> {
    worker_config().built
}

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The dylib's runtime, while it runs. A slot, not a `LazyLock`, so that
/// [`stop_runtime`] can take it out and a later call can start it again
/// (FIDIUS-T-0220).
///
/// Who holds what: a host thread inside [`block_on`] holds a clone of the
/// `Arc`, taken under the lock, so [`stop_runtime`] sees it in the strong
/// count. Runtime threads hold only a `Handle`; the runtime is never dropped
/// on one of them.
static RUNTIME: std::sync::Mutex<Option<Arc<tokio::runtime::Runtime>>> =
    std::sync::Mutex::new(None);

/// Threads of this dylib's runtimes that have started and not yet stopped.
static LIVE_THREADS: AtomicUsize = AtomicUsize::new(0);

/// A stop timed out once: some thread of an old runtime may still run, and
/// nothing can join it now. [`stop_runtime`] never reports a stop again.
static STOP_FAILED: AtomicBool = AtomicBool::new(false);

/// Serializes [`stop_runtime`] calls.
static STOPPING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn runtime_slot() -> std::sync::MutexGuard<'static, Option<Arc<tokio::runtime::Runtime>>> {
    RUNTIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// The running runtime; starts it on first use, and again after a stop.
/// Its worker count is fixed the first time and kept after a stop.
fn runtime() -> Arc<tokio::runtime::Runtime> {
    let mut slot = runtime_slot();
    if let Some(rt) = slot.as_ref() {
        return Arc::clone(rt);
    }
    let workers = {
        let mut cfg = worker_config();
        let workers = cfg.built.or(cfg.host).or(cfg.author).unwrap_or(1);
        cfg.built = Some(workers);
        workers
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers as usize)
        .on_thread_start(|| {
            LIVE_THREADS.fetch_add(1, Ordering::SeqCst);
        })
        .on_thread_stop(|| {
            LIVE_THREADS.fetch_sub(1, Ordering::SeqCst);
        })
        .enable_all()
        .build()
        .expect("failed to create fidius async runtime");
    let rt = Arc::new(rt);
    *slot = Some(Arc::clone(&rt));
    rt
}

/// A handle to the dylib's runtime; starts it if it is not running.
pub fn handle() -> tokio::runtime::Handle {
    runtime().handle().clone()
}

/// Run `fut` to its end on the calling thread, with the dylib's runtime
/// (started if it is not running). The generated sync shim of an `async fn`
/// calls this. While it runs, [`stop_runtime`] waits.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    let rt = runtime();
    rt.block_on(fut)
}

/// [`stop_runtime`]: the runtime is stopped and each of its threads has
/// ended, or it never started.
pub const RUNTIME_STOPPED: i32 = 0;
/// [`stop_runtime`]: a thread may still run code of this dylib. Do not
/// unload it.
pub const RUNTIME_TIMED_OUT: i32 = -1;

/// Stop the dylib's runtime, behind the optional `fidius_stop_async_runtime`
/// export (FIDIUS-T-0220). A host calls it before it unloads the library.
///
/// It waits up to `timeout` for each `block_on` in progress to return, then
/// takes the runtime out and shuts it down: tasks are dropped at their next
/// await point, and the threads must end within the rest of `timeout`.
///
/// Gives [`RUNTIME_STOPPED`] only when no thread of a runtime of this dylib
/// still runs and no `block_on` is in progress (or the runtime never
/// started). Else [`RUNTIME_TIMED_OUT`]: a thread may still run code of the
/// dylib, so it must stay loaded. After one time-out it always gives
/// [`RUNTIME_TIMED_OUT`]: the threads of that runtime can no longer be
/// joined.
///
/// Called on a thread inside this runtime (a worker, a blocking thread, or
/// inside [`block_on`]), it does nothing and gives [`RUNTIME_TIMED_OUT`]: a
/// runtime cannot stop from inside itself.
///
/// The next async call after a stop starts a new runtime with the same
/// worker count.
///
/// The caller must make sure that no other call into the dylib is in
/// progress or starts during the stop. The stop leaves thread-locals of the
/// dylib on the calling thread: call it on a thread that ends before the
/// unload (glibc and macOS keep a library loaded while a thread with its
/// thread-local destructors lives).
pub fn stop_runtime(timeout: Duration) -> i32 {
    let _one_at_a_time = STOPPING.lock().unwrap_or_else(|e| e.into_inner());
    if STOP_FAILED.load(Ordering::SeqCst) || tokio::runtime::Handle::try_current().is_ok() {
        return RUNTIME_TIMED_OUT;
    }
    let deadline = Instant::now() + timeout;
    // Wait until no host thread is inside `block_on`. Clones are taken under
    // the lock, so the count cannot grow while it is held.
    let rt = loop {
        let mut slot = runtime_slot();
        match slot.as_ref() {
            None => break None,
            Some(rt) if Arc::strong_count(rt) == 1 => break slot.take(),
            Some(_) => {}
        }
        drop(slot);
        if Instant::now() >= deadline {
            return RUNTIME_TIMED_OUT;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    if let Some(rt) = rt {
        let rt = Arc::into_inner(rt).expect("the slot held the only reference");
        let limit = deadline.saturating_duration_since(Instant::now());
        let shutdown_started = Instant::now();
        // tokio joins every thread of the runtime when they all end within
        // `limit`, and none otherwise. It does not say which: a return
        // before the limit means they were joined.
        rt.shutdown_timeout(limit);
        if limit.is_zero() || shutdown_started.elapsed() >= limit {
            STOP_FAILED.store(true, Ordering::SeqCst);
            return RUNTIME_TIMED_OUT;
        }
    }
    if LIVE_THREADS.load(Ordering::SeqCst) != 0 {
        // A runtime started during the stop, against the contract.
        return RUNTIME_TIMED_OUT;
    }
    RUNTIME_STOPPED
}

use std::ffi::c_void;
use std::future::Future;
use std::sync::Mutex;

use crate::descriptor::AsyncCompletionFn;
use crate::status::{STATUS_CANCELLED, STATUS_PANIC};

/// What a finished async method gives: the output bytes and a status.
pub type Outcome = (Vec<u8>, i32);

/// How [`async_drop`] stops a call that still runs.
enum Stop {
    /// A `Send` future runs as a runtime task: abort it.
    Task(tokio::task::AbortHandle),
    /// A future that is not `Send` runs on a blocking thread: signal it.
    Signal(tokio::sync::oneshot::Sender<()>),
    /// Already stopped, or never started.
    Nothing,
}

/// The call handle the host holds. Owned by the host; freed by
/// [`async_drop`].
struct Call {
    stop: Mutex<Stop>,
}

/// The host's completion target. The host promises that `ctx` stays valid
/// until the completion, and that `f` is safe to call from any thread.
struct Completion {
    f: AsyncCompletionFn,
    ctx: *mut c_void,
}

// SAFETY: see the contract of `AsyncCompletionFn`: the host gives a callback
// and a context that it allows on any plugin thread.
unsafe impl Send for Completion {}

impl Completion {
    /// Call the host once, then free the output.
    fn deliver(self, (bytes, status): Outcome) {
        let (ptr, len) = if status == STATUS_CANCELLED {
            (std::ptr::null(), 0)
        } else {
            (bytes.as_ptr(), bytes.len() as u32)
        };
        // A callback that unwinds aborts the process (extern "C"); the host
        // contract forbids it.
        unsafe { (self.f)(self.ctx, status, ptr, len) };
        drop(bytes);
    }
}

fn panic_outcome(payload: Box<dyn std::any::Any + Send>) -> Outcome {
    let msg = payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string());
    (
        crate::wire::serialize(&msg).unwrap_or_default(),
        STATUS_PANIC,
    )
}

fn into_handle(call: Call) -> *mut c_void {
    Box::into_raw(Box::new(call)) as *mut c_void
}

/// Start a call whose future is `Send`: it runs as a task of
/// the dylib's runtime, and a cancel aborts it at its next await point.
pub fn start_send<F>(fut: F, completion: AsyncCompletionFn, ctx: *mut c_void) -> *mut c_void
where
    F: Future<Output = Outcome> + Send + 'static,
{
    let target = Completion { f: completion, ctx };
    let rt = handle();
    let task = rt.spawn(fut);
    let call = Call {
        stop: Mutex::new(Stop::Task(task.abort_handle())),
    };
    // The watcher always runs to its end, so the completion fires exactly
    // once: with the result, the panic, or CANCELLED. The join handle
    // resolves only after the task is dropped, so plugin code of the call has
    // stopped when CANCELLED fires.
    rt.spawn(async move {
        let outcome = match task.await {
            Ok(outcome) => outcome,
            Err(e) if e.is_panic() => panic_outcome(e.into_panic()),
            Err(_) => (Vec::new(), STATUS_CANCELLED),
        };
        target.deliver(outcome);
    });
    into_handle(call)
}

/// Start a call whose future is not `Send`. Today's sync shim accepts such a
/// method, so the async entry point must too: the future is made and polled
/// on one blocking thread of the dylib's runtime, and a cancel drops it at its
/// next await point. The host thread is still never held.
pub fn start_local<M, F>(make: M, completion: AsyncCompletionFn, ctx: *mut c_void) -> *mut c_void
where
    M: FnOnce() -> F + Send + 'static,
    F: Future<Output = Outcome> + 'static,
{
    let target = Completion { f: completion, ctx };
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let call = Call {
        stop: Mutex::new(Stop::Signal(tx)),
    };
    let rt = handle();
    // The blocking thread holds a `Handle`, not the runtime: a runtime is
    // never dropped on one of its own threads.
    let inner = rt.clone();
    rt.spawn_blocking(move || {
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            inner.block_on(async move {
                let fut = make();
                tokio::select! {
                    biased;
                    _ = rx => None,
                    outcome = fut => Some(outcome),
                }
            })
        }));
        let outcome = match ran {
            Ok(Some(outcome)) => outcome,
            Ok(None) => (Vec::new(), STATUS_CANCELLED),
            Err(payload) => panic_outcome(payload),
        };
        target.deliver(outcome);
    });
    into_handle(call)
}

/// The host's last use of a call handle (the descriptor's `async_drop`).
/// Cancels the call if it still runs; the completion then fires with
/// `STATUS_CANCELLED` when the task has stopped. Safe to call after the
/// completion.
///
/// # Safety
///
/// `handle` must come from a start function of this plugin, and the host must
/// call this exactly once for it.
pub unsafe extern "C" fn async_drop(handle: *mut c_void) {
    if handle.is_null() {
        return;
    }
    let call = unsafe { Box::from_raw(handle as *mut Call) };
    let stop = std::mem::replace(
        &mut *call.stop.lock().unwrap_or_else(|e| e.into_inner()),
        Stop::Nothing,
    );
    match stop {
        Stop::Task(abort) => abort.abort(),
        Stop::Signal(tx) => {
            let _ = tx.send(());
        }
        Stop::Nothing => {}
    }
}

/// Picks [`start_send`] for a `Send` future and [`start_local`] otherwise,
/// at compile time (autoref specialization). Generated code only:
///
/// ```ignore
/// use fidius_core::async_runtime::{StartViaSend as _, StartViaLocal as _};
/// (&Starter::new(|| async move { ... })).start(completion, ctx)
/// ```
#[doc(hidden)]
pub struct Starter<M>(std::cell::Cell<Option<M>>);

impl<M> Starter<M> {
    pub fn new(make: M) -> Self {
        Starter(std::cell::Cell::new(Some(make)))
    }
    fn take(&self) -> M {
        self.0.take().expect("a Starter starts one call")
    }
}

#[doc(hidden)]
pub trait StartViaSend {
    fn start(&self, completion: AsyncCompletionFn, ctx: *mut c_void) -> *mut c_void;
}

impl<M, F> StartViaSend for Starter<M>
where
    M: FnOnce() -> F + Send + 'static,
    F: Future<Output = Outcome> + Send + 'static,
{
    fn start(&self, completion: AsyncCompletionFn, ctx: *mut c_void) -> *mut c_void {
        start_send((self.take())(), completion, ctx)
    }
}

#[doc(hidden)]
pub trait StartViaLocal {
    fn start(&self, completion: AsyncCompletionFn, ctx: *mut c_void) -> *mut c_void;
}

impl<M, F> StartViaLocal for &Starter<M>
where
    M: FnOnce() -> F + Send + 'static,
    F: Future<Output = Outcome> + 'static,
{
    fn start(&self, completion: AsyncCompletionFn, ctx: *mut c_void) -> *mut c_void {
        start_local(self.take(), completion, ctx)
    }
}
