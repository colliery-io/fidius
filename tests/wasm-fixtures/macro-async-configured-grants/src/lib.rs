// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASI 0.3 configured fixture (FIDIUS-T-0213): the configured counterpart of
// `macro-configured-fs` and of the resident tcp-echo instance, with `async fn`
// methods over the `wasip3` bindings. The file and socket helpers are the ones
// of `macro-async-grants`.

#![allow(async_fn_in_trait)]

include!("interface.rs");

#[path = "../../macro-async-grants/src/wasi_io.rs"]
mod wasi_io;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Cfg {
    pub suffix: String,
}

pub struct AsyncConfiguredPlugin {
    cfg: Cfg,
}

#[fidius_macro::plugin_impl(AsyncConfigured, crate = "fidius_guest", config = Cfg)]
impl AsyncConfigured for AsyncConfiguredPlugin {
    async fn read_file(&self, path: String) -> String {
        let body = wasi_io::read_file(&path).await.unwrap_or_default();
        format!("{body}{}", self.cfg.suffix)
    }

    async fn tcp_seq(&self, addrs: Vec<String>, payload: Vec<u8>) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for addr in addrs {
            out.push(wasi_io::tcp_echo(&addr, &payload).await.unwrap_or_default());
        }
        out
    }
}

impl AsyncConfiguredPlugin {
    fn configure(cfg: Cfg) -> Self {
        Self { cfg }
    }
}
