// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASI 0.3 egress fixture (FIDIUS-T-0213): wasi:http 0.3 requests from
// `async fn` methods, through `fidius_guest::http::p3`.

#![allow(async_fn_in_trait)]

include!("interface.rs");

use fidius_guest::http::p3;
use fidius_guest::http::{HttpError, Request, Response};

fn show(result: Result<Response, HttpError>) -> String {
    match result {
        Ok(resp) => format!("{} {}", resp.status, resp.text()),
        Err(e) => format!("ERROR: {e}"),
    }
}

pub struct AsyncEgressPlugin;

#[fidius_macro::plugin_impl(AsyncEgress, crate = "fidius_guest")]
impl AsyncEgress for AsyncEgressPlugin {
    async fn fetch(&self, url: String) -> String {
        show(p3::get(&url).await)
    }

    async fn post(&self, url: String, body: String) -> String {
        show(p3::post(&url, body.as_bytes()).await)
    }

    async fn fetch_timeout(&self, url: String, timeout_ms: u64) -> String {
        let req = Request::get(&url).timeout(std::time::Duration::from_millis(timeout_ms));
        show(p3::send(req).await)
    }
}
