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

//! Fixture for FIDIUS-T-0220: a native plugin whose async runtime is stopped
//! and whose library is unloaded when the host drops it.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use fidius::{plugin_impl, plugin_interface};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
#[allow(async_fn_in_trait)]
pub trait Unloader: Send + Sync {
    /// Adds 1 to a static of the library and gives it: 1 on a fresh image.
    fn bump(&self) -> u64;
    /// Awaits a timer for `ms` (a `Send` future: a runtime task).
    async fn nap(&self, ms: u64) -> u64;
    /// Awaits a timer for `ms` with an `Rc` across the await (a future that is
    /// not `Send`: a blocking thread of the runtime).
    async fn local_nap(&self, ms: u64) -> u64;
    /// Awaits for 30 s: for cancel.
    async fn hold(&self) -> u64;
    /// How many `hold` calls have started.
    fn holds_started(&self) -> u64;
    /// Leaves a task on the runtime that is stuck in sync code for `ms`, and
    /// returns at once.
    async fn wedge(&self, ms: u64) -> u64;
    /// The worker count of the runtime this call runs on.
    async fn workers(&self) -> u64;
    /// How many runtime threads have run `nap`, `local_nap` or `workers`,
    /// and how many of those have ended (their thread-local destructor ran).
    fn threads_seen(&self) -> (u64, u64);
    /// How many `wedge` tasks have started their sync sleep.
    fn wedges_started(&self) -> u64;
}

static BUMPS: AtomicU64 = AtomicU64::new(0);
static HOLDS: AtomicU64 = AtomicU64::new(0);
static THREADS_MARKED: AtomicU64 = AtomicU64::new(0);
static THREADS_ENDED: AtomicU64 = AtomicU64::new(0);
static WEDGES_STARTED: AtomicU64 = AtomicU64::new(0);

/// Counts a thread that ends: its destructor runs when the thread exits.
struct ThreadMark;
impl Drop for ThreadMark {
    fn drop(&mut self) {
        THREADS_ENDED.fetch_add(1, Ordering::SeqCst);
    }
}

thread_local! {
    static MARK: std::cell::OnceCell<ThreadMark> = const { std::cell::OnceCell::new() };
}

/// Mark the current thread once.
fn mark_thread() {
    MARK.with(|m| {
        m.get_or_init(|| {
            THREADS_MARKED.fetch_add(1, Ordering::SeqCst);
            ThreadMark
        });
    });
}

pub struct UnloaderImpl;

#[plugin_impl(Unloader)]
impl Unloader for UnloaderImpl {
    fn bump(&self) -> u64 {
        BUMPS.fetch_add(1, Ordering::SeqCst) + 1
    }

    async fn nap(&self, ms: u64) -> u64 {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        mark_thread();
        ms
    }

    async fn local_nap(&self, ms: u64) -> u64 {
        let ms = Rc::new(ms);
        tokio::time::sleep(Duration::from_millis(*ms)).await;
        mark_thread();
        *ms
    }

    async fn hold(&self) -> u64 {
        HOLDS.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(30)).await;
        0
    }

    fn holds_started(&self) -> u64 {
        HOLDS.load(Ordering::SeqCst)
    }

    async fn wedge(&self, ms: u64) -> u64 {
        tokio::spawn(async move {
            WEDGES_STARTED.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(ms));
        });
        ms
    }

    async fn workers(&self) -> u64 {
        mark_thread();
        tokio::runtime::Handle::current().metrics().num_workers() as u64
    }

    fn threads_seen(&self) -> (u64, u64) {
        (
            THREADS_MARKED.load(Ordering::SeqCst),
            THREADS_ENDED.load(Ordering::SeqCst),
        )
    }

    fn wedges_started(&self) -> u64 {
        WEDGES_STARTED.load(Ordering::SeqCst)
    }
}

fidius::fidius_plugin_registry!(async_workers = 2);
