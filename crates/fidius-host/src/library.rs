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

//! A loaded native plugin library, and its safe unload (FIDIUS-T-0220).
//!
//! A plugin built with the `async` feature runs a tokio runtime whose threads
//! run code from the library. Unloading the library while one of them runs
//! would crash. So the last drop of a [`PluginLibrary`] does not unload it in
//! place: it sends the library to one host "reaper" thread, which
//!
//! 1. calls the plugin's optional `fidius_stop_async_runtime` export (a
//!    plugin without it is unloaded as before),
//! 2. unloads the library when the runtime stopped and its threads ended,
//! 3. or keeps the library loaded for the rest of the process when the
//!    runtime did not stop within [`RUNTIME_STOP_TIME_LIMIT`], and logs why.
//!
//! The stop and the unload never run on a plugin thread: the last reference
//! can drop on one (a completion callback of an async call), but the reaper
//! is a host thread.
//!
//! The runtime belongs to the library's image, and two loads of one file in a
//! process share the image. So the reaper stops the runtime only when the
//! last [`PluginLibrary`] of that image drops; dropping another one only
//! closes its handle. A load of the image while its runtime stops waits for
//! the stop to end.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::mpsc;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use libloading::Library;

/// How long the reaper waits for a plugin's async runtime to stop.
const RUNTIME_STOP_TIME_LIMIT: Duration = Duration::from_secs(5);

/// `fidius_stop_async_runtime(timeout_ms) -> status` in the plugin.
type StopFn = unsafe extern "C" fn(u32) -> i32;
/// The status of a stop: stopped, and each thread of the runtime has ended.
const RUNTIME_STOPPED: i32 = 0;

/// A loaded native plugin library. Derefs to [`libloading::Library`].
///
/// Held in an `Arc` by [`LoadedLibrary`](crate::LoadedLibrary),
/// [`LoadedPlugin`](crate::LoadedPlugin) and each handle. When the last
/// reference drops, the library's async runtime is stopped and the library is
/// unloaded on a host thread (see the module docs).
///
/// The drop waits until the reaper is done with the library, so after a host
/// thread drops the last reference the library is unloaded (or kept, and
/// logged). A drop inside the completion callback of an async call, which
/// runs on a plugin thread, does not wait.
pub struct PluginLibrary {
    library: Option<Library>,
    path: String,
    /// The image this handle opens, if known.
    image: Option<usize>,
}

impl PluginLibrary {
    /// Wrap a library that has the `fidius_get_registry` export. Waits while
    /// the async runtime of the same image is being stopped.
    pub(crate) fn new(library: Library, path: String) -> Self {
        // The address of an export identifies the image while it is loaded.
        // SAFETY: only the address is read.
        let image = unsafe { library.get::<unsafe extern "C" fn()>(b"fidius_get_registry") }
            .ok()
            .map(|sym| *sym as usize);
        if let Some(key) = image {
            let mut images = images();
            while images.get(&key).is_some_and(|i| i.stopping) {
                images = images.wait(&IMAGES_CHANGED);
            }
            images.entry(key).or_default().handles += 1;
        }
        Self {
            library: Some(library),
            path,
            image,
        }
    }
}

impl Deref for PluginLibrary {
    type Target = Library;

    fn deref(&self) -> &Library {
        self.library
            .as_ref()
            .expect("a PluginLibrary holds its library until it drops")
    }
}

impl std::fmt::Debug for PluginLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginLibrary")
            .field("path", &self.path)
            .finish()
    }
}

impl Drop for PluginLibrary {
    fn drop(&mut self) {
        let Some(library) = self.library.take() else {
            return;
        };
        let wait = !in_plugin_callback();
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        let job = Job {
            library,
            path: std::mem::take(&mut self.path),
            image: self.image,
            done: wait.then_some(done_tx),
        };
        match reaper() {
            Some(tx) => {
                let sent = tx.lock().unwrap_or_else(|e| e.into_inner()).send(job);
                if let Err(mpsc::SendError(job)) = sent {
                    keep_loaded(job, "the reaper thread is gone");
                } else if wait {
                    // The reaper answers within the stop's time limit; the
                    // margin covers the unload itself.
                    let _ = done_rx.recv_timeout(RUNTIME_STOP_TIME_LIMIT * 2);
                }
            }
            None => keep_loaded(job, "the reaper thread could not start"),
        }
    }
}

/// One library to stop and unload.
struct Job {
    library: Library,
    path: String,
    image: Option<usize>,
    /// Told when the reaper is done, if the dropping thread waits.
    done: Option<mpsc::SyncSender<()>>,
}

/// The reaper's queue; the thread starts on the first drop.
fn reaper() -> Option<&'static Mutex<mpsc::Sender<Job>>> {
    static REAPER: OnceLock<Option<Mutex<mpsc::Sender<Job>>>> = OnceLock::new();
    REAPER
        .get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("fidius-reaper".into())
                .spawn(move || {
                    for job in rx {
                        reap(job);
                    }
                })
                .ok()
                .map(|_| Mutex::new(tx))
        })
        .as_ref()
}

/// The open [`PluginLibrary`] handles of each loaded image.
#[derive(Default)]
struct Image {
    handles: usize,
    /// The reaper is stopping its runtime: a new handle waits.
    stopping: bool,
}

static IMAGES: Mutex<Option<HashMap<usize, Image>>> = Mutex::new(None);
static IMAGES_CHANGED: Condvar = Condvar::new();

struct Images(std::sync::MutexGuard<'static, Option<HashMap<usize, Image>>>);

impl Deref for Images {
    type Target = HashMap<usize, Image>;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("initialized in images()")
    }
}

impl std::ops::DerefMut for Images {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("initialized in images()")
    }
}

impl Images {
    fn wait(self, cv: &Condvar) -> Self {
        Images(cv.wait(self.0).unwrap_or_else(|e| e.into_inner()))
    }
}

fn images() -> Images {
    let mut guard = IMAGES.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(HashMap::new);
    Images(guard)
}

/// Close one handle of an image. Gives whether it was the last one; then the
/// image is marked as stopping until [`stopped`].
fn close_handle(key: usize) -> bool {
    let mut images = images();
    let image = images.entry(key).or_default();
    image.handles = image.handles.saturating_sub(1);
    image.stopping = image.handles == 0;
    image.stopping
}

/// The reaper is done with the image: a waiting load can go on.
fn stopped(key: usize) {
    let mut images = images();
    if let Some(image) = images.get_mut(&key) {
        image.stopping = false;
        if image.handles == 0 {
            images.remove(&key);
        }
    }
    IMAGES_CHANGED.notify_all();
}

/// Stop the library's async runtime, then unload it, or keep it loaded.
fn reap(job: Job) {
    match job.image {
        // Another handle keeps the image (and its runtime): only close this
        // one.
        Some(key) if !close_handle(key) => unload(job),
        Some(key) => {
            stop_and_unload(job);
            stopped(key);
        }
        None => stop_and_unload(job),
    }
}

/// Stop the image's async runtime, then unload it, or keep it loaded.
fn stop_and_unload(job: Job) {
    // SAFETY: the symbol, if present, has this signature
    // (`fidius_plugin_registry!`). The pointer is used while `job.library`
    // is loaded.
    let stop: Option<StopFn> = unsafe { job.library.get::<StopFn>(b"fidius_stop_async_runtime") }
        .ok()
        .map(|sym| *sym);
    match stop {
        None => unload(job),
        Some(stop) => {
            let limit_ms = RUNTIME_STOP_TIME_LIMIT.as_millis() as u32;
            // The stop runs plugin code that sets plugin thread-locals on its
            // thread. glibc and macOS keep a library loaded while a thread
            // with its thread-local destructors lives, so the stop runs on a
            // short-lived thread that has ended (joined) before the unload.
            let status = std::thread::Builder::new()
                .name("fidius-runtime-stop".into())
                .spawn(move || unsafe { stop(limit_ms) })
                .map_err(|e| format!("the stop thread could not start: {e}"))
                .and_then(|t| t.join().map_err(|_| "the stop thread panicked".to_string()));
            match status {
                Ok(RUNTIME_STOPPED) => unload(job),
                Ok(code) => keep_loaded(
                    job,
                    &format!(
                        "its async runtime did not stop within {} ms (status {code}); \
                         a runtime thread may still run its code",
                        limit_ms
                    ),
                ),
                Err(e) => keep_loaded(job, &e),
            }
        }
    }
}

fn unload(job: Job) {
    let Job { library, done, .. } = job;
    drop(library);
    if let Some(done) = done {
        let _ = done.send(());
    }
}

/// Keep the library loaded for the rest of the process, and log why.
fn keep_loaded(job: Job, why: &str) {
    let Job {
        library,
        path,
        done,
        ..
    } = job;
    std::mem::forget(library);
    #[cfg(feature = "tracing")]
    tracing::warn!(path = %path, reason = %why, "plugin library kept loaded");
    #[cfg(not(feature = "tracing"))]
    eprintln!("fidius: plugin library {path} kept loaded: {why}");
    if let Some(done) = done {
        let _ = done.send(());
    }
}

thread_local! {
    /// Set while the host's completion callback of an async call runs, on a
    /// plugin thread.
    static IN_PLUGIN_CALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn in_plugin_callback() -> bool {
    IN_PLUGIN_CALLBACK.with(|c| c.get())
}

/// Run `f` marked as inside a plugin callback: a library dropped in it is
/// handed to the reaper without waiting.
#[cfg_attr(not(feature = "async"), allow(dead_code))]
pub(crate) fn in_callback<R>(f: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            IN_PLUGIN_CALLBACK.with(|c| c.set(self.0));
        }
    }
    let _reset = Reset(IN_PLUGIN_CALLBACK.with(|c| c.replace(true)));
    f()
}
