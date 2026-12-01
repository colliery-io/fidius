// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASI 0.3 fixture (FIDIUS-T-0214): a configured plugin with `async fn`
// methods. The count is in-memory state: it starts at 0 on each build, so the
// host sees when an instance was built again. `wait` tells the host it has
// started before it waits. With `gated` in the config, `configure` asks the
// host whether the build may finish and panics (a trap) if not.

#![allow(async_fn_in_trait)]

use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;

include!("interface.rs");

#[derive(Deserialize)]
pub struct Cfg {
    pub label: String,
    pub gated: bool,
}

pub struct ConfiguredCounter {
    cfg: Cfg,
    count: AtomicU64,
}

impl ConfiguredCounter {
    fn configure(cfg: Cfg) -> Self {
        if cfg.gated {
            let allowed = ProbeHostClient::bound()
                .ok()
                .and_then(|host| host.may_build(&cfg.label).ok())
                .unwrap_or(false);
            if !allowed {
                panic!("the host refused this build");
            }
        }
        Self {
            cfg,
            count: AtomicU64::new(0),
        }
    }
}

#[fidius_macro::plugin_impl(Counter, crate = "fidius_guest", config = Cfg)]
impl Counter for ConfiguredCounter {
    async fn wait(&self, id: u64, ms: u64) -> u64 {
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(host) = ProbeHostClient::bound() {
            let _ = host.started(&id);
        }
        wasip3::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
        n
    }

    async fn fetch(&self, url: String) -> String {
        match fidius_guest::http::p3::get(&url).await {
            Ok(resp) => resp.text(),
            Err(e) => format!("ERROR: {e}"),
        }
    }

    fn label(&self) -> String {
        self.cfg.label.clone()
    }

    fn bump(&self) -> u64 {
        self.count.fetch_add(1, Ordering::SeqCst) + 1
    }
}
