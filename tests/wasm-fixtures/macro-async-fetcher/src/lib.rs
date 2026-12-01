// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASI 0.3 author fixture (FIDIUS-T-0211): a fidius connector with `async fn`
// methods. `#[plugin_impl]` exports each `async fn` as a component-model async
// export (`async func`); the sync `name` stays a plain `func`. The async methods
// await outbound requests through `fidius_guest::http::p3` (wasi:http 0.3).

#![allow(async_fn_in_trait)]

include!("interface.rs");

pub struct MyAsyncFetcher;

#[fidius_macro::plugin_impl(AsyncFetcher, crate = "fidius_guest")]
impl AsyncFetcher for MyAsyncFetcher {
    async fn fetch(&self, url: String) -> String {
        match fidius_guest::http::p3::get(&url).await {
            Ok(resp) => resp.text(),
            Err(e) => format!("ERROR: {e}"),
        }
    }

    async fn status(&self, url: String) -> Result<u16, fidius_guest::PluginError> {
        fidius_guest::http::p3::get(&url)
            .await
            .map(|r| r.status)
            .map_err(|e| fidius_guest::PluginError::new("HTTP", e.to_string()))
    }

    fn name(&self) -> String {
        "async-fetcher".to_string()
    }
}
