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

//! Fixture for host-side async calls to a native plugin (FIDIUS-T-0208).

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use fidius::{plugin_impl, plugin_interface, PluginError};

#[plugin_interface(version = 1, buffer = PluginAllocated)]
#[allow(async_fn_in_trait)]
pub trait AsyncWork: Send + Sync {
    /// Awaits a timer for `ms`.
    async fn nap(&self, ms: u64) -> u64;
    /// Holds a guard, then awaits for 30 s: for cancel.
    async fn hold(&self, id: u32) -> u32;
    /// Whether the guard of `hold(id)` was dropped.
    fn hold_dropped(&self, id: u32) -> bool;
    /// Panics after an await.
    async fn boom(&self) -> u32;
    /// Fails with a plugin error.
    async fn fail(&self, msg: String) -> Result<u32, PluginError>;
    /// A sync method: no async entry point.
    fn name(&self) -> String;
    /// Whether `hold(id)` has started running in the plugin.
    fn hold_started(&self, id: u32) -> bool;
}

/// The ids of `hold` calls that started, and whose guard was dropped.
static STARTED: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
static DROPPED: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

fn mark(set: &Mutex<Option<HashSet<u32>>>, id: u32) {
    set.lock().unwrap().get_or_insert_with(HashSet::new).insert(id);
}

fn has(set: &Mutex<Option<HashSet<u32>>>, id: u32) -> bool {
    set.lock().unwrap().as_ref().is_some_and(|s| s.contains(&id))
}

struct Guard(u32);
impl Drop for Guard {
    fn drop(&mut self) {
        mark(&DROPPED, self.0);
    }
}

pub struct AsyncWorkImpl;

#[plugin_impl(AsyncWork)]
impl AsyncWork for AsyncWorkImpl {
    async fn nap(&self, ms: u64) -> u64 {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        ms
    }

    async fn hold(&self, id: u32) -> u32 {
        let _g = Guard(id);
        mark(&STARTED, id);
        tokio::time::sleep(Duration::from_secs(30)).await;
        id
    }

    fn hold_dropped(&self, id: u32) -> bool {
        has(&DROPPED, id)
    }

    async fn boom(&self) -> u32 {
        tokio::task::yield_now().await;
        // `resume_unwind` skips the panic hook: no message in the test output.
        std::panic::resume_unwind(Box::new("async boom".to_string()));
    }

    async fn fail(&self, msg: String) -> Result<u32, PluginError> {
        tokio::task::yield_now().await;
        Err(PluginError::new("WORK_FAIL", msg))
    }

    fn name(&self) -> String {
        "async-work".into()
    }

    fn hold_started(&self, id: u32) -> bool {
        has(&STARTED, id)
    }
}

fidius::fidius_plugin_registry!();
