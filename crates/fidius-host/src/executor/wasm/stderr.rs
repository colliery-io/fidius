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

//! What a guest wrote to its stderr, for the error of a call that traps
//! (FIDIUS-T-0251). A Rust guest writes the message of a panic there, and then
//! traps with no message.

use std::io::Write as _;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use bytes::Bytes;
use tokio::io::AsyncWrite;
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError, StreamResult};

use crate::error::CallError;

/// How many bytes the host keeps: the last ones.
const KEPT: usize = 4096;
/// How much a guest can write at once.
const PERMIT: usize = 64 * 1024;

/// The stderr of one store. The clones share the text.
#[derive(Clone)]
pub(super) struct Stderr {
    /// The guest has the grant `stderr`: write to the stderr of the host too.
    granted: bool,
    tail: Arc<Mutex<Vec<u8>>>,
}

impl Stderr {
    pub(super) fn new(granted: bool) -> Self {
        Self {
            granted,
            tail: Arc::default(),
        }
    }

    fn push(&self, bytes: &[u8]) {
        if self.granted {
            // As for any program, a closed stderr is not an error of the guest.
            let _ = std::io::stderr().write_all(bytes);
        }
        let mut tail = self.tail.lock().unwrap_or_else(PoisonError::into_inner);
        tail.extend_from_slice(&bytes[bytes.len().saturating_sub(KEPT)..]);
        let extra = tail.len().saturating_sub(KEPT);
        tail.drain(..extra);
    }

    /// Forget the text of the calls before.
    pub(super) fn clear(&self) {
        self.tail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Put what the guest wrote in front of the error of its runtime. An error
    /// that the plugin returned stays as it is.
    pub(super) fn explain(&self, error: CallError) -> CallError {
        let CallError::Backend { runtime, message } = error else {
            return error;
        };
        let tail = self.tail.lock().unwrap_or_else(PoisonError::into_inner);
        // The guest is not trusted: nothing that can change how a terminal shows
        // the text.
        let text: String = String::from_utf8_lossy(&tail)
            .chars()
            .filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || is_direction(*c)))
            .collect();
        let message = match text.trim() {
            "" => message,
            text => format!("the plugin wrote: {text}\n{message}"),
        };
        CallError::Backend { runtime, message }
    }
}

/// The characters that change the direction of text.
fn is_direction(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

impl IsTerminal for Stderr {
    fn is_terminal(&self) -> bool {
        self.granted && std::io::IsTerminal::is_terminal(&std::io::stderr())
    }
}

impl StdoutStream for Stderr {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }

    // Not the default one: it writes in a task, which a trap can leave behind.
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }
}

impl OutputStream for Stderr {
    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        if bytes.len() > PERMIT {
            return Err(StreamError::trap("a write to stderr is over its permit"));
        }
        self.push(&bytes);
        Ok(())
    }

    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }

    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(PERMIT)
    }
}

#[wasmtime_wasi_io::async_trait]
impl Pollable for Stderr {
    async fn ready(&mut self) {}
}

impl AsyncWrite for Stderr {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.push(bytes);
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn explain(stderr: &Stderr) -> String {
        let error = stderr.explain(CallError::Backend {
            runtime: "wasm".into(),
            message: "a trap".into(),
        });
        match error {
            CallError::Backend { message, .. } => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn it_keeps_the_end_of_the_text() {
        let stderr = Stderr::new(false);
        stderr.push(&[b'a'; 3 * KEPT]);
        stderr.push(b"the end");
        assert_eq!(stderr.tail.lock().unwrap().len(), KEPT);
        assert!(explain(&stderr).contains("aathe end\na trap"));
    }

    #[test]
    fn with_no_text_the_error_does_not_change() {
        let stderr = Stderr::new(false);
        assert_eq!(explain(&stderr), "a trap");
        stderr.push(b"before");
        stderr.clear();
        assert_eq!(explain(&stderr), "a trap");
    }

    #[test]
    fn it_removes_control_characters() {
        let stderr = Stderr::new(false);
        stderr.push(b"\x1b[2Jred\r\n\xe2\x80\xae\xff");
        assert_eq!(
            explain(&stderr),
            "the plugin wrote: [2Jred\n\u{fffd}\na trap"
        );
    }

    #[test]
    fn an_error_that_the_plugin_returned_stays_as_it_is() {
        let stderr = Stderr::new(false);
        stderr.push(b"text");
        let error = CallError::Plugin(fidius_core::PluginError::new("CODE", "message"));
        assert!(matches!(stderr.explain(error), CallError::Plugin(e) if e.message == "message"));
    }
}
