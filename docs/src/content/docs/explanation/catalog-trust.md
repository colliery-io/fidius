---
title: "The Trust Model of the Catalog"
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

A native plugin runs in the process of the host, with all its rights. So the
question "who may put a plugin in the catalog" is the question "who may run code in
my host". This page says how the catalog answers it, and what it does not cover.

## Who signs what

| Who | Signs | File | Key list |
|---|---|---|---|
| Author | The files of a package | `package.sig` | `author_keys` |
| Builder | A compiled library | `build.sig`, over `build.json` | `builder_keys` |

| Runtime | Who verifies the author | What each host verifies at a load |
|---|---|---|
| Python, WASM | Each host | The signature of the author. The signed files are the files that run |
| Rust | The builder, before it compiles | The signature of the **builder** only |

`build.json` names the package, the version, the platform, the fidius ABI version,
and the digests of the source and of the library. The builder says with its
signature that it verified the source and compiled this library from it. A host
cannot check that. It can only check that the source digest is the one of the version.
`Catalog::build` does it in the right order. A builder that uses
`add_build` must do it itself.

The two lists are separate. The key of an author cannot sign native code, unless you
put it in both lists.

A key can stay in a key service: implement the trait `Signer`.

## The storage is not trusted

The index and the store say where to look. They do not say what may run. A person
who can write to them can break a load, but cannot make a host run something that a
trusted key did not sign:

- **A changed file** has a wrong digest or signature.
- **The library of a different package, version or platform** has a `build.json` that
  does not match what the host asked for. The host compares it with its own values,
  not with those of the index.
- **The build of a different source** has a `build.json` with a different source
  digest than the entry of the version. The host refuses it. The digest of the entry
  comes from the index, so this check finds a mixed-up entry. It does not prove who
  the author is.
- **A removed signature** is an error, unless the catalog has `allow_unsigned`. A
  wrong signature is always an error.
- **Extra files in a package** are refused when the signature does not cover them: a
  folder `target` or `.git`, an empty folder, a link, a `*.sig` file.

The host verifies at each load, also from its cache.

## When a key is stolen

The keys are fixed when you make the catalog. Make a new one without the key, and
restart each host: a plugin that is loaded stays loaded.

- **The key of an author**: the Python and WASM packages of that author do not load
  any more. The Rust packages **still load**, because a host verifies the builder.
  Remove their versions. A host that must stop them by itself can keep the signature of
  the author, and verify it over `source_digest()` of a `verified_library`.
- **The key of a builder**: no library that it signed loads. Sign the good ones again
  with a new key.

To remove a version does not revoke it. A person who can write to the storage can put
it back, with its good signature.

## What it does not cover

- **Rollback.** The index says which version is active, and no signature covers
  that. A person who can write to the storage can activate an old version that you
  signed, with a fault that you corrected since. They can also change the version
  rules, or remove the newest version, so that `load_latest` gives an older one. To
  prevent it, name the version: `blur@1.2.0`.
- **Names.** Each trusted author can publish a package with any name that is free,
  and a new version of the package of a different author. Trust only authors that
  trust each other.
- **Namespaces.** No signature names the namespace. A person who can write to the
  storage can copy a signed package from one namespace to another. If tenants must
  not share plugins, trust different keys in each namespace.
- **The builder.** A stolen builder key can sign any library.
- **The cache.** A process of the same user can change a file after the check and
  before the load. The code of a loaded native or Python plugin is in such a process.
  On Unix, the catalog keeps other users out of the folder. With
  `Catalog::verified_library`, your own code is between the check and the load, so this
  time is longer: see
  [Load a library in a different process](../../how-to/plugin-catalog/#load-a-library-in-a-different-process).
- **What a good plugin does.** A signature says who made a plugin, not that it is
  safe. A native or Python plugin can do all that the host can.
- **What a WASM plugin asks for.** WASM has a sandbox, but the author writes the
  capabilities in the manifest, for example `fs:rw:/data` or `network`. A load gives
  them all, unless you name the ones that you allow with `LoadOptions::grants`. Do
  that for authors that you do not trust fully. See
  [Capabilities & the WASM Sandbox](../wasm-capabilities/).
- **The publish.** For a Python package with no `vendor/`, `publish_folder` runs
  `pip install`. That can run code of a dependency on the host that publishes. To
  prevent it, publish an archive that its author packed.

## Choices with a cost

**One Python version in a process.** Namespaces do not matter here. Python keeps one module for each name. A load
of version 1.3 after 1.2 would run the code of 1.2 with no error. So the catalog
refuses a different version of a package that the process has, also when the first
load failed. It also refuses a different package with the same entry module. Restart
the process to change the version. Two different packages that both import another
module of one name, such as `utils` or a dependency in `vendor/`, share the first
one: give your modules a name of their own.

**No Python bytecode.** Python writes `__pycache__` beside the source, and the
signature does not cover it. After the first load of a Python package from the
catalog, the interpreter of the host writes no bytecode.

**No precompiled WASM.** A `.cwasm` is native code that the sandbox does not hold. The
catalog ignores it. The host compiles the component itself, and keeps the last 32 results in
the memory of the process. So the first load in a process is slower.

**Hashes at each load.** The host reads and hashes all files of the plugin each time,
also when the component is compiled already. Keep the client, or use `CatalogManager`.
