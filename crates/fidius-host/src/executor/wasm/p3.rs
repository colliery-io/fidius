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
//! # Grants (FIDIUS-T-0213)
//!
//! A WASI 0.3 guest gets no more than a WASI 0.2 guest. Each 0.3 interface the
//! linker offers is under the grant that gates its 0.2 form:
//!
//! | WASI 0.3 interface (`@0.3.0`) | Gate (same as its 0.2 form) |
//! |---|---|
//! | `wasi:cli/environment` | `env:VAR_NAME` (one variable each), `args`; no initial cwd |
//! | `wasi:cli/exit` | baseline: always linked in 0.2 too; ends the guest only |
//! | `wasi:cli/types` | types only (`error-code`): nothing to link or gate |
//! | `wasi:cli/stdin`, `stdout`, `stderr` | `stdin` / `stdout` / `stderr` (else empty input, discarded output) |
//! | `wasi:cli/terminal-input`, `terminal-output`, `terminal-stdin`, `terminal-stdout`, `terminal-stderr` | the same stdio grants (a terminal only for an inherited stream) |
//! | `wasi:clocks/types`, `monotonic-clock`, `system-clock` | baseline: always linked in 0.2 too (`clocks` is a no-op grant) |
//! | `wasi:random/random`, `insecure`, `insecure-seed` | baseline: always linked in 0.2 too (`random` is a no-op grant) |
//! | `wasi:filesystem/types`, `preopens` | `fs:ro:<path>` / `fs:rw:<path>` preopens, read-only or read-write |
//! | `wasi:sockets/types` | `tcp` / `udp` with an `EgressPolicy` (per peer), or `network` / `sockets` (SSRF floor); else every connect, bind and send is denied |
//! | `wasi:sockets/ip-name-lookup` | as `wasi:sockets/types`; under `tcp` / `udp` with a policy, fidius's resolve-and-pin shadow ([`add_name_lookup_shadow`]) |
//! | `wasi:http/client`, `types` | linked only with the `http` capability AND an `EgressPolicy`; each request goes through `EgressPolicy::authorize` |
//!
//! All but wasi:http come from one `WasiCtx`, built by `build_wasi_ctx` for
//! both WASI versions: wasmtime-wasi 51's p3 host code reads the same
//! `WasiCtx` fields (`cli`, `filesystem` preopens and their `FsPerms`,
//! `sockets` with `allowed_network_uses` and `socket_addr_check`) as its p2
//! code, and both use the same `TcpSocket` / `UdpSocket`, so the same
//! `SocketAddrUse` checks run. wasi:http 0.3 dispatch calls the same
//! `WasiHttpHooks::send_request` as 0.2, so `EgressHooks` (authorize, response
//! hook, single retry, timeouts from the guest's `request-options`) is shared.
//! One difference: a 0.3 guest's body is piped in by the store after
//! dispatch. So for a policy that observes responses, the dispatch waits up
//! to 50 ms (`BODY_SETTLE_LIMIT`) for the body to finish: a GET with no body
//! is then replayable, as on 0.2. A body still streaming after the wait is
//! not, and the policy gets `retry_available: false` (FIDIUS-T-0213 note n-5).
//!
//! [`wasi_gate`] and [`http_gate`] match wasmtime's own lists of the
//! interfaces it links, with no wildcard arm: an interface a later wasmtime
//! adds stops the build until it is given a gate here. They are compiled in
//! every build for that reason, though only a test calls them.

use std::net::IpAddr;
use std::sync::Arc;

use wasmtime::component::{Accessor, Func, HasData, Linker, Val};
use wasmtime::Store;
use wasmtime_wasi::p3::bindings::sockets::ip_name_lookup::{
    self as p3_ip_name_lookup, ErrorCode as LookupError,
};
use wasmtime_wasi::p3::bindings::sockets::types::IpAddress;

use super::{wasm_error, EgressPolicy, HostState};
use crate::error::CallError;
use crate::executor::name_lookup::{PinTable, Resolver};

/// The wasi:http version of the WASI 0.3 line this host provides: what
/// wasmtime-wasi-http 51 registers. Bump with wasmtime.
pub(super) const HOST_WASI_HTTP_P3: (u32, u32, u32) = (0, 3, 0);

/// The grant that gates one WASI 0.3 interface (FIDIUS-T-0213).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Gate {
    /// Linked for every guest, as in WASI 0.2, and gives no reach out of the
    /// sandbox: clocks, random, `exit`.
    Baseline,
    /// `env:VAR_NAME` and `args`: the `WasiCtx` holds only the granted
    /// variables and arguments.
    Environment,
    /// `stdin` / `stdout` / `stderr`: the `WasiCtx` holds the inherited stream,
    /// or an empty input / a sink.
    Stdio,
    /// `fs:ro:<path>` / `fs:rw:<path>`: the `WasiCtx` preopens.
    Filesystem,
    /// `tcp` / `udp` with a policy, or `network` / `sockets`: the `WasiCtx`
    /// use flags and `socket_addr_check`.
    Sockets,
    /// `wasi:http`: linked only with the `http` capability and an
    /// `EgressPolicy`.
    Http,
}

impl Gate {
    fn as_str(self) -> &'static str {
        match self {
            Gate::Baseline => "baseline",
            Gate::Environment => "env",
            Gate::Stdio => "stdio",
            Gate::Filesystem => "fs",
            Gate::Sockets => "sockets",
            Gate::Http => "http",
        }
    }
}

/// Every WASI 0.3 interface the linker can offer, with the name of its gate
/// (`baseline`, `env`, `stdio`, `fs`, `sockets`, `http`).
pub(super) fn linked_interfaces() -> Vec<(&'static str, &'static str)> {
    LINKED_INTERFACES
        .iter()
        .map(|&(name, gate)| (name, gate.as_str()))
        .collect()
}

/// The gate of each interface wasmtime-wasi 51 links with
/// `wasmtime_wasi::p3::add_to_linker` (its `Interface` list; `wasi:clocks/types`,
/// which holds types only, is linked too and has nothing to gate). No wildcard
/// arm, on purpose.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn wasi_gate(interface: wasmtime_wasi::p3::Interface) -> Gate {
    use wasmtime_wasi::p3::Interface as I;
    match interface {
        I::ClocksMonotonicClock | I::ClocksSystemClock => Gate::Baseline,
        I::RandomRandom | I::RandomInsecure | I::RandomInsecureSeed => Gate::Baseline,
        I::CliExit => Gate::Baseline,
        I::CliEnvironment => Gate::Environment,
        I::CliStdin | I::CliStdout | I::CliStderr => Gate::Stdio,
        I::CliTerminalInput
        | I::CliTerminalOutput
        | I::CliTerminalStdin
        | I::CliTerminalStdout
        | I::CliTerminalStderr => Gate::Stdio,
        I::FilesystemTypes | I::FilesystemPreopens => Gate::Filesystem,
        I::SocketsTypes | I::SocketsIpNameLookup => Gate::Sockets,
    }
}

/// The gate of each interface wasmtime-wasi-http 51 links with
/// `wasmtime_wasi_http::p3::add_to_linker`. No wildcard arm, on purpose.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn http_gate(interface: wasmtime_wasi_http::p3::Interface) -> Gate {
    use wasmtime_wasi_http::p3::Interface as I;
    match interface {
        I::HttpClient | I::HttpTypes => Gate::Http,
    }
}

/// Every WASI 0.3 interface a guest can import on this host, with its gate:
/// the table in the module docs. Tests check probe guests against it.
/// `wasi:cli/types` and `wasi:clocks/types` hold types only.
pub(super) const LINKED_INTERFACES: &[(&str, Gate)] = &[
    ("wasi:cli/environment@0.3.0", Gate::Environment),
    ("wasi:cli/exit@0.3.0", Gate::Baseline),
    ("wasi:cli/types@0.3.0", Gate::Baseline),
    ("wasi:cli/stdin@0.3.0", Gate::Stdio),
    ("wasi:cli/stdout@0.3.0", Gate::Stdio),
    ("wasi:cli/stderr@0.3.0", Gate::Stdio),
    ("wasi:cli/terminal-input@0.3.0", Gate::Stdio),
    ("wasi:cli/terminal-output@0.3.0", Gate::Stdio),
    ("wasi:cli/terminal-stdin@0.3.0", Gate::Stdio),
    ("wasi:cli/terminal-stdout@0.3.0", Gate::Stdio),
    ("wasi:cli/terminal-stderr@0.3.0", Gate::Stdio),
    ("wasi:clocks/types@0.3.0", Gate::Baseline),
    ("wasi:clocks/monotonic-clock@0.3.0", Gate::Baseline),
    ("wasi:clocks/system-clock@0.3.0", Gate::Baseline),
    ("wasi:random/random@0.3.0", Gate::Baseline),
    ("wasi:random/insecure@0.3.0", Gate::Baseline),
    ("wasi:random/insecure-seed@0.3.0", Gate::Baseline),
    ("wasi:filesystem/types@0.3.0", Gate::Filesystem),
    ("wasi:filesystem/preopens@0.3.0", Gate::Filesystem),
    ("wasi:sockets/types@0.3.0", Gate::Sockets),
    ("wasi:sockets/ip-name-lookup@0.3.0", Gate::Sockets),
    ("wasi:http/client@0.3.0", Gate::Http),
    ("wasi:http/types@0.3.0", Gate::Http),
];

/// Link WASI 0.3 beside the WASI 0.2 imports already in `linker`:
///
/// - wasi:http 0.3 only when `http_enabled` (the two-key gate of the 0.2
///   path: the `http` capability and an `EgressPolicy`);
/// - fidius's resolve-and-pin `ip-name-lookup` in place of wasmtime's when
///   `name_lookup_shadow` (the 0.2 condition: a `tcp` / `udp` grant and an
///   `EgressPolicy`).
pub(super) fn add_to_linker(
    linker: &mut Linker<HostState>,
    http_enabled: bool,
    name_lookup_shadow: bool,
) -> Result<(), CallError> {
    wasmtime_wasi::p3::add_to_linker(linker).map_err(wasm_error)?;
    if http_enabled {
        wasmtime_wasi_http::p3::add_to_linker(linker).map_err(wasm_error)?;
    }
    if name_lookup_shadow {
        add_name_lookup_shadow(linker)?;
    }
    Ok(())
}

/// Replace wasmtime's `wasi:sockets/ip-name-lookup@0.3.0` with fidius's
/// resolve-and-pin form (FIDIUS-I-0034, the 0.3 twin of
/// `crate::executor::name_lookup`): `EgressPolicy::authorize_dns` runs before
/// the lookup, and the result is pinned in the store's `PinTable`, which the
/// `socket_addr_check` of `build_wasi_ctx` reads to give the policy the name
/// the guest dialed.
fn add_name_lookup_shadow(linker: &mut Linker<HostState>) -> Result<(), CallError> {
    linker.allow_shadowing(true);
    let result =
        p3_ip_name_lookup::add_to_linker::<HostState, FidiusNameLookupP3>(linker, name_lookup_view);
    linker.allow_shadowing(false);
    result.map_err(wasm_error)
}

/// `HasData` marker of the 0.3 name-lookup shadow.
struct FidiusNameLookupP3;

impl HasData for FidiusNameLookupP3 {
    type Data<'a> = NameLookupView<'a>;
}

/// What the 0.3 lookup reads from the store: the pins, the policy and the
/// resolver of the 0.2 shadow.
struct NameLookupView<'a> {
    pins: &'a PinTable,
    policy: Option<&'a Arc<dyn EgressPolicy>>,
    resolver: &'a Resolver,
}

fn name_lookup_view(state: &mut HostState) -> NameLookupView<'_> {
    NameLookupView {
        pins: &state.pins,
        policy: state.hooks.policy.as_ref(),
        resolver: &state.resolver,
    }
}

impl p3_ip_name_lookup::Host for NameLookupView<'_> {}

impl<U> p3_ip_name_lookup::HostWithStore<U> for FidiusNameLookupP3 {
    async fn resolve_addresses(
        store: &Accessor<U, Self>,
        name: String,
    ) -> wasmtime::Result<Result<Vec<IpAddress>, LookupError>> {
        let (pins, policy, resolver) = store.with(|mut access| {
            let view = access.get();
            (
                view.pins.clone(),
                view.policy.cloned(),
                view.resolver.clone(),
            )
        });
        Ok(resolve_and_pin(name, policy.as_deref(), resolver, pins).await)
    }
}

/// The lookup of the 0.3 shadow, step for step the 0.2 shadow's
/// (`crate::executor::name_lookup`): lowercase the name; a denial by
/// `authorize_dns` fails with `permanent-resolver-failure` and resolves and
/// pins nothing; an IP literal resolves to itself and pins nothing; else
/// resolve on a blocking thread and pin before the guest sees an address.
/// One difference, from the 0.3 WIT: an empty result is `name-unresolvable`,
/// as `resolve-addresses` never succeeds with no address.
async fn resolve_and_pin(
    name: String,
    policy: Option<&dyn EgressPolicy>,
    resolver: Resolver,
    pins: PinTable,
) -> Result<Vec<IpAddress>, LookupError> {
    let name = name.to_ascii_lowercase();
    if let Some(policy) = policy {
        if policy.authorize_dns(&name).is_err() {
            return Err(LookupError::PermanentResolverFailure);
        }
    }
    if let Ok(ip) = name.parse::<IpAddr>() {
        return Ok(vec![IpAddress::from(ip.to_canonical())]);
    }
    wasmtime_wasi::runtime::spawn_blocking(move || {
        let ips: Vec<IpAddr> = resolver(&name)
            .map_err(|_| LookupError::NameUnresolvable)?
            .into_iter()
            .map(|ip| ip.to_canonical())
            .collect();
        if ips.is_empty() {
            return Err(LookupError::NameUnresolvable);
        }
        pins.lock().unwrap().record(&name, &ips);
        Ok(ips.into_iter().map(IpAddress::from).collect())
    })
    .await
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Each interface in wasmtime's lists has an entry in
    /// [`LINKED_INTERFACES`] with the same gate, and the table has nothing
    /// else but the types-only `wasi:cli/types` and `wasi:clocks/types`.
    #[test]
    fn the_table_matches_wasmtimes_lists() {
        use wasmtime_wasi::p3::Interface as W;
        use wasmtime_wasi_http::p3::Interface as H;
        let wasi = [
            (W::ClocksMonotonicClock, "wasi:clocks/monotonic-clock@0.3.0"),
            (W::ClocksSystemClock, "wasi:clocks/system-clock@0.3.0"),
            (W::RandomRandom, "wasi:random/random@0.3.0"),
            (W::RandomInsecure, "wasi:random/insecure@0.3.0"),
            (W::RandomInsecureSeed, "wasi:random/insecure-seed@0.3.0"),
            (W::CliExit, "wasi:cli/exit@0.3.0"),
            (W::CliEnvironment, "wasi:cli/environment@0.3.0"),
            (W::CliStdin, "wasi:cli/stdin@0.3.0"),
            (W::CliStdout, "wasi:cli/stdout@0.3.0"),
            (W::CliStderr, "wasi:cli/stderr@0.3.0"),
            (W::CliTerminalInput, "wasi:cli/terminal-input@0.3.0"),
            (W::CliTerminalOutput, "wasi:cli/terminal-output@0.3.0"),
            (W::CliTerminalStdin, "wasi:cli/terminal-stdin@0.3.0"),
            (W::CliTerminalStdout, "wasi:cli/terminal-stdout@0.3.0"),
            (W::CliTerminalStderr, "wasi:cli/terminal-stderr@0.3.0"),
            (W::FilesystemTypes, "wasi:filesystem/types@0.3.0"),
            (W::FilesystemPreopens, "wasi:filesystem/preopens@0.3.0"),
            (W::SocketsTypes, "wasi:sockets/types@0.3.0"),
            (W::SocketsIpNameLookup, "wasi:sockets/ip-name-lookup@0.3.0"),
        ];
        let http = [
            (H::HttpClient, "wasi:http/client@0.3.0"),
            (H::HttpTypes, "wasi:http/types@0.3.0"),
        ];
        let mut expected: Vec<(&str, Gate)> = wasi
            .iter()
            .map(|&(i, name)| (name, wasi_gate(i)))
            .chain(http.iter().map(|&(i, name)| (name, http_gate(i))))
            .collect();
        expected.push(("wasi:cli/types@0.3.0", Gate::Baseline));
        expected.push(("wasi:clocks/types@0.3.0", Gate::Baseline));
        expected.sort();
        let mut table = LINKED_INTERFACES.to_vec();
        table.sort();
        assert_eq!(table, expected);
    }
}
