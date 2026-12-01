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

//! `fidius_guest::http::p3` — the async outbound HTTP client for WASI 0.3
//! guests (FIDIUS-T-0211, FIDIUS-A-0012 section 3).
//!
//! The async counterpart of [`super::send`]: the same [`Request`],
//! [`Response`] and [`HttpError`], but each call is an `async fn` over
//! `wasi:http/client` 0.3, for use inside an `async fn` plugin method built for
//! `wasm32-wasip3`. The host's `EgressPolicy` still decides each request.
//!
//! Present only with the `wasi-p3` feature on a wasm target. **This is the one
//! place the WASI 0.3 version is pinned**: the `wasip3` crate `=0.9.0`, which is
//! WASI 0.3.0, the version wasmtime 51 provides (FIDIUS-A-0005 applied to 0.3).
//! `tests/wasi_http_pin.rs` checks the pin.
//!
//! ```ignore
//! async fn fetch(&self, url: String) -> String {
//!     match fidius_guest::http::p3::get(&url).await {
//!         Ok(resp) => resp.text(),
//!         Err(e) => format!("ERROR: {e}"),
//!     }
//! }
//! ```

use core::future::Future;
use core::pin::pin;
use core::task::Poll;

use wasip3::http::client;
use wasip3::http::types::{Fields, Method, Request as WasiRequest, RequestOptions, Scheme};

pub use super::{HttpError, Request, Response};

/// GET `url`.
pub async fn get(url: &str) -> Result<Response, HttpError> {
    send(Request::get(url)).await
}

/// POST `body` to `url`.
pub async fn post(url: &str, body: &[u8]) -> Result<Response, HttpError> {
    send(Request::post(url, body.to_vec())).await
}

/// Send an arbitrary [`Request`] and read the whole response body. The host
/// `EgressPolicy` is consulted before dispatch.
pub async fn send(req: Request) -> Result<Response, HttpError> {
    let (scheme, rest) = if let Some(r) = req.url.strip_prefix("http://") {
        (Scheme::Http, r)
    } else if let Some(r) = req.url.strip_prefix("https://") {
        (Scheme::Https, r)
    } else {
        return Err(HttpError::new(format!(
            "unsupported url scheme: {}",
            req.url
        )));
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };

    let method = match req.method.as_str() {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        "PATCH" => Method::Patch,
        other => Method::Other(other.to_string()),
    };

    let headers = Fields::new();
    for (name, value) in &req.headers {
        headers
            .append(name, value.as_bytes())
            .map_err(|e| HttpError::new(format!("header {name}: {e:?}")))?;
    }

    // wasi:http durations are nanoseconds. One bound for connect, first byte
    // and between bytes, as in the 0.2 client.
    let options = req.timeout.map(|d| {
        let ns = d.as_nanos().min(u64::MAX as u128) as u64;
        let opts = RequestOptions::new();
        let _ = opts.set_connect_timeout(Some(ns));
        let _ = opts.set_first_byte_timeout(Some(ns));
        let _ = opts.set_between_bytes_timeout(Some(ns));
        opts
    });

    // The body is a stream the host reads while the request is in flight; no
    // trailers.
    let (body_tx, body_rx) = if req.body.is_empty() {
        (None, None)
    } else {
        let (tx, rx) = wasip3::wit_stream::new::<u8>();
        (Some(tx), Some(rx))
    };
    let (trailers_tx, trailers_rx) = wasip3::wit_future::new(|| Ok(None));
    drop(trailers_tx);
    let (request, _transmitted) = WasiRequest::new(headers, body_rx, trailers_rx, options);
    request
        .set_method(&method)
        .map_err(|_| HttpError::new("set_method"))?;
    request
        .set_scheme(Some(&scheme))
        .map_err(|_| HttpError::new("set_scheme"))?;
    request
        .set_authority(Some(authority))
        .map_err(|_| HttpError::new("set_authority"))?;
    request
        .set_path_with_query(Some(path))
        .map_err(|_| HttpError::new("set_path"))?;

    let write_body = async move {
        if let Some(mut tx) = body_tx {
            let unwritten = tx.write_all(req.body).await;
            if !unwritten.is_empty() {
                return Err(HttpError::new("body: the host stopped reading"));
            }
        }
        Ok(())
    };
    let (sent, written) = join(client::send(request), write_body).await;
    let response = sent.map_err(|e| HttpError::new(format!("dispatch denied or failed: {e:?}")))?;
    written?;

    let status = response.get_status_code();
    let headers = response
        .get_headers()
        .copy_all()
        .into_iter()
        .map(|(k, v)| (k, String::from_utf8_lossy(&v).into_owned()))
        .collect();

    // `res` reports our handling of the response to the host. Dropping its
    // writer resolves it to the default, `Ok(())`.
    let (res_tx, res_rx) = wasip3::wit_future::new(|| Ok(()));
    let (body, trailers) = wasip3::http::types::Response::consume_body(response, res_rx);
    drop(res_tx);
    let body = body.collect().await;
    trailers
        .await
        .map_err(|e| HttpError::new(format!("read: {e:?}")))?;

    Ok(Response {
        status,
        headers,
        body,
    })
}

/// Drive two futures to completion together (the request and its body must
/// progress at the same time). No executor dependency.
async fn join<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let mut a = pin!(a);
    let mut b = pin!(b);
    let mut out_a = None;
    let mut out_b = None;
    core::future::poll_fn(|cx| {
        if out_a.is_none() {
            if let Poll::Ready(v) = a.as_mut().poll(cx) {
                out_a = Some(v);
            }
        }
        if out_b.is_none() {
            if let Poll::Ready(v) = b.as_mut().poll(cx) {
                out_b = Some(v);
            }
        }
        if out_a.is_some() && out_b.is_some() {
            Poll::Ready((out_a.take().unwrap(), out_b.take().unwrap()))
        } else {
            Poll::Pending
        }
    })
    .await
}
