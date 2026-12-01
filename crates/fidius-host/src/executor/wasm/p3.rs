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

//! WASI 0.3 (component-model async) for the WASM executor (FIDIUS-T-0212,
//! FIDIUS-A-0012 sections 3 and 5). Behind the `wasi-p3` feature.
//!
//! Wasmtime 51 marks its `p3` modules of `wasmtime-wasi` and
//! `wasmtime-wasi-http` experimental and not semver-stable. Every use of them,
//! and the concurrent call of an async export, is in this module, so a later
//! wasmtime change touches one place.
//!
//! Until FIDIUS-T-0213, the capability grants are not checked on the WASI 0.3
//! interfaces. They read the same `WasiCtx` as the 0.2 ones, and wasi:http 0.3
//! is linked only under the same two-key gate as 0.2 (the `http` capability
//! and an `EgressPolicy`), but nothing here proves the 0.3 forms keep every
//! 0.2 limit.

use wasmtime::component::{Func, Linker, Val};
use wasmtime::Store;

use super::{wasm_error, HostState};
use crate::error::CallError;

/// The wasi:http version of the WASI 0.3 line this host provides: what
/// wasmtime-wasi-http 51 registers. Bump with wasmtime.
pub(super) const HOST_WASI_HTTP_P3: (u32, u32, u32) = (0, 3, 0);

/// Link WASI 0.3, and wasi:http 0.3 when `http_enabled` (the two-key gate of
/// the 0.2 path), beside the WASI 0.2 imports already in `linker`.
pub(super) fn add_to_linker(
    linker: &mut Linker<HostState>,
    http_enabled: bool,
) -> Result<(), CallError> {
    wasmtime_wasi::p3::add_to_linker(linker).map_err(wasm_error)?;
    if http_enabled {
        wasmtime_wasi_http::p3::add_to_linker(linker).map_err(wasm_error)?;
    }
    Ok(())
}

/// Call an async export through wasmtime's concurrent call API. The returned
/// future awaits the guest without holding a thread while the guest waits on
/// I/O; it borrows `store` exclusively, so dropping it (or the store) is the
/// only cancel.
pub(super) async fn call_concurrent(
    store: &mut Store<HostState>,
    func: Func,
    params: &[Val],
    out: &mut [Val],
) -> Result<(), CallError> {
    store
        .run_concurrent(async |accessor| func.call_concurrent(accessor, params, out).await)
        .await
        .map_err(wasm_error)?
        .map_err(wasm_error)
}
