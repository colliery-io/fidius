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

//! Plugin registry assembly for multi-plugin dylibs.
//!
//! Each `#[plugin_impl]` submits its `PluginDescriptor` pointer via `inventory::submit!`.
//! Plugin crates call `fidius_plugin_registry!()` once in their lib.rs to emit the
//! `fidius_get_registry` export function that the host calls via `dlsym`.

use crate::descriptor::{PluginDescriptor, PluginRegistry, FIDIUS_MAGIC, REGISTRY_VERSION};

/// A submitted descriptor pointer. Used with `inventory` for distributed collection.
pub struct DescriptorEntry {
    pub descriptor: &'static PluginDescriptor,
}

inventory::collect!(DescriptorEntry);

/// Build the plugin registry from all submitted descriptors.
///
/// Allocates a `Vec` of descriptor pointers and leaks it to get a `'static` pointer.
/// Called once; the result is cached in `OnceLock`.
fn build_registry() -> PluginRegistry {
    let entries: Vec<*const PluginDescriptor> = inventory::iter::<DescriptorEntry>()
        .map(|e| e.descriptor as *const PluginDescriptor)
        .collect();

    let count = entries.len() as u32;
    let ptr = entries.as_ptr();
    std::mem::forget(entries);

    PluginRegistry {
        magic: FIDIUS_MAGIC,
        registry_version: REGISTRY_VERSION,
        plugin_count: count,
        descriptors: ptr,
    }
}

/// Get or build the plugin registry.
///
/// Returns a `'static` reference to the registry. Built on first call,
/// cached for subsequent calls.
pub fn get_registry() -> &'static PluginRegistry {
    static REGISTRY: std::sync::OnceLock<PluginRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(build_registry)
}

/// Emit the `fidius_get_registry` export function.
///
/// Call this once in your plugin cdylib's `lib.rs`. The host calls
/// `dlsym("fidius_get_registry")` and invokes it to get the registry.
///
/// ```ignore
/// fidius::fidius_plugin_registry!();
/// ```
///
/// Also emits the optional `fidius_get_host_imports` export advertising the
/// host interfaces this plugin can consume (every `#[fidius::host_interface]`
/// trait linked into the dylib). Plugins that use no host interface export an
/// empty registry — the host binds nothing and behavior is unchanged.
///
/// With the `async` feature it also emits the optional
/// `fidius_set_async_workers` export, through which a host sets the worker
/// count of the plugin's async runtime (FIDIUS-T-0209). The plugin author can
/// give a default, from 1 to 256 (without one, and without a host value, the
/// runtime has 1 worker):
///
/// ```ignore
/// fidius::fidius_plugin_registry!(async_workers = 4);
/// ```
#[macro_export]
macro_rules! fidius_plugin_registry {
    () => {
        $crate::__fidius_registry_exports!({});
    };
    // The plugin author's default worker count for the plugin's async
    // runtime (FIDIUS-T-0209). A host's `async_workers` overrides it.
    (async_workers = $n:expr $(,)?) => {
        $crate::__fidius_registry_exports!({
            $crate::__fidius_author_workers!($n);
        });
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __fidius_registry_exports {
    ($on_load:block) => {
        #[no_mangle]
        pub extern "C" fn fidius_get_registry() -> *const $crate::descriptor::PluginRegistry {
            $on_load
            $crate::registry::get_registry() as *const _
        }

        #[no_mangle]
        pub extern "C" fn fidius_get_host_imports() -> *const $crate::host_ffi::HostImportRegistry {
            $crate::host_registry::get_host_import_registry() as *const _
        }

        $crate::__fidius_async_exports!();
    };
}

/// The optional `fidius_set_async_workers` export (FIDIUS-T-0209): the host
/// sets the worker count of the plugin's async runtime at load. Only a plugin
/// built with the `async` feature has a runtime, so only it exports this.
#[cfg(feature = "async")]
#[doc(hidden)]
#[macro_export]
macro_rules! __fidius_async_exports {
    () => {
        #[no_mangle]
        pub extern "C" fn fidius_set_async_workers(n: u32) -> i32 {
            $crate::async_runtime::set_host_workers(n)
        }
    };
}

#[cfg(not(feature = "async"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __fidius_async_exports {
    () => {};
}

#[cfg(feature = "async")]
#[doc(hidden)]
#[macro_export]
macro_rules! __fidius_author_workers {
    ($n:expr) => {{
        const __FIDIUS_ASYNC_WORKERS: u32 = $n;
        const _: () = assert!(
            __FIDIUS_ASYNC_WORKERS >= 1
                && __FIDIUS_ASYNC_WORKERS <= $crate::async_runtime::MAX_ASYNC_WORKERS,
            "async_workers must be from 1 to 256"
        );
        $crate::async_runtime::set_author_workers(__FIDIUS_ASYNC_WORKERS);
    }};
}

#[cfg(not(feature = "async"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __fidius_author_workers {
    ($n:expr) => {
        compile_error!("`async_workers` needs the `async` feature of fidius")
    };
}
