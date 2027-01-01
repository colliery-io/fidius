<!-- Copyright 2026 Colliery, Inc. Licensed under Apache 2.0 -->

# Changelog

## 0.7.1 — unpack limits and a verified library for the plugin catalog

Three additions to the plugin catalog (FIDIUS-T-0261). Code for 0.7.0 compiles with no
change, and a native plugin that was built with 0.7.0 loads.

### Changed

- **Stricter:** `Catalog::load` refuses a build of a Rust package when the source digest
  in its signed `build.json` is not the package digest of the version. The error is
  `CatalogError::Mismatch` with the two digests. `Catalog::build` and `add_build` always
  make them equal. So this can only refuse an entry that something else changed or
  wrote, such as your own index. To correct it, publish a new version.
- The error for an archive with very long names or headers says the limit in bytes.

### Added

- `CatalogBuilder::unpack_options` sets the limits of an unpacked package: its size, its
  number of files, and its size against the archive. The type is `UnpackOptions`, also
  in `fidius::catalog`. The defaults stay: 500 MiB, 10,000 and 10.
- `Catalog::verified_library` gives the path of a verified library and does not load it,
  for a host that loads in a different process. The value `VerifiedLibrary` keeps the
  file from a prune of the cache, and has the digests of the library and of its source.

## 0.7.0 — the plugin catalog, and a host refuses a plugin that it cannot call safely

A native plugin could run the wrong method, or end the host process, with no
error. This release closes the known cases (FIDIUS-T-0240, FIDIUS-T-0242,
FIDIUS-T-0243). It also fixes signed packages and optional methods.

New: the plugin catalog (COLLIERY-I-0738). A host publishes, stores, verifies and
loads plugins from authors, with one call for native, Python and WASM plugins. It is
off by default: turn on the feature `catalog` of `fidius`. See
[Publish and Load Plugins with the Catalog](docs/src/content/docs/how-to/plugin-catalog.md)
and [The Trust Model of the Catalog](docs/src/content/docs/explanation/catalog-trust.md).

To upgrade:

1. Build each native (cdylib) plugin again with fidius 0.7. A 0.7 host refuses
   the old ones.
2. Add a `?` after `PluginHandle::from_loaded(..)` and
   `<Trait>Client::from_handle(..)`.
3. Delete each call of `load_policy`.
4. Give the entry module of each Python package its own name, and start the host
   again to load a new version of one. Generate a stub from `fidius python-stub`
   again when the host refused it.

### Removed

- `LoadPolicy` and `PluginHostBuilder::load_policy` (FIDIUS-T-0225). The host
  never read the setting, so `Strict` and `Lenient` did the same, and the docs
  were wrong: only `require_signature` decides if the host accepts an unsigned
  plugin. Delete the call. To refuse unsigned plugins, use
  `require_signature(true)` with `trusted_keys`.

### Changed

- `<Trait>Client::from_handle` gives a `Result<Self, LoadError>` (FIDIUS-T-0243).
  Add a `?`. It refuses a plugin that does not have the interface of the client,
  see Fixed.
- `PluginHandle::from_loaded` gives a `Result<Self, LoadError>` (FIDIUS-T-0242).
  Add a `?`. `CdylibExecutor::from_loaded` and `from_loaded_with_config` do too.
- `LoadError` has three new variants, `InterfaceNameMismatch`, `MethodMoved` and
  `ConfigRefused`. A `match` with no `_` arm needs them. `PythonLoadError` has one,
  `ModuleFromElsewhere`.

### Added: the plugin catalog

- The features `catalog`, `catalog-postgres` and `catalog-object-store` of the
  `fidius` facade, off by default (FIDIUS-T-0237): the catalog is in
  `fidius::catalog`. The docs have a how-to page and a page about its trust model,
  and `examples/11_catalog` shows it.
- The crate `fidius-catalog` (FIDIUS-T-0230): names, entries, the storage traits `CatalogIndex` and
  `BlobStore`, a backend in local folders, and a test suite for a backend that
  a host writes (feature `testing`).
- `fidius_catalog::Catalog` lists the plugins of a namespace, changes the active
  version, removes a version, and prunes unused bytes from the store and from
  the local cache (FIDIUS-T-0234).
- The feature `postgres` of `fidius-catalog`: the index and the bytes in
  Postgres, and the migration for their tables (FIDIUS-T-0235). It takes a
  `deadpool-diesel` 0.7 pool.
- The feature `object-store` of `fidius-catalog`: the index and the bytes in S3,
  Google Cloud Storage, Azure or another object store (FIDIUS-T-0236). The host
  gives an `object_store` 0.14 client.
- The trust rules of the catalog (FIDIUS-T-0231, FIDIUS-A-0014): the key lists
  `author_keys` and `builder_keys`, `allow_unsigned` for development, the signed
  `build.json`, and the trait `Signer` for a key in a key service.
- Version rules for each package in the catalog (FIDIUS-T-0257): `semver`, the
  default, or `increasing` whole numbers, with `Catalog::set_versioning`. A
  strict package takes only a version that is higher than each earlier one. A
  removed version stays used: no publish can use it again.
- `Catalog::publish_folder` and `publish_archive` publish a package, and
  `add_build` adds a library that a builder compiled to a published version
  (FIDIUS-T-0232). `Catalog::fetch` gives a builder the verified source.
- `Catalog::build` compiles a published Rust package, signs the library and adds it
  to the version, with one call (FIDIUS-T-0260). Also
  `package::build_package_isolated`, for a build that only the package decides.
- `Catalog::load` and `load_with` load a plugin of any runtime by name, and give
  its typed client (FIDIUS-T-0233): `catalog.load("blur@1.2.0::BoxBlur")`. Each
  load verifies the files in the local cache again. `load_latest` loads the
  highest version. The features `python` and `wasm` of `fidius-catalog` turn on
  the runtimes. Also `LoadOptions::sealed`, for a host that verifies the files
  that it loads.
- The trait `PluginManager` and its implementation `CatalogManager`
  (FIDIUS-T-0258): load, load the latest and unload plugins by name. The parts of
  a host share one client of a plugin.

### Added

- The `fidius` facade exports `WitType` (FIDIUS-T-0252). A WASM plugin with its
  own types needs no direct dependency on `fidius-macro`.
- `LoadedPlugin::method_metadata` and `trait_metadata` (FIDIUS-T-0242). They need
  no instance, so they also work for a plugin that needs a config.
- A native or WASM plugin can leave out an `#[optional]` method of the interface
  that it builds against (FIDIUS-T-0240). It did not compile before.
- `client_stream` in `fidius-core` and in the `fidius` facade, for WASM builds
  (FIDIUS-T-0241). A WASM plugin on the facade can now have a method with a
  `Stream` argument. It did not compile before.
- The `fidius` facade exports `TlsRoots` and `TlsRootsError` (feature `wasm`),
  and `PluginLibrary` and the modules `package` and `signing` (feature `host`)
  (FIDIUS-T-0239). A host needs no direct dependency on `fidius-host` for them.
  `fidius_host::package` exports `PackageError` and `PackageManifest`.
- `PluginHost::load_path` loads one plugin from an exact path, on any runtime,
  with `LoadOptions`: config, WASM grants, egress policy and host functions
  (FIDIUS-T-0228). It does not verify signatures: the caller does. Also new:
  `PluginInterface`, `HostFunctions` and the generated
  `<Trait>Binding::functions`.
- The trait `TypedClient` (FIDIUS-T-0229). `#[plugin_interface]` implements it
  for each generated client. It gives the interface of the client, and makes
  the client from a `PluginHandle`.
- A WASM component compiles once in a process (FIDIUS-T-0259). A later load of the
  same component, also with another config or other grants, makes a new instance from
  the compiled code. The process keeps the 32 components that were used last.
- `fidius_core::package::prepare_package`, the step that adds the Python
  dependencies, to call before a sign. Also `is_signed` and `PackChange`.

### Fixed

- `package::build_package` could give the library of a dependency, and did not find
  one outside the folder of the package, for example in a workspace
  (FIDIUS-T-0260). It now takes the file that cargo names.
- **An archive could unpack to more than the size limits** (FIDIUS-T-0232). The
  size in a PAX record, or a very long name, was not counted, so a small `.fid`
  could fill the disk or the memory. `unpack_package` also refuses an archive
  with something beside the folder of the package.
- **A Python plugin could run the code of another package** (FIDIUS-T-0254). When
  the entry modules of two packages had the same name, the second plugin ran the
  code of the first, with no error. This was also so for a new version of a
  package in the same process. The host now refuses the second one.
- **`fidius python-stub` made stubs that no host loads** (FIDIUS-T-0255), for an
  interface with a `Result`, a map, a tuple or an array: the interface hash was
  wrong. With a map or a type of your own, the file was also not valid Python.
  Generate such a stub again.
- When a native plugin panics in a stream, the error has the message of the panic
  (FIDIUS-T-0256). It had a fixed text. A panic in the drop of a stream ended the
  host process, and does not now. Build the plugin again.
- A Python plugin can give back `None` for an `Option`, and an enum
  (FIDIUS-T-0250). The host gave a decode error before.
- When a WASM plugin panics, the error of the call has the message of the panic
  (FIDIUS-T-0251). It had only a backtrace. The host takes the text from the
  stderr of the plugin, so it also works for plugins in other languages.
- **A native plugin with a config could end the host process** (FIDIUS-T-0242).
  With no config, or one that does not decode, the first call used a null
  instance. A panic in `configure` ended the process at once. Each one now gives
  `LoadError::ConfigRefused`. A panic in the `Drop` of a plugin ended the process
  too, and does not now. `fidius test` says that a plugin that needs a config is
  not tested. It crashed before.
- **A host could call the wrong method of a native plugin** (FIDIUS-T-0243). The
  typed client did not check the plugin. With a plugin of another interface, or
  one built before the methods of the trait moved, a call ran another method,
  with no error. `from_handle` and `in_process` now refuse such a plugin. A host
  that calls by index can do the check with `PluginHandle::check_interface`.
  Put a new optional method at the end of the trait: old plugins then still work.
- **A native plugin could run the wrong method** (FIDIUS-T-0240). When the
  methods of a `#[plugin_impl]` block were in another order than in the trait, a
  call of one method ran another one, with no error. The order does not matter
  now. The fault is in the built library, so the new build of the plugin fixes it.
  Python and WASM plugins did not have it.
- `fidius_build::emit_wit` leaves out a `#[derive(WitType)]` type that no method
  uses. The plugin did not compile with one.
- Optional methods of Python and WASM plugins (FIDIUS-T-0227). The typed
  client gave `NotImplemented` for each optional method of such a plugin,
  also when the plugin had it. The loaders now find which optional methods a
  plugin has, and `PluginInfo::capabilities` has their bits.
- A Python plugin without an optional method of the interface now loads. The
  loader refused it before.
- `fidius python-stub` no longer puts optional methods in the interface hash.
  A stub of an interface with an optional method had a hash that no host
  accepted. Generate such a stub again.
- `fidius package pack` no longer writes an archive whose signature it broke
  (FIDIUS-T-0223). When a package was signed before its Python dependencies
  were in `vendor/`, or before `--precompile`, the pack added files and the
  signature did not verify after the unpack. The pack now refuses such a
  package and says what to do: pack once unsigned, sign, pack again.
- `fidius package pack` refuses an output inside the package folder, for
  example `pack .` with no `--output`. The archive held an empty copy of
  itself, and the signature of a signed package did not verify.
- A failed `pip install` during a pack leaves no partial `vendor/`. The next
  pack took it as complete before.
- With `require_signature(true)`, `PluginHost::load` failed for a signed plugin
  when it met an unsigned library, or one signed with another key, before it
  found the plugin (FIDIUS-T-0224). It now skips such a library, without
  opening it, and goes on.

### Compatibility

**Rebuild native plugins.** `ABI_VERSION` is now 700 (was 600; derived from the
minor version, FIDIUS-A-0002). A 0.7 host refuses a native (cdylib) plugin built
with fidius 0.6.x, with `LoadError::IncompatibleAbiVersion`. WASM components and
Python plugins are not checked against `ABI_VERSION`: they load unchanged.
Interface hashes do not change, except in a Python stub of an interface with an
optional method (see Fixed).

Rust API changes, with those in Removed and Changed:

- `PluginDescriptor` has a new field at its end, `method_ids`. Code that builds
  one with a struct literal (not through the macros) does not compile.

- The generated `new_<trait>_vtable` function is gone. `<Trait>_VTableBuilder`
  takes its place, with one setter for each method. Only generated code used it.
- `#[cfg]` on a method of a `#[plugin_impl]` block is an error. The macro cannot
  know if the condition is true. Put it on the whole block.
- An `#[optional]` method with no body has a default body now, which panics. Only
  a direct call of the trait method in Rust can reach it.
- `PythonMethodDesc` and `WasmMethodDesc` have a new field, `optional`. Code
  that builds one with a struct literal (not through the macros) must add it.
- New variant `PythonCallError::NotImplemented`. A `match` that lists every
  variant does not compile.
- New: `descriptor::capability_bits` and `descriptor::capability_bit` in
  `fidius-guest`, and `PythonPluginHandle::capabilities`.
- New variants `PackageError::SignedPackageWouldChange` and
  `PackageError::OutputInsidePackage`. A `match` that lists every variant does
  not compile.
- New variant `LoadError::PluginNotVerified`: no verified library has the
  plugin, and at least one library was skipped. `PluginHost::load` gives it
  where it gave `SignatureRequired` or `SignatureInvalid` for a native plugin.
  Those are now in its `skipped` list, and so is an I/O error of a check of a
  signature, which stopped the load before. `load_wasm` and `load_python` do not
  change. A `match` that lists every variant does not compile.
- New variants of `LoadError`: `PluginNameRequired`, `PluginNotInPackage`,
  `NotLoadable`, `UnsupportedOption`, `RuntimeNotEnabled` and
  `PythonModuleTaken`. Only `load_path` gives them. New variant `PythonLoadError::ModuleFromElsewhere`. A `match` that
  lists every variant does not compile.
- `unpack_package` refuses an archive with something beside the folder of the
  package. `fidius package pack` never makes one.
- A second bind of the same host-function table to one library now succeeds. It
  gave `HostBindFailed` before. A different table still fails.

## 0.6.1 — extra CA roots for wasi:http (FIDIUS-T-0221)

A host can trust a private CA for the outbound HTTPS (`wasi:http`) of its
WASM plugins. ADR FIDIUS-A-0013.

```rust
let roots = TlsRoots::from_pem(std::fs::read("/etc/ssl/private-ca.pem")?)?;
let host = PluginHost::builder().egress(policy).tls_roots(roots).build()?;
```

- New: `TlsRoots`, `TlsRootsError`, `PluginHostBuilder::tls_roots`,
  `WasmComponentExecutor::set_tls_roots` (`wasm` feature).
- The host trusts the public roots and the added roots, for WASI 0.2 and
  WASI 0.3 requests. The egress policy still decides each request.
- Without `tls_roots`, behaviour does not change.

### Fixed

- Native async calls (FIDIUS-T-0222): when a host awaited a call and then
  dropped the plugin handle, the drop could return before the plugin's
  async runtime stopped, because the call still held a reference. The call
  now releases it before the await returns, so the drop waits for the stop.

### Compatibility

Additive only. `ABI_VERSION` stays 600: plugins built with 0.6.0 load
unchanged.

## 0.6.0 — async calls across the plugin boundary (COLLIERY-I-0695)

Hosts can await plugin calls on native, WASM and Python plugins, with
cancel on drop, and WASM guests can export async methods on WASI 0.3. ADR
FIDIUS-A-0012 (amended: a minor release, not a patch); initiative
COLLIERY-I-0695.

### Compatibility

**Rebuild native plugins.** `ABI_VERSION` is now 600 (was 500; derived from
the minor version, FIDIUS-A-0002). A 0.6 host refuses a native (cdylib)
plugin built with fidius 0.5.x, with `LoadError::IncompatibleAbiVersion`.
Rebuild it against 0.6. WASM components and Python plugins are not checked
against `ABI_VERSION`: they load unchanged. Interface hashes do not change.

Rust API changes a host or plugin crate must handle:

- `fidius_core::async_runtime::FIDIUS_RUNTIME` is removed. Use
  `async_runtime::handle()` or `async_runtime::block_on()`.
- The `library` field of `LoadedPlugin` and `LoadedLibrary` is now
  `Arc<PluginLibrary>` (was `Arc<libloading::Library>`). `PluginLibrary`
  derefs to `libloading::Library`: code that uses the field compiles; code
  that names the old type does not.
- `PluginDescriptor` has three new fields at its end. Code that builds one
  with a struct literal (not through the macros) does not compile.
- New variants in enums that are not `#[non_exhaustive]`:
  `LoadError::AsyncWorkersRefused` and `PythonLoadError::AsyncMethod`. A
  `match` that lists every variant does not compile.
- The `wasm` feature of `fidius-host` needs Rust 1.97 or later
  (wasmtime 51).

Behaviour that changes without a code change:

- A native plugin's async runtime has 1 worker by default (was one per
  core).
- A Python plugin with an `async def` method is refused at load.
- A `.cwasm` file packed before 0.6.0 is not used: the loader compiles the
  component instead. Repack to get ahead-of-time loading back.
- A library whose async runtime has started is stopped and unloaded when
  its last handle drops (on macOS the system keeps a Rust library loaded;
  its runtime still stops).

### Added

- **Async calls across the plugin boundary (FIDIUS-A-0012, COLLIERY-I-0695).**
  A host calls a plugin method with `PluginHandle::call_method_async` and
  awaits the future on its own tokio runtime. Dropping the future is the
  cancel; the time limit is the host's (`tokio::time::timeout`). Native
  plugins get async entry points; WASM guests built for `wasm32-wasip3` (Rust
  1.100 or later) get WASI 0.3 async exports. The sync `call_method` does not
  change. Interface hashes do not change, and every WASI 0.2 component
  loads unchanged; native plugins must be rebuilt (`ABI_VERSION` 600, see
  Compatibility). The
  entries below give the parts. New docs page `explanation/async-calls.md`
  (what each backend does, cancel, time limits, limits), and a new example,
  `examples/examples/09_async_calls.rs`, which builds one async plugin as a
  native library and as a WASI 0.3 component and calls both:
  `cargo +1.100.0 run -p fidius-examples --features wasi-p3 --example 09_async_calls`
  (FIDIUS-T-0217). The ABI reference covers the new descriptor fields,
  `STATUS_CANCELLED` and `fidius_set_async_workers`.
- **Async calls to native plugins (FIDIUS-A-0012, FIDIUS-T-0208).** With the
  new `async` feature of `fidius-host`:
  - `PluginHandle::call_method_async` and
    `CdylibExecutor::call_method_async` give a `'static` future that a host
    awaits on its own tokio runtime.
  - For a method with a native async entry point (FIDIUS-T-0207), no host
    thread is held while the plugin awaits. Dropping the future cancels the
    call at its next await point.
  - A sync method, or a plugin built before the entry points existed, runs
    on a blocking thread. It has no real cancel.
  - A call in flight keeps the plugin instance alive until the plugin's
    completion, also after a cancel or a drop of the handle.
  - A library whose async runtime has started is stopped, then unloaded,
    when its last reference drops (FIDIUS-T-0220, next entry).
  - Errors are the same `CallError` values as the sync call.
  - The soak harness has cases for an async call, a cancelled call and the
    fallback.
- **fidius-host loads WASI 0.3 components and calls their async exports
  (FIDIUS-T-0212, FIDIUS-A-0012).** Behind the new `wasi-p3` feature of
  `fidius-host`, off by default. The capability grants cover the WASI 0.3
  interfaces (FIDIUS-T-0213, next entry). Wasmtime 51 marks its `p3` modules,
  which this feature uses, experimental and not semver-stable. The `wasi-p3`
  feature of the `fidius` facade turns this one on when `host` is on too.
  - One engine and one linker serve both: WASI 0.3 is linked beside 0.2, so
    every WASI 0.2 component loads and runs as before. wasi:http 0.3 is
    linked only under the same two keys as 0.2 (the `http` capability and an
    `EgressPolicy`), and its requests go through the same egress hook.
  - `WasmComponentExecutor::call_async` calls an `async func` export through
    wasmtime's concurrent call API: no host thread is held while the guest
    awaits. The sync `call` blocks on it. The interface hash check and the
    host-function gate work as for 0.2.
  - Streaming methods on a WASI 0.3 component are refused with an error.
  - Without the feature, a WASI 0.3 component is refused at load with an
    error that names the feature.
  - Wasmtime 51 marks its `p3` modules experimental; fidius uses them in one
    module, `executor/wasm/p3.rs`.
- **The capability grants and the `EgressPolicy` apply to WASI 0.3 guests
  (FIDIUS-T-0213, FIDIUS-A-0012).** With `wasi-p3`, a WASI 0.3 guest gets no
  more than a WASI 0.2 guest. Each WASI 0.3 interface the host links is under
  the grant of its 0.2 form: `env:VAR_NAME` and `args` for
  `wasi:cli/environment`, the stdio grants for stdin, stdout, stderr and the
  terminals, `fs:ro:` / `fs:rw:` preopens for `wasi:filesystem`, `tcp` / `udp`
  with a policy (or `network` / `sockets`) for `wasi:sockets`, and `http` with
  a policy for wasi:http 0.3. Clocks, random and `exit` stay linked for every
  guest, as in 0.2. The table is in `executor/wasm/p3.rs`; a build fails if a
  later wasmtime links an interface the table has no gate for.
  - Fix: under `tcp` / `udp`, a WASI 0.3 name lookup now goes through
    `EgressPolicy::authorize_dns` and resolve-and-pin (FIDIUS-I-0034), like a
    0.2 one. Before, wasmtime's own 0.3 lookup ran unchecked, and a dial by
    name reached the policy as `host: None`.
  - wasi:http 0.3 requests use the same `authorize`, response hook, single
    retry and guest timeouts as 0.2. A WASI 0.3 guest's body is piped after
    dispatch starts, so with a policy that observes responses, fidius waits
    up to 50 ms for an unfinished body before dispatch: a GET with no body
    then retries like a 0.2 GET. A body still streaming after 50 ms is sent
    as before and is not replayable (`retry_available: false`).
  - `EgressPolicy` is unchanged.

- **`PluginHandle::call_method_async` works on every backend (FIDIUS-T-0215,
  FIDIUS-A-0012 sections 1, 6 and 7).** With the `async` feature of
  `fidius-host`:
  - WASM: a WASI 0.3 `async func` export goes through the concurrent call; a
    WASI 0.2 export through wasmtime's async call, with host I/O on the
    caller's runtime. Dropping the future drops the call's store.
  - Python: the sync call runs on a blocking thread, with no real cancel.
  - The handle docs list which backends cancel on drop.
  - `PluginHandle` now shares its WASM and Python executors (`Arc`), so the
    future is `'static` on every backend.
- **Typed clients have an async form of each method (FIDIUS-T-0215).**
  `<method>_async` calls `call_method_async`. It is generated when the
  `fidius` facade has both `host` and `async`; the facade's `async` feature
  now also turns on `fidius-host`'s `async` when `host` is on. Raw
  (`#[wire(raw)]`) and streaming methods have no async form.
- **A Python plugin with an `async def` method is refused at load
  (FIDIUS-T-0215, FIDIUS-A-0012 section 6).** The error
  (`PythonLoadError::AsyncMethod`) names the method. The check reads how the
  method is declared; it does not call it.
- **The contract of FIDIUS-A-0012 section 7 is tested (FIDIUS-T-0215).** One
  trait source (`execute`, `poll`) builds a native and a WASI 0.3 fixture;
  one test runs the contract on both, and the soak harness runs it with a
  time limit on one call in four (the WASI 0.3 one with the new `wasi-p3`
  feature of `fidius-soak`, used by the nightly run).

- **Cancel of async WASM calls (FIDIUS-T-0214, FIDIUS-A-0012 section 4).**
  - Dropping the future of `WasmComponentExecutor::call_async` drops the
    call's store: the guest call ends and its sockets close. Other calls in
    flight are not touched.
  - A configured WASM instance runs one call at a time: a second call waits
    until the first ends or is dropped.
  - A dropped call on a configured instance drops the instance's store. The
    next call builds the instance again from its saved config; in-memory
    state is lost. A build that fails gives that call a `CallError::Backend`,
    and the next call tries again.
  - Before this, a dropped call left the configured store as the interrupted
    call left it.
  - The soak harness has cases for an async WASM call, a cancelled call and
    a rebuilt instance, and fails when a WASM store is left alive.

- **A WASM guest can depend on the `fidius` facade (FIDIUS-T-0219).** The
  host-only `package` module of `fidius-core`, and its dependencies (`toml`,
  `sha2`, `tar`, `bzip2`, `tempfile`), are now native-only. The `bzip2` C
  build did not cross-compile, so before this no wasm build of `fidius`
  worked, for WASI 0.2 or 0.3. A guest can now use `fidius` (with
  `crate = "fidius"`) for `wasm32-wasip2`, and `fidius` with `wasi-p3` for
  `wasm32-wasip3`. Native builds are unchanged.

- **Worker count of a plugin's async runtime (FIDIUS-T-0209).** A host sets
  it at load with `PluginHostBuilder::async_workers(n)`, through the new
  optional `fidius_set_async_workers` export. A plugin author sets a default
  with `fidius_plugin_registry!(async_workers = N)`, checked at compile time
  (1 to 256). The host's value wins.
  - A plugin without the export (no `async` feature, or built before it)
    loads as before.
  - A count out of range is refused at load with
    `LoadError::AsyncWorkersRefused`.
  - So is a count that differs from the one the runtime already runs with.
    The same count is accepted, so a second load of a library still works.

- **Native async entry points (FIDIUS-A-0012, FIDIUS-T-0207).** For each
  `async fn` of an interface, a native plugin now also exports a start
  function. Start returns a call handle at once and runs the method on the
  plugin's runtime. The plugin calls the host's completion callback exactly
  once, after the task has stopped, with:
  - the result;
  - a plugin error;
  - a panic;
  - or the new `STATUS_CANCELLED` after the host cancels.

  The descriptor's `async_drop` is the host's last use of a handle, and
  cancels a call that still runs. The output is lent to the callback for the
  call only. The entry points are three new fields at the end of
  `PluginDescriptor`; read them with `PluginDescriptor::async_methods()`,
  which checks `descriptor_size`. Interface hashes do not change. An async method whose
  future is not `Send` still works: it runs on one plugin blocking thread.
  The host side is FIDIUS-T-0208.
- **Soak harness `fidius-soak`.** An unpublished crate that calls native and
  WASM fixture plugins from many tasks for a fixed time, with a seeded random
  mix of calls: sync calls, plugin errors, plugin panics, streams read to the
  end or dropped early, host-function calls, today's async methods, and native
  plugins loaded and unloaded in a loop. It reports memory, threads and open
  file descriptors over the run, and call counts and latency by kind. A run
  fails when a resource grows past its bound or a call gives an outcome its
  kind does not allow. The nightly workflow runs it for 30 minutes
  (report-only); a short run is a test in CI. See
  `docs/src/content/docs/how-to/soak-test.md` (FIDIUS-T-0218).
- **`async fn` in a WASM guest builds as a WASI 0.3 async export.** With the
  new `wasi-p3` feature of `fidius-macro` and `fidius-guest` (off by default),
  an `async fn` in `#[plugin_impl]` builds for target `wasm32-wasip3` as a
  component-model async export: the WIT marks it `async func`. Sync methods in
  the same interface stay plain `func` exports. `fidius_guest::http::p3`
  (`get`, `post`, `send`) is an async wasi:http 0.3 client for those methods.
  WASI 0.3 is pinned at 0.3.0 (`wasip3 = "=0.9.0"`), what wasmtime 51
  provides. The guest crate needs `wit-bindgen = "0.62"`. Without the feature,
  or on another wasm target, a wasm build of an interface with an `async fn`
  fails with a clear error. Sync-only interfaces build for `wasm32-wasip2`
  exactly as before. Interface hashes do not change. The host-side async call
  is FIDIUS-T-0212 (FIDIUS-A-0012, FIDIUS-T-0211).
  The `fidius` facade and `fidius-core` pass the guest `wasi-p3` feature
  through.

- **A native plugin library is unloaded safely after its async runtime
  started (FIDIUS-T-0220).**
  - With the `async` feature, `fidius_plugin_registry!()` emits a new
    optional export, `fidius_stop_async_runtime(timeout_ms)`. It stops the
    plugin's tokio runtime and gives 0 only when each of its threads has
    ended (or it never started), else -1 (timed out). The next async call
    starts a new runtime with the same worker count.
  - When the last reference to a library drops, the host hands it to one
    host "reaper" thread. The reaper calls the stop, then unloads the
    library. If the runtime does not stop within 5 s, the library stays
    loaded for the rest of the process, and the host logs why (`tracing`
    warning, or stderr without the `tracing` feature). The stop and the
    unload never run on a plugin thread, also when the completion callback
    of an async call drops the last reference.
  - Two loads of one file share one image and one runtime: the runtime stops
    only when the last of them drops.
  - A drop of the last reference on a host thread waits for the reaper; a
    drop inside a completion callback does not.
  - A plugin without the export (built without `async`, or before this
    change) is unloaded as before.
  - On macOS, dyld never unloads an image that has thread-local variables,
    and every Rust cdylib has them: there the unload is a no-op, with or
    without this change, but the runtime still stops.
  - The soak harness has a load-call-unload case for an async plugin
    (`native_async_load_unload`).

### Changed

- **Breaking (API): the `library` field of `LoadedLibrary` and of
  `LoadedPlugin` is now `Arc<PluginLibrary>` (was `Arc<libloading::Library>`)
  (FIDIUS-T-0220).** `PluginLibrary` derefs to `libloading::Library`, so code
  that reads the field keeps compiling; code that builds one does not.
- **`fidius_core::async_runtime::FIDIUS_RUNTIME` is removed (FIDIUS-T-0220).**
  The runtime can now stop and start again, so it is no static. Use
  `async_runtime::handle()` or `async_runtime::block_on()`. The generated
  sync shim of an `async fn` calls `block_on`.
- **CI runs the macOS tests for releases only.** Pull requests and pushes to
  main test on Linux (`ci.yml`). Each `v*` tag runs the macOS tests (dev and
  release) in `publish.yml`, and crates publish only after they pass.

- **Epoch interruption on every WASM guest call (FIDIUS-T-0210,
  FIDIUS-A-0012 section 4).** A guest that loops without awaiting now
  yields to the host's runtime every 10 ms, so a host timeout around an
  async call fires, and dropping the call frees the thread.
  - One wasmtime `Engine` for the process (was one per executor), with
    epoch interruption on, and one ticker thread that advances its epoch
    every 10 ms. `validate_component` and `precompile_component` use the
    same engine.
  - WASI 0.2 and wasi:http 0.2 are linked with wasmtime's async linkers;
    every guest call goes through wasmtime's async call API.
  - New `WasmComponentExecutor::call_async`: the future of a value call. The
    sync calls (`call`, `call_raw`, `configure`, `interface_hash`,
    client-streaming) block on it. Inside a multi-thread tokio runtime they
    use `block_in_place`; inside a current-thread runtime they run on a
    scoped thread.
  - Fidius adds no timeout. A sync call to a guest that loops for ever does
    not return, as before.
  - A `.cwasm` packed by an older fidius was compiled without epoch checks,
    so wasmtime refuses it and the loader JIT-compiles the component (the
    existing fallback). Pack again with `--precompile` to get the AOT load
    back.
- **A plugin's async runtime now has 1 worker by default (was one per
  core)** (FIDIUS-T-0209). Async work is mostly I/O-bound, and each native
  plugin has its own runtime: ten plugins on 16 cores had 160 worker threads.
  A plugin that does CPU work between awaits can ask for more with
  `fidius_plugin_registry!(async_workers = N)`; a host can set any plugin's
  count with `PluginHostBuilder::async_workers(n)`.
- **wasmtime 51 (was 46).** `wasmtime`, `wasmtime-wasi`, `wasmtime-wasi-io`
  and `wasmtime-wasi-http` move together to 51, for WASI 0.3 (FIDIUS-A-0012,
  FIDIUS-T-0206). **The `wasm` feature of `fidius-host` now needs Rust 1.97
  or later** (wasmtime 51's minimum). No guest-facing change: the guest's
  wasi:http pin stays at 0.2.6, and every existing WASM plugin loads
  unchanged.
- **Ported to the wasmtime 51 API, same behaviour:**
  - the egress hook, the response hook's single retry and its body tee use
    wasi-http's new `WasiHttpHooks::send_request`. `authorize` and the tee
    priming still run at dispatch time. The guest's timeouts apply per
    attempt, as before.
  - `fs:ro` / `fs:rw` preopens use `FsPerms::ReadOnly` / `ReadWrite`.
- **Resolve-and-pin keeps working on 51.** Wasmtime 51's
  `ResolveAddressStream` cannot be built outside wasmtime-wasi, so fidius's
  shadowed `wasi:sockets/ip-name-lookup` now has its own binding and resource
  type. The binding uses a copy of wasmtime-wasi's WASI 0.2.12 WIT
  (`crates/fidius-host/wit/name-lookup-shadow`). Re-copy it on each wasmtime
  bump.
- **Socket checks on wasmtime 51.** Wasmtime 51 changed which socket uses it
  checks. fidius maps them so that the behaviour does not change:
  - a UDP send (connect or datagram) goes to `authorize_udp`, as before;
  - a received datagram is allowed under a `udp` grant, as before (51 adds
    this check);
  - the implicit bind of an outbound TCP connect, on the wildcard address
    with port 0, is allowed under a `tcp` grant;
  - an explicit bind, listen and accept stay denied.

### Fixed

- **`fidius-test`'s `dylib_fixture` no longer builds one fixture twice at
  once.** Parallel tests could run two `cargo build`s of the same fixture,
  and the dylib could be replaced on disk between two loads. On macOS a
  replaced file loads as a separate image with its own statics, so a test
  could observe a different copy of the plugin. The cache lock is now held
  through the build (found in FIDIUS-T-0208).

- `cargo clippy -p fidius-host --features wasm -- -D warnings` passes again
  (`type_complexity` on `set_resolver`, which now takes the existing
  `Resolver` alias).

## 0.5.10 — host crates pass clippy with the interface macro (FIDIUS-T-0204)

### Changed

- **PyO3 0.29 (was 0.25): Python up to 3.15.** `fidius-python` and the
  `python` feature of `fidius-host` build against PyO3 0.29, which supports
  CPython 3.8 to 3.15 (FIDIUS-T-0204).

### Fixed

- **`#[plugin_interface]` vtable code passes clippy in the host crate.** The
  vtable constructor now uses field shorthand (no `redundant_field_names`)
  and allows `too_many_arguments`, since it takes one argument per method.
  Host crates can drop their own allows of these two lints (FIDIUS-T-0204).

## 0.5.9 — egress response hook: observation + bounded auth-retry (FIDIUS-I-0035)

### Added

- **`EgressPolicy::on_response(...) -> ResponseDirective`** — the policy can
  now observe the response **HEAD** (status + headers, never the body) of
  every request it authorized, before the guest sees it. Returning
  **`ResponseDirective::RetryOnce`** discards that response, re-runs
  `authorize` on a **fresh pre-authorize clone** of the request (so a
  credential-injecting policy re-stamps from scratch — it never sees its own
  stale header), dispatches once more, and forwards the second response to
  the guest unconditionally. This closes the expired-credential loop
  (feature request from embedder weir): on a 401, the policy invalidates its
  cached token and retries — the re-run `authorize` mints a fresh one — and
  the guest's single request simply succeeds. Fidius enforces the bound:
  **at most one retry per guest request**; the second observation carries
  `retry_available = false` and its directive is ignored. If the retry's
  `authorize` denies, the guest gets the same generic denied error as any
  refused request. Timeouts apply per attempt.
- **`EgressPolicy::observes_responses()` opt-in gate** — defaults to
  `false`, and while it does the dispatch path is **byte-identical** to
  0.5.8 (no observation, no body tee, zero overhead). Policies opt in
  explicitly; every existing embedder is unaffected without code changes.
- **Tee/replay bodies** (`executor/body_tee.rs`): under an observing policy
  the outgoing body streams to the wire as usual while its bytes are
  captured (up to **64 KiB**) for a possible single replay. The tee is
  *primed* at dispatch: a body the guest finished before sending — bodiless
  GETs, small JSON POSTs, the typical connector shape — is deterministically
  replayable, even against a server that 401s instantly (wasi-http guest
  bodies are channel-backed, so end-of-stream is only observable by
  polling; priming drains what's already buffered, synchronously). Bodies
  that stream past the cap, carry trailers, or are still streaming at
  decision time are not replayable: `RetryOnce` is ignored (the policy is
  told via `retry_available: false`) and the response forwards untouched.
- `ResponseDirective` exported alongside `EgressPolicy`/`EgressDenied` from
  `fidius_host` and the `fidius` facade. E2E coverage in
  `crates/fidius-host/tests/response_hook_e2e.rs` (a real guest's single
  fetch succeeds while the wire saw 401-then-200 with a fresh credential on
  the second request; retry bound; deny-on-retry; no-override
  byte-identity), plus dispatch-level tests for the non-replayable shapes.

### Notes

- The two-key gate is unchanged: only requests that passed `authorize` are
  observed, and the retry re-passes `authorize`. Response **bodies** are
  never shown to the policy; TCP-tier (`wasi:sockets`) traffic is out of
  scope. Non-goal (unchanged): retry/backoff *policies* remain the
  embedder's job — this is strictly the single-shot auth-refresh seam.

## 0.5.8 — hostname-carrying TCP egress: resolve-and-pin (FIDIUS-I-0034)

### Added

- **`EgressPolicy::authorize_tcp_target(&TcpTarget)`** — name-aware TCP
  authorization. `TcpTarget` carries both the **hostname the guest actually
  dialed** and the resolved peer, so an embedder can allow-list databases by
  *name* (`allowed_hosts: ["db.example.internal"]`) instead of by IPs that
  rotate under managed endpoints (RDS / Cloud SQL / Azure). The default
  implementation delegates to `authorize_tcp(&target.addr)`, so every
  existing policy keeps byte-identical behavior with zero changes.
- **Resolve-and-pin, owned by fidius.** The hostname is recovered via a
  fidius-owned shadow of `wasi:sockets/ip-name-lookup`
  (`executor/name_lookup.rs`): guest lookups resolve host-side and pin
  `name ↔ IPs` per store; `socket_addr_check` hands the policy
  `TcpTarget { host: Some(name), addr }` for hostname dials and
  `host: None` for IP-literal dials (no lookup → no pin — a name-keyed
  policy denies those, the honest default). Names are pinned
  ASCII-lowercase, IPs canonicalized (v4-mapped-v6 can't dodge a pin);
  re-resolution replaces a name's pins wholesale, so a rotated-away IP
  loses the name's authority immediately. The shadow installs only under
  the existing two-key gate (`tcp`/`udp` grant AND an embedder policy) —
  without it, upstream's lookup stands untouched.
- **`EgressPolicy::authorize_dns(&str)`** — a hook on the lookup itself,
  consulted before resolution. Defaults to **allow** (lookup was already
  open whenever the tier is granted; connects stay gated regardless);
  overriding it stops a granted guest from probing arbitrary DNS — a
  denial fails the lookup exactly like an unresolvable name
  (`permanent-resolver-failure`), resolving and pinning nothing.
- `TcpTarget` exported alongside `EgressPolicy`/`EgressDenied` from
  `fidius_host` and the `fidius` facade. E2E coverage in
  `crates/fidius-host/tests/hostname_egress_e2e.rs`: name-keyed
  allow-list, same-IP/two-names pin correctness (no IP fallthrough),
  rotation (stale pin loses authority) — including on a **configured
  resident instance**, where pins persist and rotate across separate
  calls on the persistent store — pin attribution for literal dials to a
  pinned IP, case-insensitive matching, multi-address resolution with
  connect fallback, the `PluginHost::builder()` path, and both
  `authorize_dns` polarities.

### Changed

- `authorize_tcp` docs no longer punt resolve-and-pin to the embedder —
  fidius ships the mechanism; the docs (`docs/explanation/wasm-capabilities.md`)
  now show the hostname allow-list pattern. The pin narrows lookup→connect
  TOCTOU to "an address this instance was actually given for that name";
  connects to a pinned IP (even dialed as a literal) carry that name's
  authority for the store's lifetime or until re-resolution replaces it.
- `wasmtime-wasi-io` (same major as wasmtime-wasi) is now a dependency of
  the `wasm` feature — one more crate in the lockstep wasmtime pin
  (relevant to the pin-bump automation, FIDIUS-T-0159).

### Compatibility

Released as a **patch**: `ABI_VERSION` unchanged, no guest-facing change of
any kind (`std::net` dialing untouched, no WIT bump), and an embedder that
overrides only the old `authorize_tcp` observes byte-identical behavior
(proven by test). UDP semantics unchanged.

## 0.5.7 — host functions: a plugin → host callback channel

### Added

- **`#[fidius::host_interface(version = N)]`** — declare a set of host
  functions from a trait, the reverse direction of `#[plugin_interface]`
  (ADR-0011, `docs/explanation/host-functions.md`). From one trait fidius
  generates:
  - a plugin-side typed client (`<Trait>Client::bound()` +
    per-method calls, bincode args/returns on the existing wire), and
  - a host-side `<Trait>Binding` that wraps an `Arc<dyn Trait>` in a
    C-ABI function table and installs it into a loaded plugin
    (`bind(&LoadedLibrary, host)`, `bind_plugin`, `bind_in_process`).
- `fidius::host_ffi` — the `#[repr(C)]` contract types
  (`HostFunctionTable`, `HostImportDescriptor`, `HostImportRegistry`),
  the plugin-side error surface (`HostCallError`), bind statuses, and the
  per-thread `host_callback_depth()` reentrancy probe.
- `fidius_host::host_import` — host-import discovery
  (`LoadedLibrary::host_imports()` / `LoadedPlugin::host_imports()`) and
  the generic bind gate `bind_host_interface`.
- `fidius_plugin_registry!()` now additionally emits the **optional**
  `fidius_get_host_imports` export advertising the host interfaces a
  plugin can consume. Plugins with none export an empty registry; hosts
  treat a missing symbol (pre-0.5.7 plugins) identically.
- Worked example `examples/08_host_functions.rs` and end-to-end tests
  (`crates/fidius-host/tests/host_functions_*.rs`) covering the reentrant
  host → plugin → host path, both panic directions, the unbound case, and
  the load-time gates.

### Version-gate behavior (important)

The host-function surface is versioned independently of the plugin
interface, on two axes: the declared `version = N` and an FNV-1a hash of
the method signatures. Both are checked **at bind time (plugin load)** on
the host side (`LoadError::HostInterfaceVersionMismatch` /
`HostInterfaceHashMismatch`) *and* re-validated defensively by the
plugin-side bind shim. A plugin built against host-interface v2 loading
into a v1 host fails loudly at load; a mismatched or unbound table can
never be dispatched through — plugin-side calls surface the typed
`HostCallError::NotBound` instead. Bincode is positional, so this gate is
what makes signature drift a load error rather than silent argument
corruption.

Threading contract (short form; full text in the macro rustdoc and
`docs/explanation/host-functions.md`): host functions are synchronous at
the boundary and may arrive on any plugin thread — including the host's
own thread while a host → plugin call is live on that stack. Hosts must
not hold locks (or async-runtime worker threads) across a plugin call
that a host function could need.

**WASM plugins are served too**, through the `fidius:host-call` component
import (same generated `<Trait>Client` surface; hosts bind with
`<Trait>Binding::bind_wasm(&handle, host)`, reusing the same
`HostFunctionTable`). Because a component's host-interface usage can't be
introspected at instantiation, the wasm gate is enforced **on every
call**: the guest sends the identity triple (name, version, hash) with
each dispatch and a skew returns the typed
`HostCallError::VersionMismatch` / `HashMismatch` / `NotBound` — same
never-mis-dispatch guarantee, surfacing at the first call instead of at
load. The import is always linked and harmless for components that don't
use it.

### Fixed

- cdylib streaming: the pump thread now holds the plugin's `Arc<Library>`
  for its lifetime, closing a race where dropping the last plugin handle
  could `dlclose` the dylib while the pump thread was still executing the
  guest's `next`/`drop_fn` (segfault under unlucky timing).

### Compatibility

Released as a **patch** on purpose: `ABI_VERSION` stays at 500, so every
existing 0.5.x plugin loads unchanged. Plugins that declare no host
interface are completely unaffected — no new required symbols, no init
changes. (A 0.6.0 bump would have force-rejected all deployed 0.5.x
plugins via the pre-1.0 ABI gate — see ADR-0002/ADR-0011.)

## 0.5.6 and earlier

See the git history and `.metis/` ADRs/initiatives.
