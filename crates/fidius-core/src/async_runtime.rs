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
//! When the `async` feature is enabled, this module provides a lazily-initialized
//! tokio runtime shared across all plugin implementations in the dylib.
//! The generated sync shims call `FIDIUS_RUNTIME.block_on(...)` for async methods.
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

/// The shared tokio runtime for this dylib.
///
/// Initialized on first use. One runtime per dylib, shared across all
/// plugin implementations. Its worker count: see the module docs.
pub static FIDIUS_RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> =
    std::sync::LazyLock::new(|| {
        let mut cfg = worker_config();
        let workers = cfg.host.or(cfg.author).unwrap_or(1);
        cfg.built = Some(workers);
        drop(cfg);
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers as usize)
            .enable_all()
            .build()
            .expect("failed to create fidius async runtime")
    });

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
/// [`FIDIUS_RUNTIME`], and a cancel aborts it at its next await point.
pub fn start_send<F>(fut: F, completion: AsyncCompletionFn, ctx: *mut c_void) -> *mut c_void
where
    F: Future<Output = Outcome> + Send + 'static,
{
    let target = Completion { f: completion, ctx };
    let task = FIDIUS_RUNTIME.spawn(fut);
    let call = Call {
        stop: Mutex::new(Stop::Task(task.abort_handle())),
    };
    // The watcher always runs to its end, so the completion fires exactly
    // once: with the result, the panic, or CANCELLED. The join handle
    // resolves only after the task is dropped, so plugin code of the call has
    // stopped when CANCELLED fires.
    FIDIUS_RUNTIME.spawn(async move {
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
/// on one blocking thread of [`FIDIUS_RUNTIME`], and a cancel drops it at its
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
    FIDIUS_RUNTIME.spawn_blocking(move || {
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            FIDIUS_RUNTIME.block_on(async move {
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
