---
title: "Capabilities & the WASM Sandbox"
---

<!--
Copyright 2026 Colliery, Inc.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

Native (cdylib) plugins run with the host's full authority — they can open files,
make network calls, and read the environment, because they are just shared
libraries. WASM component plugins are different: they run inside a wasmtime
sandbox with **no ambient authority**. A plugin can do nothing to the outside
world unless the package's `[wasm].capabilities` allow-list explicitly grants it.
This is the security reason to ship a plugin as a component.

## The model: WASI present, zero grants

A subtle but important design point (FIDIUS-T-0102): real components built by
standard toolchains *import* WASI interfaces (`wasi:cli`, `wasi:io`,
`wasi:clocks`, `wasi:filesystem`, …) even when the plugin never calls them — the
language runtime references them. An **empty** wasmtime `Linker` therefore can't
even instantiate such a component.

So fidius does **not** use an empty linker. Instead it:

1. Wires `wasmtime-wasi` into the `Linker` so any conforming component
   instantiates, **and**
2. Gives the guest a **deny-all `WasiCtx`** — no filesystem preopens, no
   environment, no inherited stdio, no sockets.

The WASI *interfaces* are present (so the component links), but they are backed
by a context that grants **nothing**. Capabilities in the manifest selectively
open specific facets of that context.

## Declaring capabilities

Capabilities are a string allow-list under `[wasm]` in `package.toml`:

```toml
[wasm]
component = "plugin.wasm"
capabilities = ["clocks", "random", "stdout"]
```

An **empty or absent** list (`capabilities = []`) is the default: a fully
deny-all sandbox. `fidius package inspect` surfaces this list prominently — it is
the single most security-relevant field a deployer reviews before trusting a
plugin.

### Recognized capabilities

| Capability          | Grants                                                        |
| ------------------- | ------------------------------------------------------------- |
| `env:VAR_NAME`      | Read **one** named host env var (e.g. `env:LOG_LEVEL`). Bare `env` is **rejected** — see below |
| `fs:ro:<path>` / `fs:rw:<path>` | Read-only / read-write access to **one** directory (e.g. `fs:ro:/etc/certs`). Bare `fs` is **rejected** — see below |
| `args`              | Read process arguments                                        |
| `stdout` / `stderr` | Write to the host's standard out / error. With no `stderr` grant, the end of the text is only in the error of a call that traps |
| `stdin`             | Read the host's standard input                                |
| `network` / `sockets` | Raw outbound sockets + DNS (coarse; SSRF floor applied — see below) |
| `http`              | Brokered outbound HTTP via `wasi:http` — **only** with a host `EgressPolicy` (see below) |
| `tcp`               | Policy-gated outbound **TCP** via `wasi:sockets` (`std::net::TcpStream`) — **only** with a host `EgressPolicy` whose `authorize_tcp` allows the peer (see below) |
| `udp`               | Policy-gated outbound **UDP** via `wasi:sockets` — the symmetric counterpart of `tcp`, gated per-datagram by `authorize_udp` (see below) |
| `clocks`            | Wall/monotonic clocks (always available; accepted as a no-op) |
| `random`            | Secure randomness (always available; accepted as a no-op)     |

### `env` is per-variable, never inherit-all

Bare `env` (which would grant the guest **every** host environment variable — i.e.
all your secrets: `AWS_SECRET_ACCESS_KEY`, `DATABASE_URL`, tokens) is **rejected at
load** with a clear error. Grant exactly the variables a connector needs, by name:

```toml
capabilities = ["env:STRIPE_API_BASE", "env:LOG_LEVEL"]
```

Each `env:NAME` exposes that one variable's value (skipped if it isn't set on the
host). This keeps host secrets out of an untrusted guest's reach and is what makes
host-side credential injection (below) meaningful.

Unknown names **fail closed**: a manifest listing a capability fidius doesn't
recognize (a typo, or an unsupported one) is rejected at load with a clear error,
rather than silently granting nothing. This is verified by the
`unknown_capability_rejected_at_load` test.

### Filesystem is per-directory, never whole-FS

Filesystem access is **path-scoped** (FIDIUS-A-0008): you grant exactly one
directory, read-only or read-write:

```toml
capabilities = ["fs:ro:/etc/myapp/certs", "fs:rw:/var/lib/myapp/cache"]
```

The host **preopens** that directory; WASI's capability model then scopes the guest
to it — there is no path-traversal escape and no ambient filesystem. `fs:ro:` grants
read-only (the guest physically cannot write); `fs:rw:` grants read + write. A
non-existent granted directory is skipped, so the guest's `open()` fails with a
normal error rather than crashing the host.

Bare `fs` / `filesystem` (the **whole** filesystem — every file and secret) is
**rejected at load**, exactly like bare `env`. Deny-all remains the default: with no
`fs:*` grant, the guest has no filesystem at all. The host decides which paths to
grant — fidius ships the mechanism (preopens), not a path policy.

### Raw sockets (`network`/`sockets`) are coarse — prefer `http`

`network`/`sockets` grant **raw** `wasi:sockets`: outbound TCP/UDP plus DNS, with
no per-host filtering and no place for the host to inspect or decorate a
connection. There is no broker seam, so it cannot be scoped the way HTTP can.

A **baseline SSRF floor** is always applied to this grant: connections to
loopback, link-local (including the cloud metadata IP `169.254.169.254`),
RFC-1918 private ranges, and unique-local addresses are **rejected** — checked on
the *resolved* address, so a hostname that resolves (or rebinds) to an internal IP
is caught too. This floor is a safety net, *not* a policy: it stops the worst
SSRF targets but still lets the plugin reach any *public* host. So treat
`network`/`sockets` as "this plugin may talk to the public internet" and reserve
it for trusted plugins. For the common case — a connector that fetches from a
specific REST API — use **`http`** instead: it is host-brokered and policy-gated
(next section).

## Brokered outbound HTTP (`wasi:http`)

A sandboxed connector whose job is to fetch from an API needs outbound HTTP. The
`http` capability provides it through `wasi:http`, but with a deliberately strict
shape — because an unrestricted egress grant is a sandbox-defeating footgun (it is
a textbook **SSRF** primitive: a hostile or compromised connector could point a
"fetch" at `http://169.254.169.254/…` to steal cloud credentials, or at an
internal admin service).

### fidius ships the mechanism, not the policy

fidius does **not** contain an allow-list, an SSRF denylist, or any credential
logic. What is "internal", which hosts are acceptable, and where secrets live are
all *deployment-specific* — fidius can't know them, and a partial built-in guard
would imply a safety guarantee it can't keep. Instead the host application
supplies an **`EgressPolicy`** hook, and **that hook is the security boundary**.
(This is the same "mechanism, not policy" stance as the streaming pipe — see ADR
FIDIUS-A-0004.)

### Two-key, fail-closed

Outbound HTTP is enabled only when **both** keys are present:

1. **The package declares it** — `capabilities = ["http", …]` in `package.toml`.
   This is *intent*, visible to whoever reviews/signs the connector.
2. **The host supplies an `EgressPolicy`** — give one to `PluginHost`:

   ```rust
   // Host-wide default: every load_wasm'd plugin uses this policy.
   let host = PluginHost::builder().search_path(dir).egress(my_policy).build()?;
   // (already hold an `Arc<dyn EgressPolicy>`? use `.egress_policy(arc)` instead.)
   let p = host.load_wasm("rest-connector", &Connector_WASM_DESCRIPTOR)?;

   // Or per-plugin (isolate connectors — a host-wide policy can't tell which
   // plugin is calling, only what the request is):
   let p = host.load_wasm_with_egress("rest-connector", &desc, stripe_only_policy)?;
   ```

Miss either key and the `wasi:http` imports are simply **not linked**: a component
that imports `wasi:http/outgoing-handler` then fails to instantiate (fails closed
at load). Neither an untrusted package alone nor a forgetful host alone can open
the network.

Every outbound request is a host call across the sandbox boundary, so the hook is
a **per-request** checkpoint — not a one-time gate. fidius calls
`authorize(&mut parts)` before *every* request, then dispatches (or, on `Err`,
refuses and the guest sees an HTTP error):

```rust
use fidius_host::executor::{EgressPolicy, EgressDenied};

pub trait EgressPolicy: Send + Sync + 'static {
    /// Inspect `parts.uri` / `parts.method`, mutate `parts.headers` to inject
    /// credentials, or return `Err` to deny. Called before every request.
    fn authorize(&self, parts: &mut http::request::Parts) -> Result<(), EgressDenied>;
}
```

### Your hook is the security boundary — the checklist

Because fidius enforces *nothing* about the destination, a real policy MUST:

- **Allow-list the destination host** — only let through the host(s) the connector
  is supposed to reach (e.g. `api.stripe.com`). Default-deny everything else.
- **Block SSRF / metadata targets** even for an allow-listed name — reject the
  cloud metadata IP `169.254.169.254`, loopback (`127.0.0.0/8`, `::1`),
  link-local (`169.254.0.0/16`, `fe80::/10`), private ranges
  (`10/8`, `172.16/12`, `192.168/16`) and ULA (`fc00::/7`).
- **Mind DNS rebinding** — an allow-listed *name* can resolve to an internal IP.
  Fully closing this means resolving the host yourself and pinning the connection
  to a vetted IP. At minimum, document the residual risk.
- **Inject credentials host-side** — add `Authorization`/tokens here so the guest
  never holds the secret. (Note: this only holds if the connector is *not* also
  granted `env` — a coarse `env` grant leaks every host secret regardless. See the
  warning below.)

### A worked reference policy

This is the shape an embedder writes — copy and harden it; fidius does not ship it
as an API:

```rust
use std::collections::HashSet;
use std::net::IpAddr;
use fidius_host::executor::{EgressPolicy, EgressDenied};

struct ApiEgress {
    allowed_hosts: HashSet<String>,        // e.g. {"api.stripe.com"}
    bearer: Option<String>,                // host-side secret, never in the .wasm
    allow_loopback: bool,                  // true ONLY for local tests
}

impl EgressPolicy for ApiEgress {
    fn authorize(&self, parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        let authority = parts.uri.authority().ok_or_else(|| EgressDenied::new("no authority"))?;
        let host = authority.host();

        // 1. allow-list
        if !self.allowed_hosts.contains(host) {
            return Err(EgressDenied::new(format!("host not allowed: {host}")));
        }
        // 2. SSRF guard on literal IPs (rebinding of a name is a documented residual)
        if let Ok(ip) = host.parse::<IpAddr>() {
            let internal = ip.is_loopback() || is_link_local(&ip) || is_private(&ip);
            if internal && !(self.allow_loopback && ip.is_loopback()) {
                return Err(EgressDenied::new(format!("internal address blocked: {ip}")));
            }
        }
        // 3. credential injection — guest never sees the secret
        if let Some(token) = &self.bearer {
            parts.headers.insert(
                http::header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            );
        }
        Ok(())
    }
}
```

(`is_link_local`/`is_private` are small helpers over `IpAddr`; the metadata IP
`169.254.169.254` is link-local, so it's covered. The egress E2E test in
`crates/fidius-host/tests/wasm_egress_e2e.rs` exercises allow/deny/fail-closed
against a real `wasi:http` guest with policies like this.)

### Response observation + auth-retry: `on_response` (opt-in)

A policy that injects credentials has a failure mode `authorize` alone can't
heal: the injected token **expires mid-run**, the API answers 401, and the
guest — which by design knows nothing about credentials — just fails. The
response hook closes that loop with the standard HTTP-client pattern: *on
401, refresh the credential and replay that one request, once*.

Opt in by overriding two methods:

```rust
use fidius_host::executor::{EgressPolicy, EgressDenied, ResponseDirective};

impl EgressPolicy for ApiEgress {
    fn authorize(&self, parts: &mut http::request::Parts) -> Result<(), EgressDenied> {
        // ... allow-list / SSRF checks ...
        // stamp the CURRENT token (re-minting it first if we invalidated it)
        Ok(())
    }

    // Opt-in gate: without this, the dispatch path is byte-identical to a
    // fidius without the hook (no observation, zero overhead).
    fn observes_responses(&self) -> bool { true }

    // Called with the response HEAD (status + headers, never the body)
    // before the guest sees it.
    fn on_response(
        &self,
        _request: &http::request::Parts,   // as dispatched (post-authorize)
        status: http::StatusCode,
        _headers: &http::HeaderMap,
        retry_available: bool,
    ) -> ResponseDirective {
        if status == http::StatusCode::UNAUTHORIZED && retry_available {
            self.invalidate_cached_token();   // the re-run authorize re-mints
            return ResponseDirective::RetryOnce;
        }
        ResponseDirective::Forward
    }
}
```

On `RetryOnce`, fidius discards the response, re-runs `authorize` on a
**fresh, clean clone** of the original request (so the policy re-stamps from
scratch — it never sees its own stale header), dispatches again, and forwards
the second response to the guest unconditionally. The guest sees exactly one
response per request; a healed 401 is invisible to it.

The guardrails:

- **Bounded by fidius**: at most one retry per guest request — a policy
  cannot loop. The second response's `on_response` gets
  `retry_available = false` and its directive is ignored.
- **Replayable bodies only**: the request body is captured up to 64 KiB for
  replay. A body finished before dispatch (bodiless GETs, small JSON POSTs —
  the typical connector shape) is always replayable; a body that streamed
  past the cap, carried trailers, or was still streaming when the response
  arrived is not — `RetryOnce` is then ignored (`retry_available` says so up
  front) and the response forwards untouched. A WASI 0.3 guest's body
  arrives after dispatch starts, so on this path fidius waits up to 50 ms
  for it to finish before it dispatches (see [WASI 0.3 guests](#wasi-03-guests)).
- **Two-key unchanged**: only requests that passed `authorize` are observed,
  and the retry re-passes `authorize`. If that re-run *denies* (the re-mint
  failed), the guest gets the same generic denied error as any refused
  request.
- **Timeouts are per attempt**, so a retried request can take up to ~2× the
  configured budget.

The E2E suite in `crates/fidius-host/tests/response_hook_e2e.rs` exercises
the full loop — a real guest whose single fetch succeeds while the wire saw
401-then-200 with a fresh credential on the second request.

### The guest side: `fidius_guest::http`

The policy is half the loop; the connector is the other half. A connector written
with the fidius macros makes its outbound call through **`fidius_guest::http`** —
no hand-written WIT, no raw `wasi:http` bindings:

```rust
#[plugin_impl(Source, crate = "fidius_guest")]
impl Source for MySource {
    fn read(&self, cfg: Config) -> fidius_guest::Stream<Record> {
        // Brokered by the host EgressPolicy. Err == denied / blocked / unreachable.
        let resp = fidius_guest::http::get(&cfg.url).expect("fetch");
        // … parse resp.text() / resp.body into records …
    }
}
```

Declaring `capabilities = ["http"]` in `package.toml` is all the extra wiring:
`#[plugin_impl]` auto-exports the component and `fidius_guest::http` contributes
the `wasi:http` import — the two `wit_bindgen::generate!` compose into one
component automatically, with no macro change. The module is `wasm32-wasip2`-only;
a native/cdylib connector uses a normal HTTP client directly (it already has the
host's authority). *Unify the contract, not the capabilities* — the trust tiers
legitimately differ.

**Timeouts.** Set a per-request timeout so a slow upstream fails fast instead of
hanging the call — it bounds the connect, first-byte, and between-bytes waits via
`wasi:http`'s `request-options`:

```rust
use core::time::Duration;
let req = fidius_guest::http::Request::get(url).timeout(Duration::from_secs(5));
match fidius_guest::http::send(req) {
    Ok(resp) => { /* … */ }
    Err(e) => { /* timed out / denied / transport error */ }
}
```

The bare `get`/`post` helpers apply no fidius timeout (the host/runtime default
applies); reach for `Request::…​.timeout(…)` + `send` when you need a bound.

### HTTPS to a private CA: `tls_roots`

The host makes each `wasi:http` request for the guest. By default, the host
trusts only the public CA roots (the webpki roots). It does not read the trust
store of the operating system. Thus a request to an internal host whose
certificate comes from a private CA fails with a TLS error.

To trust a private CA, give its PEM bundle to the host builder:

```rust
use fidius_host::{PluginHost, TlsRoots};

let roots = TlsRoots::from_pem(std::fs::read("/etc/ssl/private-ca.pem")?)?;
let host = PluginHost::builder()
    .egress(my_policy)
    .tls_roots(roots)
    .build()?;
```

- The roots apply to each WASM plugin that the host loads, for WASI 0.2 and
  WASI 0.3 requests.
- The host trusts the public roots and the added roots.
- The roots do not give egress. The plugin must declare `http`, and your
  policy must allow each request.
- `TlsRoots::from_pem` reads each `CERTIFICATE` block and ignores other blocks.
  It returns an error if the bundle has no certificate or if a certificate is
  not valid.
- A low-level `WasmComponentExecutor` takes the roots with
  `set_tls_roots(roots)`. Call it before `configure` and before the first call.

### Version compatibility (the contract)

`fidius_guest::http` pins **one** `wasi:http` version for the whole ecosystem
(vendored at `crates/fidius-guest/wit`, matched to the host's
`wasmtime-wasi-http`; see ADR *WASM guest wasi:http — pinned client contract*).
The rule a distributed connector can rely on:

> A wasm plugin built against **fidius-guest X** runs on any **fidius-host ≥ X**
> within the same `wasi:http` line. Upgrading the host (newer wasmtime) does not
> break existing connectors — WASI 0.2 is a stable line, so a newer host satisfies
> an older import. WASI 0.3 is added **beside** 0.2, not in place of it
> (FIDIUS-A-0012): a host with the `wasi-p3` feature serves both lines, so a
> 0.2 connector keeps loading.

Each line has its own pin. The 0.2 client is vendored in `fidius-guest`; the
0.3 client (`fidius_guest::http::p3`) pins `wasip3 = "=0.9.0"`, which is
WASI 0.3.0, the version wasmtime 51 provides. On each line the guest's patch
must be at most the host's: a guest that imports `wasi:http` 0.3.1 or newer is
refused at load, although wasmtime itself would accept it.

fidius treats the guest's `wasi:http` version as a *published ABI*: it moves
rarely and deliberately, never to chase a wasmtime patch. The macro-authored
connector E2E (`crates/fidius-host/tests/macro_egress_e2e.rs`) is the drift guard
— if the guest's pinned version ever diverges from the host's, that test fails to
instantiate (red in CI) before it can ship.

### A note on `env` vs credential injection

Injecting a secret in the hook only keeps it from the guest **if that guest can't
read it another way**. This is why `env` is **per-variable** (`env:VAR_NAME`) and
bare `env` (inherit-all) is rejected: a connector you broker HTTP for can't reach
your other secrets through the environment. The one rule that remains yours: don't
grant a connector `env:THE_SECRET_VAR` for the very token you're injecting on its
behalf — broker it in the hook *or* expose it via `env`, not both.

## Policy-gated outbound TCP (`wasi:sockets`)

Some connectors don't speak HTTP. A database or warehouse driver speaks a **raw
binary wire protocol over TCP** — Postgres on `:5432`, MySQL on `:3306`, a
message broker — which a host cannot broker as HTTP. The `tcp` capability opens
exactly that seam: outbound TCP through `wasi:sockets`, under the **same two-key,
fail-closed gate** as `http`.

The crucial enabler is that on `wasm32-wasip2`, Rust's `std::net::TcpStream`
**is** `wasi:sockets` (std's net layer calls wasi-libc's socket functions). So a
**pure-Rust, sync** driver built on `std::net::TcpStream` — with `rustls` layered
on top for TLS — compiles to a component and runs fully sandboxed. No tokio/mio
(no epoll/kqueue in wasm), no libpq (C won't cross-compile to wasip2): a sync
driver over `std::net` is the shape that fits a WASI 0.2 guest. The host side of
each socket call is async, so a guest that waits on the network does not hold a
host thread.

### Two-key, fail-closed

```toml
# package.toml — key #1: the package declares intent
[wasm]
capabilities = ["tcp"]
```

```rust
// host — key #2: the EgressPolicy decides actual reachability, per connect
use fidius_host::executor::{EgressPolicy, EgressDenied};
use std::net::SocketAddr;

struct DbEgress;
impl EgressPolicy for DbEgress {
    // http is required by the trait; a TCP-only connector denies it.
    fn authorize(&self, _p: &mut http::request::Parts) -> Result<(), EgressDenied> {
        Err(EgressDenied::new("http not used by this connector"))
    }
    // The TCP gate: allow exactly the database endpoint, deny everything else.
    fn authorize_tcp(&self, addr: &SocketAddr) -> Result<(), EgressDenied> {
        let allow: SocketAddr = "203.0.113.10:5432".parse().unwrap();
        if *addr == allow { Ok(()) } else { Err(EgressDenied::new("not allow-listed")) }
    }
}
```

`authorize_tcp` is called for **every** outbound connect, on the **resolved**
peer (`IP:port`). Only `TcpConnect` reaches the policy; `bind`/`listen` and UDP
are refused outright, so the grant is strictly outbound `tcp.connect`.

> `authorize_tcp` **defaults to deny**. An existing HTTP-only `EgressPolicy`
> therefore never silently gains TCP reach — you opt in by overriding it.

### Hostname allow-lists: `authorize_tcp_target` (resolve-and-pin)

IP allow-lists are operationally brittle — managed database endpoints (RDS,
Cloud SQL, Azure) rotate IPs on failover. To allow-list by **name**, override
`authorize_tcp_target` instead: fidius **resolves-and-pins** the guest's
`wasi:sockets` name lookups (it owns the lookup implementation), and every
connect arrives carrying the hostname the guest actually dialed:

```rust
use fidius_host::executor::{EgressPolicy, EgressDenied, TcpTarget};

impl EgressPolicy for DbEgress {
    // ...
    fn authorize_tcp_target(&self, target: &TcpTarget<'_>) -> Result<(), EgressDenied> {
        match target.host {
            // The name the guest dialed, pinned through fidius's own lookup.
            Some("db.internal") if target.addr.port() == 5432 => Ok(()),
            // IP-literal dials (no lookup, no pin) arrive as host: None — a
            // name-keyed policy denies them, the honest default.
            _ => Err(EgressDenied::new("not allow-listed")),
        }
    }
}
```

The default `authorize_tcp_target` delegates to `authorize_tcp(&target.addr)`,
so a policy that only overrides the old method is byte-identical. The pin
narrows lookup→connect TOCTOU to "an address this instance was actually given
for that name" (it cannot eliminate it); pins live per store — per call for
normal dispatch, for the instance's lifetime on a configured resident
instance, where a re-resolution replaces the pin wholesale (a rotated-away IP
loses the name's authority immediately).

There is also `authorize_dns(&self, name: &str)` — a hook on the lookup
itself, called **before** resolution. It **defaults to allow** (name lookup is
already open whenever the tier is granted; the connect stays gated
regardless), but overriding it stops a granted guest from probing arbitrary
DNS: a denial fails the lookup exactly like an unresolvable name.

Miss either key and the connect is refused: with no policy (or no `tcp`
capability) **no socket check is installed**, so the deny-all `WasiCtx` rejects
every connect. (One difference from `http`: because `wasi:sockets` is always
present in the linker, this fail-closed is at **connect time**, not instantiate
time — but the guest still reaches nothing.) The guest sees a normal
`std::io::Error`; a denied egress is indistinguishable from an unreachable host,
by design.

### `tcp` vs `network`/`sockets`

Both reach TCP, but they are different tiers:

- **`network`/`sockets`** — coarse raw sockets (TCP **and** UDP), no per-target
  embedder policy, with only the built-in **SSRF floor**. "This plugin may talk
  to the public internet." For trusted plugins.
- **`tcp`** — TCP-connect only, every connect routed through the embedder's
  `authorize_tcp`, no ambient reach. "This plugin may talk to exactly the
  endpoints my policy allows." The right choice for an untrusted DB connector.

There is also **`udp`** — the symmetric counterpart of `tcp`, gated per-datagram
by `EgressPolicy::authorize_udp` (also default-deny). `tcp` and `udp` are the same
policy-gated tier and **compose** (one connector may declare both; they share a
single dispatching check).

The policy-gated tier (`tcp`/`udp`) and the coarse tier (`network`/`sockets`) are
**mutually exclusive**: a package declares one tier *or* the other, not both.
Internally each installs the same single `socket_addr_check`, so granting both
would silently keep only one gate (the SSRF floor or the per-peer policy)
depending on capability order — load fails loudly instead, so the gate an operator
vets is the gate that runs.

### The guest side: `fidius_guest::sockets`

A connector reaches the wire through **`fidius_guest::sockets::tcp`** — a thin,
blocking wrapper over `std::net::TcpStream` that implements `Read` + `Write`, so a
byte-oriented driver and a TLS stack compose directly:

```rust
use std::io::{Read, Write};
use fidius_guest::sockets::tcp;

// Allowed only if the host's authorize_tcp permits the resolved db:5432.
let mut conn = tcp::connect("db.internal", 5432)?;

// TLS over the sandboxed stream (rustls needs Read + Write — TcpStream has both):
let mut tls = rustls::Stream::new(&mut client_conn, &mut conn);
tls.write_all(startup_packet)?;
```

Unlike `fidius_guest::http`, this module is **not** `wasm32-wasip2`-only — it is
backed by `std::net`, so the identical source compiles for the host too (a normal
socket). *Unify the contract, not the capabilities.*

> **TLS note.** Production Postgres usually wants TLS. Use `rustls` with a
> wasm-friendly crypto provider; `ring`/`aws-lc-rs` can be awkward on wasm, so
> this is a layer to clear in the driver, independent of the egress mechanism
> above.
>
> The guest's TLS stack selects its own CA roots. The host `tls_roots` setting
> applies only to `wasi:http`. To trust a private CA over a socket, put the
> roots in the guest, or grant a read-only directory (`fs:ro:<dir>`) that holds
> the PEM bundle and load it in the guest.

## WASI 0.3 guests

A guest built for `wasm32-wasip3` uses WASI 0.3: its `async fn` methods are
async exports (see [Async calls](../async-calls/)). The host loads such a
component only with the `wasi-p3` feature of `fidius-host`. Without the
feature, the load fails with an error that names it. A host with the feature
serves WASI 0.2 and WASI 0.3 components from one engine.

`wasi-p3` uses wasmtime's `p3` modules of `wasmtime-wasi` and
`wasmtime-wasi-http`. Wasmtime 51 marks them experimental and not
semver-stable. Fidius keeps every use of them in one module
(`executor/wasm/p3.rs`), so a wasmtime change touches one place.

### Same grants as WASI 0.2

A WASI 0.3 guest gets no more than a WASI 0.2 guest. Each 0.3 interface that
the linker offers is under the grant that gates its 0.2 form. Most interfaces
read the same `WasiCtx` as their 0.2 form, so the same preopens, variables,
stdio and socket checks apply. The capability names in `package.toml` do not
change.

| WASI 0.3 interface (`@0.3.0`) | Gate (the same as its 0.2 form) |
|---|---|
| `wasi:cli/environment` | `env:VAR_NAME` (one variable each), `args`; no initial working directory |
| `wasi:cli/exit` | baseline: always linked, as in 0.2 |
| `wasi:cli/types` | types only: nothing to gate |
| `wasi:cli/stdin`, `stdout`, `stderr` | `stdin` / `stdout` / `stderr`; else empty input and discarded output (the end of `stderr` goes in the error of a call that traps) |
| `wasi:cli/terminal-input`, `terminal-output`, `terminal-stdin`, `terminal-stdout`, `terminal-stderr` | the same stdio grants |
| `wasi:clocks/types`, `monotonic-clock`, `system-clock` | baseline: always linked, as in 0.2 (`clocks` is a no-op grant) |
| `wasi:random/random`, `insecure`, `insecure-seed` | baseline: always linked, as in 0.2 (`random` is a no-op grant) |
| `wasi:filesystem/types`, `preopens` | `fs:ro:<path>` / `fs:rw:<path>` preopens |
| `wasi:sockets/types` | `tcp` / `udp` with an `EgressPolicy` (per peer), or `network` / `sockets` (SSRF floor); else every connect, bind and send is denied |
| `wasi:sockets/ip-name-lookup` | as `wasi:sockets/types`; under `tcp` / `udp` with a policy, fidius's resolve-and-pin lookup |
| `wasi:http/client`, `types` | linked only with the `http` capability **and** an `EgressPolicy` |

The baseline interfaces (exit, clocks, random, `cli/types`) are linked for
every WASI 0.3 guest with no grant, as they are for WASI 0.2. They give no
reach out of the sandbox.

Wasmtime's own WASI 0.3 name lookup resolves any name. Under `tcp` / `udp`
with a policy, fidius replaces it, as it does for 0.2: `authorize_dns` runs
first, and the address the guest gets is pinned for the later connect
(see [Hostname allow-lists](#hostname-allow-lists-authorize_tcp_target-resolve-and-pin)).

### wasi:http 0.3 and the egress policy

A wasi:http 0.3 request goes through the same egress hook as a 0.2 request.
`EgressPolicy::authorize` decides it, a denied request gets the same generic
denied error, the guest's timeouts apply, and `on_response` with its single
retry works. The embedder's `EgressPolicy` needs no change.

One difference is in the body. A WASI 0.2 guest finishes its request body
before dispatch. A WASI 0.3 guest's body is a stream that the store pipes in
after dispatch starts. So, for a policy that observes responses
(`observes_responses() == true`), fidius waits up to **50 ms** for the body to
finish before it dispatches:

- A request with no body (a plain GET) or a short body finishes in that time.
  It is replayable, so a 401 can be retried once, as on WASI 0.2.
- A body that is still streaming after 50 ms is dispatched anyway. It is not
  replayable: `on_response` gets `retry_available: false`, and `RetryOnce` is
  ignored.

A policy that does not observe responses has no wait: its requests dispatch
at once, as before.

The guest side is `fidius_guest::http::p3` (`get`, `post`, `send`), the async
form of `fidius_guest::http`, with the same `Request` and `Response` types.

## Guest CPU: epoch interruption, no fidius timeout

Every guest call runs with wasmtime's epoch interruption on
(FIDIUS-A-0012 section 4). One ticker thread per process advances the epoch
every 10 ms, and at each tick a running guest yields to the host's async
runtime. So a guest that loops without awaiting does not hold a runtime
thread: wrap the async call in your own timeout, and when the timeout drops
the call, the thread is free.

```rust
let out = tokio::time::timeout(
    Duration::from_secs(5),
    executor.call_async(method, args),
).await;
```

Fidius has no timeout of its own: the time limit is the host's. The sync
`call` blocks on the same async call, so a sync call to a guest that loops
for ever does not return.

## Cancel: a dropped call drops its store

Wasmtime cannot cancel one guest task; it can only drop the store the task
runs in. So in fidius, dropping the future of an async call drops its store
(FIDIUS-A-0012 section 4). The guest call ends, and what it held is released:
its sockets and HTTP requests close, and its resources and host-function
access go with the store.

- **Unary call (no config):** each call has its own store, so a drop ends
  that call only. Other calls in flight go on.
- **Configured instance:** the instance has one store, so it runs **one call
  at a time**; a second call waits until the first ends or is dropped. A
  dropped call drops the instance's store. The next call builds the instance
  again from its saved config (a fresh store, fresh WASI context, fresh
  hostname pins; the same grants and egress policy). **In-memory state is
  lost**: a plugin that needs state passes it in and out through its calls
  (a trigger's cursor goes in and out through `poll`). If that build fails,
  the call gives a `CallError::Backend`, and the next call tries again. For
  calls at the same time, hold several configured instances.

The config of a configured instance stays in host memory for the rebuild,
as before; fidius does not log it.

## How a deployer reasons about it

Because the package is **signed** (see [Signing Plugins](../../tutorials/signing-plugins/))
and the signature covers the whole package including `package.toml`, the
capability list cannot be altered after signing without invalidating the
signature. So the trust workflow is:

1. `fidius package inspect` the package and read the `Capabilities` line.
2. Decide whether those grants are acceptable for this plugin's job.
3. Verify the signature against a trusted key (`require_signature(true)` +
   `trusted_keys`), which also guarantees the capability list is the one the
   signer approved.

A plugin asking for `network` when it claims to be a pure data transform is a red
flag the allow-list makes visible.

## Relation to the interface hash

Capabilities are about *authority*; the `fidius-interface-hash` is about
*contract integrity* (the plugin implements the interface the host expects). They
are independent: the hash check rejects a plugin built against the wrong
interface; the capability list bounds what a correctly-typed plugin may do; and
the signature is the security boundary over both. See the
[WASM Component ABI](../wasm-component-abi/) for the hash, and
[Your First WASM Plugin](../../tutorials/your-first-wasm-plugin/) for the end-to-end
flow.
