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

//! The steps of `calling.feature`.

use std::collections::HashMap;
use std::fmt::Debug;

use cucumber::gherkin::Step;
use cucumber::{given, then, when};
use fidius_host::CallError;
use order::OrderClient;
use speaker::{Line, Point, Shape, SpeakerClient};

use crate::driver::{interface, load, Interface, Plugin};
use crate::Host;

static SPEAKER: Plugin = Plugin {
    krate: "speaker",
    feature: None,
    native: "RustSpeaker",
    hash: speaker::__fidius_Speaker::Speaker_INTERFACE_HASH,
};
static SPEAKER_INTERFACE: Interface = interface!(
    speaker::__fidius_Speaker,
    Speaker_PYTHON_DESCRIPTOR,
    Speaker_WASM_DESCRIPTOR
);
static ORDER: Plugin = Plugin {
    krate: "order",
    feature: None,
    native: "RustOrder",
    hash: order::__fidius_Order::Order_INTERFACE_HASH,
};
static ORDER_INTERFACE: Interface = interface!(
    order::__fidius_Order,
    Order_PYTHON_DESCRIPTOR,
    Order_WASM_DESCRIPTOR
);

#[derive(Default)]
pub struct State {
    speaker: Option<SpeakerClient>,
    order: Option<OrderClient>,
    /// The results that a `When` step got, each with the result that is right.
    results: Vec<(String, String)>,
    bytes: Vec<u8>,
    error: Option<CallError>,
}

impl Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("results", &self.results)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl State {
    fn speaker(&self) -> &SpeakerClient {
        self.speaker.as_ref().expect("the plugin is loaded")
    }

    fn result(&mut self, got: impl Debug, right: impl Debug) {
        self.results
            .push((format!("{got:?}"), format!("{right:?}")));
    }

    /// Send a value to a method that sends it back.
    fn echo<T: Debug>(
        &mut self,
        value: T,
        method: impl FnOnce(&SpeakerClient, &T) -> Result<T, CallError>,
    ) {
        let got = method(self.speaker(), &value);
        self.result(got, Ok::<_, CallError>(value));
    }

    fn check_results(&self) {
        assert!(!self.results.is_empty(), "nothing was called");
        let wrong: Vec<_> = self
            .results
            .iter()
            .filter(|(got, right)| got != right)
            .map(|(got, right)| format!("got {got}, not {right}"))
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("; "));
    }
}

#[given(r#"an interface "Speaker" and a plugin of it on every runtime"#)]
fn a_speaker(host: &mut Host) {
    let handle = load(&SPEAKER, SPEAKER_INTERFACE, host.runtime);
    host.calling.speaker = Some(SpeakerClient::from_handle(handle).unwrap());
}

#[when("the host sends each value below and the plugin sends it back")]
fn send_each_value(host: &mut Host, step: &Step) {
    let state = &mut host.calling;
    let point = |x, y| Point { x, y };
    for row in &step.table.as_ref().expect("a table").rows {
        match row[0].as_str() {
            "text with accents and emoji" => {
                state.echo("Zoë, naïve 日本 🦀".to_string(), SpeakerClient::echo_text)
            }
            "an empty text" => state.echo(String::new(), SpeakerClient::echo_text),
            "the largest and smallest i64" => {
                state.echo(i64::MAX, SpeakerClient::echo_signed);
                state.echo(i64::MIN, SpeakerClient::echo_signed);
            }
            "the largest u64" => state.echo(u64::MAX, SpeakerClient::echo_unsigned),
            "a fraction" => {
                state.echo(0.1, SpeakerClient::echo_fraction);
                state.echo(2.0, SpeakerClient::echo_fraction);
            }
            "no value, and a present value" => {
                state.echo(None, SpeakerClient::echo_option);
                state.echo(Some("here".to_string()), SpeakerClient::echo_option);
            }
            "an empty list, and a nested list" => {
                state.echo(vec![], SpeakerClient::echo_list);
                state.echo(vec![vec![1, 2], vec![], vec![3]], SpeakerClient::echo_list);
            }
            "a map with text keys" => {
                // One key: the order of a map is not a promise.
                state.echo(HashMap::new(), SpeakerClient::echo_map);
                let map = HashMap::from([("a key".to_string(), 7)]);
                state.echo(map, SpeakerClient::echo_map);
            }
            "a record inside a record" => {
                let line = Line {
                    name: "edge".to_string(),
                    start: point(-1, 2),
                    end: point(3, -4),
                };
                state.echo(line, SpeakerClient::echo_line);
            }
            "each case of an enum" => {
                for shape in [
                    Shape::Dot,
                    Shape::Circle(3),
                    Shape::Square(point(1, 2)),
                    Shape::Rect {
                        width: 4,
                        height: 5,
                    },
                ] {
                    state.echo(shape, SpeakerClient::echo_shape);
                }
            }
            other => panic!("no value for {other:?}"),
        }
    }
}

#[then("the host gets the same value")]
fn the_same_value(host: &mut Host) {
    host.calling.check_results();
}

#[when("the host calls a method with 0, 1 and 4 arguments")]
fn call_with_arguments(host: &mut Host) {
    let state = &mut host.calling;
    let got = state.speaker().name();
    state.result(got.unwrap(), "speaker");
    let got = state.speaker().echo_text(&"one".to_string());
    state.result(got.unwrap(), "one");
    let got = state
        .speaker()
        .join(&"a".to_string(), &2, &true, &"d".to_string());
    state.result(got.unwrap(), "a|2|true|d");
}

#[then("each argument arrives in its own place")]
fn each_argument_in_its_place(host: &mut Host) {
    host.calling.check_results();
}

/// 2 MB in which each byte says where it is.
fn two_megabytes() -> Vec<u8> {
    (0..2_000_000u32).map(|i| (i % 251) as u8).collect()
}

#[when("the host sends 2 MB of bytes to a raw method that reverses them")]
fn send_raw_bytes(host: &mut Host) {
    let state = &mut host.calling;
    state.bytes = state.speaker().reverse(&two_megabytes()).unwrap();
}

#[then("the host gets the bytes in reverse order")]
fn bytes_in_reverse(host: &mut Host) {
    let right = two_megabytes().into_iter().rev();
    // Not `assert_eq`: it prints 2 MB.
    assert!(host.calling.bytes.iter().copied().eq(right));
}

#[given("a plugin that lists its methods in another order than the interface")]
fn a_plugin_in_another_order(host: &mut Host) {
    let handle = load(&ORDER, ORDER_INTERFACE, host.runtime);
    host.calling.order = Some(OrderClient::from_handle(handle).unwrap());
}

#[when("the host calls each method by name")]
fn call_each_method(host: &mut Host) {
    let order = host.calling.order.take().expect("the plugin is loaded");
    host.calling.result(order.first().unwrap(), "first");
    host.calling.result(order.second().unwrap(), "second");
    host.calling.result(order.third().unwrap(), "third");
}

#[then("each call runs the method with that name")]
fn each_call_runs_its_method(host: &mut Host) {
    if host.evolving.ran() {
        return crate::evolving::the_methods_work(host);
    }
    host.calling.check_results();
}

#[when("the plugin returns an error with a code, a message and details")]
fn the_plugin_refuses(host: &mut Host) {
    host.calling.error = host.calling.speaker().refuse().err();
}

#[then("the host gets a plugin error with that code, message and details")]
fn the_host_gets_the_error(host: &mut Host) {
    let Some(CallError::Plugin(error)) = &host.calling.error else {
        panic!("not a plugin error: {:?}", host.calling.error);
    };
    assert_eq!(error.code, "NOT_ALLOWED");
    assert_eq!(error.message, "the speaker is asleep");
    assert_eq!(
        error.details_value(),
        Some(serde_json::json!({ "until": "morning" }))
    );
}

#[when("a method panics, or raises an exception that it does not expect")]
fn the_plugin_crashes(host: &mut Host) {
    host.calling.error = host.calling.speaker().crash().err();
}

#[then("the host gets an error that has the message of the plugin")]
fn the_error_has_the_message(host: &mut Host) {
    let error = host.calling.error.as_ref().expect("an error").to_string();
    assert!(error.contains("the speaker broke"), "{error}");
}

#[then("the host gets an error")]
fn the_host_gets_an_error(host: &mut Host) {
    assert!(host.calling.error.is_some(), "the call gave a result");
}

#[then("the host can load and call another plugin")]
fn the_host_keeps_running(host: &mut Host) {
    let other = OrderClient::from_handle(load(&ORDER, ORDER_INTERFACE, host.runtime)).unwrap();
    assert_eq!(other.first().unwrap(), "first");
}

#[then("the next call to the same plugin works")]
fn the_next_call_works(host: &mut Host) {
    assert_eq!(host.calling.speaker().name().unwrap(), "speaker");
}

#[when("20 threads call the plugin at the same time")]
fn many_threads(host: &mut Host) {
    let speaker = host.calling.speaker();
    let start = std::sync::Barrier::new(20);
    let results: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..20)
            .map(|n| {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    // Several calls, so that the threads overlap.
                    (0..10)
                        .map(|i| (speaker.echo_signed(&(n * 100 + i)), n * 100 + i))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    });
    for (got, right) in results {
        host.calling.result(got.unwrap(), right);
    }
}

#[then("each thread gets the result of its own call")]
fn each_thread_gets_its_result(host: &mut Host) {
    assert_eq!(host.calling.results.len(), 200);
    host.calling.check_results();
}
