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

//! The kinds of call a soak run makes. Each kind has a weight and the
//! outcomes it allows. To add a kind: add a variant, give it a name, a
//! weight and a body in [`Kind::run`]. The loop does not change.

use std::sync::Arc;

use fidius_core::from_value;
use fidius_host::{CallError, PluginHandle};
use futures::StreamExt;

use crate::plugins::*;
use crate::stats::Outcome;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    NativeEcho,
    NativeFail,
    NativePanic,
    NativeStream,
    NativeStreamDropped,
    NativeSleep,
    NativeAsyncBlockOn,
    NativeHostFunction,
    NativeLoadUnload,
    /// `call_method_async` over a native async entry point (FIDIUS-T-0208).
    NativeAsyncCall,
    /// The same, cancelled by a timeout before it ends.
    NativeAsyncCancelled,
    /// `call_method_async` on a sync method: the blocking fallback.
    NativeAsyncFallback,
    /// Load a copy of the soak fixture, call it (async, cancelled, sync shim
    /// of an async method), drop it: its async runtime stops and the library
    /// unloads when no other case holds it (FIDIUS-T-0220).
    NativeAsyncLoadUnload,
    /// The contract of FIDIUS-A-0012 section 7 on the native fixture:
    /// `execute` and `poll`, a time limit on one call in four (FIDIUS-T-0215).
    ContractNative,
    /// The same contract on the WASI 0.3 fixture.
    #[cfg(feature = "wasi-p3")]
    ContractWasm,
    #[cfg(feature = "wasm")]
    WasmEcho,
    #[cfg(feature = "wasm")]
    WasmFail,
    #[cfg(feature = "wasm")]
    WasmPanic,
    #[cfg(feature = "wasm")]
    WasmStream,
    #[cfg(feature = "wasm")]
    WasmStreamDropped,
    /// An async WASM call on a per-call store (FIDIUS-T-0214).
    #[cfg(feature = "wasm")]
    WasmAsyncCall,
    /// An async WASM call to a guest that loops, cancelled by a timeout: the
    /// drop drops its store.
    #[cfg(feature = "wasm")]
    WasmAsyncCancelled,
    /// A cancelled call on a configured instance, then a call that needs
    /// the instance built again from its config.
    #[cfg(feature = "wasm")]
    WasmRebuilt,
}

/// Each kind of this build, with its weight.
pub const KINDS: &[(Kind, u32)] = &[
    (Kind::NativeEcho, 30),
    (Kind::NativeFail, 10),
    (Kind::NativePanic, 2),
    (Kind::NativeStream, 10),
    (Kind::NativeStreamDropped, 5),
    (Kind::NativeSleep, 5),
    (Kind::NativeAsyncBlockOn, 5),
    (Kind::NativeHostFunction, 10),
    (Kind::NativeLoadUnload, 2),
    (Kind::NativeAsyncCall, 10),
    (Kind::NativeAsyncCancelled, 5),
    (Kind::NativeAsyncFallback, 5),
    (Kind::NativeAsyncLoadUnload, 2),
    (Kind::ContractNative, 8),
    #[cfg(feature = "wasi-p3")]
    (Kind::ContractWasm, 8),
    #[cfg(feature = "wasm")]
    (Kind::WasmEcho, 20),
    #[cfg(feature = "wasm")]
    (Kind::WasmFail, 5),
    #[cfg(feature = "wasm")]
    (Kind::WasmPanic, 1),
    #[cfg(feature = "wasm")]
    (Kind::WasmStream, 5),
    #[cfg(feature = "wasm")]
    (Kind::WasmStreamDropped, 3),
    #[cfg(feature = "wasm")]
    (Kind::WasmAsyncCall, 10),
    #[cfg(feature = "wasm")]
    (Kind::WasmAsyncCancelled, 3),
    #[cfg(feature = "wasm")]
    (Kind::WasmRebuilt, 2),
];

/// What a soak run does not cover. The report lists it.
pub const NOT_COVERED: &[&str] = &[
    "Python backend",
    "WASM load and unload (a component compile per call)",
    #[cfg(not(feature = "wasm"))]
    "WASM backend (build without the `wasm` feature)",
    #[cfg(not(feature = "wasi-p3"))]
    "the WASI 0.3 contract (build without the `wasi-p3` feature)",
];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::NativeEcho => "native_echo",
            Kind::NativeFail => "native_fail",
            Kind::NativePanic => "native_panic",
            Kind::NativeStream => "native_stream",
            Kind::NativeStreamDropped => "native_stream_dropped",
            Kind::NativeSleep => "native_sleep",
            Kind::NativeAsyncBlockOn => "native_async_block_on",
            Kind::NativeHostFunction => "native_host_function",
            Kind::NativeLoadUnload => "native_load_unload",
            Kind::NativeAsyncCall => "native_async_call",
            Kind::NativeAsyncCancelled => "native_async_cancelled",
            Kind::NativeAsyncFallback => "native_async_fallback",
            Kind::NativeAsyncLoadUnload => "native_async_load_unload",
            Kind::ContractNative => "contract_native",
            #[cfg(feature = "wasi-p3")]
            Kind::ContractWasm => "contract_wasm",
            #[cfg(feature = "wasm")]
            Kind::WasmEcho => "wasm_echo",
            #[cfg(feature = "wasm")]
            Kind::WasmFail => "wasm_fail",
            #[cfg(feature = "wasm")]
            Kind::WasmPanic => "wasm_panic",
            #[cfg(feature = "wasm")]
            Kind::WasmStream => "wasm_stream",
            #[cfg(feature = "wasm")]
            Kind::WasmStreamDropped => "wasm_stream_dropped",
            #[cfg(feature = "wasm")]
            Kind::WasmAsyncCall => "wasm_async_call",
            #[cfg(feature = "wasm")]
            Kind::WasmAsyncCancelled => "wasm_async_cancelled",
            #[cfg(feature = "wasm")]
            Kind::WasmRebuilt => "wasm_rebuilt",
        }
    }

    pub fn index(self) -> usize {
        KINDS
            .iter()
            .position(|(k, _)| *k == self)
            .expect("kind in KINDS")
    }

    /// Run one call. `Err` is a violation: an outcome or a value that this
    /// kind does not allow.
    pub async fn run(self, p: &Arc<Plugins>, rng: &mut Rng) -> Result<Outcome, String> {
        match self {
            Kind::NativeEcho => echo(&p.native, rng).await,
            Kind::NativeFail => fail(&p.native, rng).await,
            Kind::NativePanic => {
                let r = sync_call::<String>(&p.native, METHOD_BOOM, ("x".to_string(),)).await;
                expect_only(classify(&r), &[Outcome::Panic])
            }
            Kind::NativeStream => stream(&p.native, rng).await,
            Kind::NativeStreamDropped => stream_dropped(&p.native).await,
            Kind::NativeSleep => {
                let ms = rng.below(5) + 1;
                let r = sync_call::<u64>(&p.native_slow, SLOW_SLEEP, (ms,)).await;
                expect_value(r, ms)
            }
            Kind::NativeAsyncBlockOn => {
                let ms = rng.below(5) + 1;
                let r = sync_call::<u64>(&p.native_slow, SLOW_NAP, (ms,)).await;
                expect_value(r, ms)
            }
            Kind::NativeHostFunction => {
                let id = format!("t{}", rng.below(1000));
                let r = sync_call::<String>(&p.hostcall, METHOD_RUN_DEFERRED, (id.clone(),)).await;
                match r {
                    Ok(s) if s.starts_with(&format!("deferred:{id}:cond=value-of-cond:{id}")) => {
                        Ok(Outcome::Ok)
                    }
                    Ok(s) => Err(format!("unexpected value {s:?}")),
                    Err(e) => Err(format!("unexpected error {e}")),
                }
            }
            Kind::NativeLoadUnload => {
                let dir = p.native_dir.clone();
                let r = tokio::task::spawn_blocking(move || {
                    let h = load_native(&dir, "SoakImpl");
                    let out: Result<String, CallError> =
                        h.call_method(METHOD_ECHO, &("reload".to_string(),));
                    drop(h);
                    out
                })
                .await
                .map_err(|e| format!("join: {e}"))?;
                expect_value(r, "reload".to_string())
            }
            Kind::NativeAsyncCall => {
                let ms = rng.below(5) + 1;
                let r = p
                    .native_slow
                    .call_method_async::<_, u64>(SLOW_NAP, &(ms,))
                    .await;
                expect_value(r, ms)
            }
            Kind::NativeAsyncCancelled => {
                // A 50 ms nap with a 1 ms limit: the drop cancels it.
                let call = p
                    .native_slow
                    .call_method_async::<_, u64>(SLOW_NAP, &(50u64,));
                match tokio::time::timeout(std::time::Duration::from_millis(1), call).await {
                    Err(_) => Ok(Outcome::Ok),
                    Ok(r) => expect_value(r, 50),
                }
            }
            Kind::NativeAsyncFallback => {
                let s = format!("f{}", rng.below(1000));
                let r = p
                    .native
                    .call_method_async::<_, String>(METHOD_ECHO, &(s.clone(),))
                    .await;
                expect_value(r, s)
            }
            Kind::NativeAsyncLoadUnload => {
                let dir = p.native_async_dir.path().to_path_buf();
                let h = tokio::task::spawn_blocking(move || {
                    Arc::new(load_native(&dir, "SoakSlowImpl"))
                })
                .await
                .map_err(|e| format!("join: {e}"))?;
                let ms = rng.below(3) + 1;
                let r = h.call_method_async::<_, u64>(SLOW_NAP, &(ms,)).await;
                expect_value(r, ms)?;
                // Cancelled.
                let call = h.call_method_async::<_, u64>(SLOW_NAP, &(50u64,));
                if let Ok(r) = tokio::time::timeout(std::time::Duration::from_millis(1), call).await
                {
                    expect_value(r, 50)?;
                }
                let r = sync_call::<u64>(&h, SLOW_NAP, (ms,)).await;
                expect_value(r, ms)?;
                // The drop of the last reference waits for the stop and the
                // unload: on the blocking pool. A cancelled call may still
                // hold it; then its completion drops it.
                tokio::task::spawn_blocking(move || drop(h))
                    .await
                    .map_err(|e| format!("join: {e}"))?;
                Ok(Outcome::Ok)
            }
            Kind::ContractNative => contract(&p.contract_native, rng).await,
            #[cfg(feature = "wasi-p3")]
            Kind::ContractWasm => contract(&p.contract_wasm, rng).await,
            #[cfg(feature = "wasm")]
            Kind::WasmEcho => echo(&p.wasm, rng).await,
            #[cfg(feature = "wasm")]
            Kind::WasmFail => fail(&p.wasm, rng).await,
            #[cfg(feature = "wasm")]
            Kind::WasmPanic => {
                let r = sync_call::<String>(&p.wasm, METHOD_BOOM, ("x".to_string(),)).await;
                // A guest panic is a trap; how it surfaces is not fixed here.
                expect_only(classify(&r), &[Outcome::Panic, Outcome::OtherError])
            }
            #[cfg(feature = "wasm")]
            Kind::WasmStream => stream(&p.wasm, rng).await,
            #[cfg(feature = "wasm")]
            Kind::WasmStreamDropped => stream_dropped(&p.wasm).await,
            #[cfg(feature = "wasm")]
            Kind::WasmAsyncCall => {
                use crate::plugins::wasm::SPIN_ADD;
                let (a, b) = (rng.below(1000) as u32, rng.below(1000) as u32);
                let r = p
                    .wasm_spin
                    .call_async(SPIN_ADD, fidius_core::to_value(&(a, b)).unwrap())
                    .await
                    .and_then(|v| {
                        from_value::<u32>(v).map_err(|e| CallError::Deserialization(e.to_string()))
                    });
                expect_value(r, a + b)
            }
            #[cfg(feature = "wasm")]
            Kind::WasmAsyncCancelled => {
                use crate::plugins::wasm::SPIN_SPIN;
                let call = p.wasm_spin.call_async(SPIN_SPIN, fidius_core::Value::Unit);
                match tokio::time::timeout(std::time::Duration::from_millis(2), call).await {
                    Err(_) => Ok(Outcome::Ok),
                    Ok(r) => Err(format!("a looping guest returned {r:?}")),
                }
            }
            #[cfg(feature = "wasm")]
            Kind::WasmRebuilt => {
                use crate::plugins::wasm::{SPIN_CONFIG, SPIN_CONFIG_LEN, SPIN_SPIN};
                let exec = &p.wasm_configured;
                // Cancel a call on the configured instance (it may still be
                // waiting for the instance when the limit fires).
                let call = exec.call_async(SPIN_SPIN, fidius_core::Value::Unit);
                if let Ok(r) = tokio::time::timeout(std::time::Duration::from_millis(5), call).await
                {
                    return Err(format!("a looping guest returned {r:?}"));
                }
                // The next call sees the config, on a rebuilt instance if
                // the cancelled call had started.
                let r = exec
                    .call_async(SPIN_CONFIG_LEN, fidius_core::Value::Unit)
                    .await
                    .and_then(|v| {
                        from_value::<i32>(v).map_err(|e| CallError::Deserialization(e.to_string()))
                    });
                expect_value(r, SPIN_CONFIG.len() as i32)
            }
        }
    }
}

/// A sync call, on the blocking pool, as a host on tokio makes it.
async fn sync_call<O>(
    h: &Arc<PluginHandle>,
    method: usize,
    args: impl serde::Serialize + Send + 'static,
) -> Result<O, CallError>
where
    O: serde::de::DeserializeOwned + Send + 'static,
{
    let h = h.clone();
    tokio::task::spawn_blocking(move || h.call_method::<_, O>(method, &args))
        .await
        .unwrap_or_else(|e| Err(CallError::Panic(format!("join: {e}"))))
}

pub fn classify<T>(r: &Result<T, CallError>) -> Outcome {
    match r {
        Ok(_) => Outcome::Ok,
        Err(CallError::Plugin(_)) => Outcome::PluginError,
        Err(CallError::Panic(_)) => Outcome::Panic,
        Err(_) => Outcome::OtherError,
    }
}

fn expect_only(got: Outcome, allowed: &[Outcome]) -> Result<Outcome, String> {
    if allowed.contains(&got) {
        Ok(got)
    } else {
        Err(format!("outcome {} not allowed", got.name()))
    }
}

fn expect_value<T: PartialEq + std::fmt::Debug>(
    r: Result<T, CallError>,
    want: T,
) -> Result<Outcome, String> {
    match r {
        Ok(v) if v == want => Ok(Outcome::Ok),
        Ok(v) => Err(format!("value {v:?}, expected {want:?}")),
        Err(e) => Err(format!("unexpected error {e}")),
    }
}

async fn echo(h: &Arc<PluginHandle>, rng: &mut Rng) -> Result<Outcome, String> {
    // Sizes up to 64 KiB, so buffer handling is exercised too.
    let len = 1usize << rng.below(17);
    let s = "a".repeat(len - 1) + "z";
    let r = sync_call::<String>(h, METHOD_ECHO, (s.clone(),)).await;
    expect_value(r, s)
}

async fn fail(h: &Arc<PluginHandle>, rng: &mut Rng) -> Result<Outcome, String> {
    let msg = format!("m{}", rng.below(1000));
    let r = sync_call::<String>(h, METHOD_FAIL, (msg.clone(),)).await;
    match r {
        Err(CallError::Plugin(e)) if e.code == "SOAK_FAIL" && e.message == msg => {
            Ok(Outcome::PluginError)
        }
        Err(CallError::Plugin(e)) => Err(format!("plugin error {} {:?}", e.code, e.message)),
        other => Err(format!("outcome {} not allowed", classify(&other).name())),
    }
}

async fn stream(h: &Arc<PluginHandle>, rng: &mut Rng) -> Result<Outcome, String> {
    let n = rng.below(50) as u32;
    let mut s = h
        .call_streaming::<_, u64>(METHOD_TICK, &(n,))
        .await
        .map_err(|e| format!("start stream: {e}"))?;
    let mut i = 0u64;
    while let Some(item) = s.next().await {
        let v: u64 = item
            .map_err(|e| format!("stream item: {e}"))
            .and_then(|v| from_value(v).map_err(|e| format!("decode: {e}")))?;
        if v != i {
            return Err(format!("stream item {v}, expected {i}"));
        }
        i += 1;
    }
    if i != n as u64 {
        return Err(format!("stream ended at {i}, expected {n}"));
    }
    Ok(Outcome::Ok)
}

async fn stream_dropped(h: &Arc<PluginHandle>) -> Result<Outcome, String> {
    let mut s = h
        .call_streaming::<_, u64>(METHOD_TICK, &(1_000_000u32,))
        .await
        .map_err(|e| format!("start stream: {e}"))?;
    for want in 0..3u64 {
        let v: u64 = s
            .next()
            .await
            .ok_or("stream ended early")?
            .map_err(|e| format!("stream item: {e}"))
            .and_then(|v| from_value(v).map_err(|e| format!("decode: {e}")))?;
        if v != want {
            return Err(format!("stream item {v}, expected {want}"));
        }
    }
    drop(s);
    Ok(Outcome::Ok)
}

/// One call of the contract (FIDIUS-A-0012 section 7), as cloacina's agent
/// makes it: `call_method_async` on the host's runtime. One call in four has
/// a time limit shorter than its work, and the drop stops it.
async fn contract(h: &Arc<PluginHandle>, rng: &mut Rng) -> Result<Outcome, String> {
    use std::time::Duration;
    let id = rng.below(1_000_000);
    match rng.below(4) {
        0 => {
            let call = h.call_method_async::<_, String>(METHOD_EXECUTE, &(id, 20u64, false));
            match tokio::time::timeout(Duration::from_millis(2), call).await {
                Err(_) => Ok(Outcome::Ok),
                Ok(r) => expect_value(r, format!("done:{id}")),
            }
        }
        1 => {
            let cursor = rng.below(1_000_000);
            let r = h.call_method_async::<_, u64>(METHOD_POLL, &(cursor,)).await;
            expect_value(r, cursor + 1)
        }
        _ => {
            let ms = rng.below(3) + 1;
            let r = h
                .call_method_async::<_, String>(METHOD_EXECUTE, &(id, ms, false))
                .await;
            expect_value(r, format!("done:{id}"))
        }
    }
}

/// SplitMix64: small, fast and the same on every platform, so a seed gives
/// the same calls everywhere.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64, worker: u64) -> Self {
        Rng(seed ^ worker.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    pub fn pick(&mut self) -> Kind {
        let total: u32 = KINDS.iter().map(|(_, w)| w).sum();
        let mut x = self.below(total as u64) as u32;
        for (k, w) in KINDS {
            if x < *w {
                return *k;
            }
            x -= w;
        }
        unreachable!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seed_gives_the_same_sequence() {
        let a: Vec<Kind> = {
            let mut r = Rng::new(42, 3);
            (0..200).map(|_| r.pick()).collect()
        };
        let b: Vec<Kind> = {
            let mut r = Rng::new(42, 3);
            (0..200).map(|_| r.pick()).collect()
        };
        assert_eq!(a, b);
        let mut other = Rng::new(43, 3);
        let c: Vec<Kind> = (0..200).map(|_| other.pick()).collect();
        assert_ne!(a, c);
    }

    #[test]
    fn every_kind_can_be_picked() {
        let mut r = Rng::new(7, 0);
        let mut seen = vec![false; KINDS.len()];
        for _ in 0..100_000 {
            seen[r.pick().index()] = true;
        }
        assert!(seen.iter().all(|s| *s));
    }
}
