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

//! The plugins a soak run calls, built and loaded once at the start.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use fidius_core::PluginError;
use fidius_host::{PluginHandle, PluginHost};
use fidius_test::dylib_fixture;
use test_plugin_hostcall::{TestHost, TestHostBinding};

// The host-side view of the `Soak` interface of both soak fixtures. It must
// stay the same as `tests/test-plugin-soak` and `tests/wasm-fixtures/soak`:
// the interface hash is checked when the WASM plugin loads.
#[fidius_macro::plugin_interface(version = 1, buffer = PluginAllocated, crate = "fidius_core")]
pub trait Soak: Send + Sync {
    fn echo(&self, input: String) -> String;
    fn fail(&self, input: String) -> Result<String, PluginError>;
    fn boom(&self, input: String) -> String;
    fn tick(&self, count: u32) -> fidius_core::Stream<u64>;
}

pub use __fidius_Soak::{METHOD_BOOM, METHOD_ECHO, METHOD_FAIL, METHOD_TICK};

/// Method indices of `SoakSlow` in `tests/test-plugin-soak`.
pub const SLOW_SLEEP: usize = 0;
pub const SLOW_NAP: usize = 1;

pub use test_plugin_hostcall::__fidius_Deferrable::METHOD_RUN_DEFERRED;

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A host for the host-function case. It keeps counters only, so that the
/// host itself does not grow during a long run.
#[derive(Default)]
pub struct CountingHost {
    pub calls: AtomicU64,
}

impl TestHost for CountingHost {
    fn release_slot(&self, _task_id: String) -> Result<(), PluginError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn reclaim_slot(&self, _task_id: String) -> Result<u32, PluginError> {
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(n as u32)
    }

    fn get_value(&self, key: String) -> String {
        self.calls.fetch_add(1, Ordering::Relaxed);
        format!("value-of-{key}")
    }

    fn panicky(&self) -> u32 {
        panic!("not used by the soak run");
    }
}

pub struct Plugins {
    /// The directory of the native soak fixture, to load it again in the
    /// load-and-unload case.
    pub native_dir: PathBuf,
    pub native: Arc<PluginHandle>,
    pub native_slow: Arc<PluginHandle>,
    pub hostcall: Arc<PluginHandle>,
    pub host: Arc<CountingHost>,
    #[cfg(feature = "wasm")]
    pub wasm: Arc<PluginHandle>,
    /// A WAT guest with a looping method, per-call stores (FIDIUS-T-0214).
    #[cfg(feature = "wasm")]
    pub wasm_spin: Arc<fidius_host::executor::WasmComponentExecutor>,
    /// The same kind of guest, configured: one persistent store, rebuilt
    /// after a cancelled call (FIDIUS-T-0214).
    #[cfg(feature = "wasm")]
    pub wasm_configured: Arc<fidius_host::executor::WasmComponentExecutor>,
    /// Keeps the staged WASM package on disk for the run.
    #[cfg(feature = "wasm")]
    _wasm_dir: tempfile::TempDir,
}

pub fn load_native(dir: &Path, name: &str) -> PluginHandle {
    let host = PluginHost::builder()
        .search_path(dir)
        .build()
        .expect("plugin host");
    PluginHandle::from_loaded(
        host.load(name)
            .unwrap_or_else(|e| panic!("load {name}: {e}")),
    )
}

impl Plugins {
    pub fn build() -> Self {
        let root = repo_root();
        let soak = dylib_fixture(root.join("tests/test-plugin-soak")).build();
        let native_dir = soak.dir().to_path_buf();
        let native = Arc::new(load_native(&native_dir, "SoakImpl"));
        let native_slow = Arc::new(load_native(&native_dir, "SoakSlowImpl"));

        let hc = dylib_fixture(root.join("tests/test-plugin-hostcall")).build();
        let lib = fidius_host::loader::load_library(hc.dylib_path()).expect("load hostcall");
        let host = Arc::new(CountingHost::default());
        TestHostBinding::bind(&lib, host.clone() as Arc<dyn TestHost>).expect("bind TestHost");
        let plugin = lib
            .plugins
            .into_iter()
            .find(|p| p.info.name == "DeferrablePlugin")
            .expect("DeferrablePlugin");
        let hostcall = Arc::new(PluginHandle::from_loaded(plugin));

        #[cfg(feature = "wasm")]
        let (wasm, _wasm_dir) = wasm::load();

        Self {
            native_dir,
            native,
            native_slow,
            hostcall,
            host,
            #[cfg(feature = "wasm")]
            wasm: Arc::new(wasm),
            #[cfg(feature = "wasm")]
            wasm_spin: Arc::new(wasm::spin(None)),
            #[cfg(feature = "wasm")]
            wasm_configured: Arc::new(wasm::spin(Some(wasm::SPIN_CONFIG))),
            #[cfg(feature = "wasm")]
            _wasm_dir,
        }
    }
}

#[cfg(feature = "wasm")]
pub mod wasm {
    use super::*;
    use std::process::Command;

    use fidius_core::descriptor::BufferStrategyKind;
    use fidius_host::executor::{WasmComponentExecutor, WasmMethod};
    use fidius_host::{PluginInfo, PluginRuntimeKind};

    /// A guest in WAT, so it needs no toolchain (FIDIUS-T-0214): `spin` loops
    /// for ever, `add` returns, `config-len` gives the length of the config
    /// that `fidius-configure` bound into this instance.
    const SPIN_WAT: &str = r#"
(component
  (core module $m
    (memory (export "mem") 1)
    (global $heap (mut i32) (i32.const 1024))
    (global $cfg_len (mut i32) (i32.const -1))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $p i32)
      global.get $heap
      local.set $p
      local.get $p
      local.get 3
      i32.add
      global.set $heap
      local.get $p)
    (func (export "configure") (param i32 i32)
      local.get 1
      global.set $cfg_len)
    (func (export "config-len") (result i32)
      global.get $cfg_len)
    (func (export "spin") (result i64)
      (loop $l (br $l))
      unreachable)
    (func (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add))
  (core instance $i (instantiate $m))
  (alias core export $i "mem" (core memory $mem))
  (alias core export $i "realloc" (core func $realloc))
  (func $configure (param "config" (list u8))
    (canon lift (core func $i "configure") (memory $mem) (realloc $realloc)))
  (func $config_len (result s32) (canon lift (core func $i "config-len")))
  (func $spin (result u64) (canon lift (core func $i "spin")))
  (func $add (param "a" u32) (param "b" u32) (result u32)
    (canon lift (core func $i "add")))
  (instance $iface
    (export "fidius-configure" (func $configure))
    (export "spin" (func $spin))
    (export "add" (func $add))
    (export "config-len" (func $config_len)))
  (export "fidius:spin/spin@0.1.0" (instance $iface)))
"#;

    /// Method indices of the WAT guest.
    pub const SPIN_SPIN: usize = 0;
    pub const SPIN_ADD: usize = 1;
    pub const SPIN_CONFIG_LEN: usize = 2;

    /// The config bound into the configured spin instance.
    pub const SPIN_CONFIG: &[u8] = b"soak-config";

    /// The WAT guest; configured with `config` when given.
    pub fn spin(config: Option<&[u8]>) -> WasmComponentExecutor {
        let method = |name: &str| WasmMethod {
            name: name.to_string(),
            wire_raw: false,
            streaming: false,
        };
        let info = PluginInfo {
            name: "spin".into(),
            interface_name: "spin".into(),
            interface_hash: 0,
            interface_version: 1,
            capabilities: 0,
            buffer_strategy: BufferStrategyKind::PluginAllocated,
            runtime: PluginRuntimeKind::Wasm,
        };
        let mut exec = WasmComponentExecutor::from_component_bytes(
            SPIN_WAT.as_bytes(),
            "fidius:spin/spin@0.1.0".into(),
            vec![method("spin"), method("add"), method("config-len")],
            vec![],
            info,
        )
        .expect("build the spin guest");
        if let Some(cfg) = config {
            exec.configure(cfg).expect("configure the spin guest");
        }
        exec
    }

    pub fn load() -> (PluginHandle, tempfile::TempDir) {
        let fixture = repo_root().join("tests/wasm-fixtures/soak");
        let status = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--release"])
            .current_dir(&fixture)
            .status()
            .expect("run cargo build --target wasm32-wasip2");
        assert!(status.success(), "soak WASM fixture build failed");
        let component = std::fs::read(fixture.join("target/wasm32-wasip2/release/soak_guest.wasm"))
            .expect("read soak_guest.wasm");

        let tmp = tempfile::TempDir::new().expect("temp dir");
        let dir = tmp.path().join("soak-wasm");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.toml"),
            r#"
[package]
name = "soak-wasm"
version = "0.1.0"
interface = "soak"
interface_version = 1
runtime = "wasm"

[metadata]
category = "test"

[wasm]
component = "soak_guest.wasm"
"#,
        )
        .unwrap();
        std::fs::write(dir.join("soak_guest.wasm"), component).unwrap();
        let host = PluginHost::builder()
            .search_path(tmp.path())
            .build()
            .expect("plugin host");
        let handle = host
            .load_wasm("soak-wasm", &__fidius_Soak::Soak_WASM_DESCRIPTOR)
            .expect("load soak WASM plugin");
        (handle, tmp)
    }
}
