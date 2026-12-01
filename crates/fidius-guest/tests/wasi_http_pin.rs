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

//! Drift tripwire (FIDIUS-A-0005). `fidius_guest::http` vendors ONE `wasi:http`
//! version — the single pinned contract for the whole ecosystem, matched to the
//! host's `wasmtime-wasi-http`. This asserts the pin is what we think it is, so an
//! accidental re-vendor is caught with a clear message. The macro-authored
//! connector E2E (`fidius-host/tests/macro_egress_e2e.rs`) is the *runtime* guard:
//! if the guest's version ever diverges from the host's, that test fails to
//! instantiate. When you bump `wasmtime-wasi-http` in the host, re-vendor
//! `crates/fidius-guest/wit/` and update `PINNED` here in the same change.

const PINNED: &str = "wasi:http/outgoing-handler@0.2.6";

#[test]
fn vendored_wasi_http_version_is_pinned() {
    let world = include_str!("../wit/world.wit");
    assert!(
        world.contains(PINNED),
        "fidius-guest's vendored wasi:http pin changed (expected `{PINNED}` in \
         wit/world.wit). Bumping wasmtime? Re-vendor wit/ AND update PINNED — the \
         pin is a published ABI (ADR-0005), moved only deliberately."
    );
}

/// The WASI 0.3 pin (FIDIUS-T-0211). `http::p3` uses the `wasip3` crate at
/// exactly 0.9.0, which is WASI 0.3.0: the version wasmtime 51 provides. The
/// newer `wasip3` 0.10 targets 0.3.2. The runtime guard is
/// `fidius-host/tests/macro_wasm_async_p3.rs`, which instantiates a guest built
/// with this pin. Bumping wasmtime? Check what 0.3 version it provides, then move
/// this pin and `PINNED_P3` in the same change.
const PINNED_P3: &str = r#"wasip3 = { version = "=0.9.0", optional = true }"#;

#[test]
fn wasi_p3_version_is_pinned() {
    let manifest = include_str!("../Cargo.toml");
    assert!(
        manifest.contains(PINNED_P3),
        "fidius-guest's WASI 0.3 pin changed (expected `{PINNED_P3}` in Cargo.toml). \
         wasip3 0.9.0 is WASI 0.3.0, what the host's wasmtime 51 provides. Move the \
         pin only on purpose (FIDIUS-A-0005, FIDIUS-A-0012)."
    );
}
