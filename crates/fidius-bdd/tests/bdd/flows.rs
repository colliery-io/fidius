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

//! The steps of `flows.feature`: streams, async calls and configuration.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cucumber::{given, then, when};
use fidius_core::from_value;
use fidius_host::stream::ChunkStream;
use fidius_host::{CallError, LoadError, PluginHandle, PluginHost};
use flows::__fidius_Flows::{METHOD_COUNT, METHOD_DOUBLE, METHOD_FAIL, METHOD_SUM};
use futures::StreamExt as _;
use greeter::{Config, GreeterClient};
use worker::__fidius_Worker::{METHOD_ASK, METHOD_WAIT, METHOD_WORK};
use worker::{WorkHost, WorkHostBinding};

use crate::driver::{interface, load, load_configured, put, Interface, Plugin};
use crate::Host;
use fidius_bdd::Runtime;

static FLOWS: Plugin = Plugin {
    krate: "flows",
    feature: None,
    native: "RustFlows",
    hash: flows::__fidius_Flows::Flows_INTERFACE_HASH,
};
static FLOWS_INTERFACE: Interface = interface!(
    flows::__fidius_Flows,
    Flows_PYTHON_DESCRIPTOR,
    Flows_WASM_DESCRIPTOR
);
static GREETER: Plugin = Plugin {
    krate: "greeter",
    feature: None,
    native: "RustGreeter",
    hash: greeter::__fidius_Greeter::Greeter_INTERFACE_HASH,
};
static GREETER_INTERFACE: Interface = interface!(
    greeter::__fidius_Greeter,
    Greeter_PYTHON_DESCRIPTOR,
    Greeter_WASM_DESCRIPTOR
);
static WORKER: Plugin = Plugin {
    krate: "worker",
    feature: None,
    native: "RustWorker",
    hash: worker::__fidius_Worker::Worker_INTERFACE_HASH,
};

/// How many items more than the reader a plugin can make: the buffers on the way.
const AHEAD: u64 = 16;

#[derive(Default)]
pub struct State {
    items: Vec<u64>,
    errors: Vec<String>,
    /// How many items the plugin took from the host.
    taken: Arc<AtomicU64>,
    /// The plugin let go of the stream of the host.
    released: Arc<AtomicBool>,
    /// How many items the host had sent when it got the first one back.
    sent_at_first: Option<u64>,
    greeters: Vec<GreeterClient>,
    refusal: Option<LoadError>,
    elapsed: Option<Duration>,
    worker: Option<PluginHandle>,
    answers: Vec<Result<String, CallError>>,
    ticks: Arc<AtomicU64>,
    ticks_after: Option<(u64, u64)>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("items", &self.items.len())
            .field("errors", &self.errors)
            .finish_non_exhaustive()
    }
}

/// The items that the host sends. It counts what the plugin takes, and says when
/// the plugin lets go of it.
struct Items {
    last: u64,
    taken: Arc<AtomicU64>,
    released: Arc<AtomicBool>,
}

impl Iterator for Items {
    type Item = u64;
    fn next(&mut self) -> Option<u64> {
        let item = self.taken.fetch_add(1, Ordering::SeqCst);
        (item < self.last).then_some(item)
    }
}

impl Drop for Items {
    fn drop(&mut self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl State {
    fn send(&self, last: u64) -> Items {
        Items {
            last,
            taken: self.taken.clone(),
            released: self.released.clone(),
        }
    }

    fn taken(&self) -> u64 {
        self.taken.load(Ordering::SeqCst)
    }

    /// The plugin doubles the items that the host sends.
    async fn double(&self, runtime: Runtime, last: u64) -> ChunkStream {
        load(&FLOWS, FLOWS_INTERFACE, runtime)
            .call_bidi_streaming::<u64, (), u64>(METHOD_DOUBLE, self.send(last), &())
            .await
            .unwrap()
    }

    /// Read the next item. `false` at the end.
    async fn read(&mut self, stream: &mut ChunkStream) -> bool {
        match stream.next().await {
            None => return false,
            Some(Ok(item)) => self.items.push(from_value(item).unwrap()),
            Some(Err(error)) => self.errors.push(error.to_string()),
        }
        true
    }

    fn worker(&self) -> &PluginHandle {
        self.worker.as_ref().expect("a worker")
    }
}

#[when("the host reads 5 items from the plugin")]
async fn read_five(host: &mut Host) {
    let mut stream = load(&FLOWS, FLOWS_INTERFACE, host.runtime)
        .call_streaming::<_, u64>(METHOD_COUNT, &(5u64,))
        .await
        .unwrap();
    while host.flows.read(&mut stream).await {}
}

#[then("the items come in order, and the stream ends")]
fn in_order(host: &mut Host) {
    assert_eq!(host.flows.items, [0, 1, 2, 3, 4]);
    assert_eq!(host.flows.errors, Vec::<String>::new());
}

#[when("the host gives 1,000 items to a plugin that adds them")]
fn give_items(host: &mut Host) {
    let sum = load(&FLOWS, FLOWS_INTERFACE, host.runtime)
        .call_client_streaming::<u64, (), u64>(METHOD_SUM, host.flows.send(1000), &())
        .unwrap();
    host.flows.items.push(sum);
}

#[then("the plugin saw each item once")]
fn each_item_once(host: &mut Host) {
    assert_eq!(host.flows.items, [(0..1000).sum::<u64>()]);
    // And one more turn, which ends the stream.
    assert_eq!(host.flows.taken(), 1001);
}

#[when("the host gives a stream to a plugin that doubles each item")]
async fn give_and_read(host: &mut Host) {
    let state = &mut host.flows;
    let mut stream = state.double(host.runtime, 1000).await;
    while state.read(&mut stream).await {
        let sent = state.taken();
        state.sent_at_first.get_or_insert(sent);
    }
}

#[then("the host reads the doubled items as it sends them")]
fn doubled_as_sent(host: &mut Host) {
    let state = &host.flows;
    assert_eq!(state.errors, Vec::<String>::new());
    let right: Vec<u64> = (0..1000).map(|item| item * 2).collect();
    assert_eq!(state.items, right);
    // Not all of them first.
    let sent = state.sent_at_first.unwrap();
    assert!(sent <= 1 + AHEAD, "{sent} items were sent before the first");
}

#[when("the host reads slowly from an endless stream")]
async fn read_slowly(host: &mut Host) {
    let state = &mut host.flows;
    let mut stream = state.double(host.runtime, u64::MAX).await;
    for _ in 0..5 {
        assert!(state.read(&mut stream).await);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Time for a plugin that does not wait.
    tokio::time::sleep(Duration::from_millis(300)).await;
    state.sent_at_first = Some(state.taken());
}

#[then("the plugin waits, and does not run ahead")]
fn the_plugin_waits(host: &mut Host) {
    assert_eq!(host.flows.items, [0, 2, 4, 6, 8]);
    let taken = host.flows.sent_at_first.unwrap();
    assert!((5..=5 + AHEAD).contains(&taken), "the plugin made {taken}");
}

#[when("the host drops a stream after 3 items")]
async fn drop_after_three(host: &mut Host) {
    let state = &mut host.flows;
    let mut stream = state.double(host.runtime, u64::MAX).await;
    for _ in 0..3 {
        assert!(state.read(&mut stream).await);
    }
    assert!(!state.released.load(Ordering::SeqCst), "released too soon");
    drop(stream);
}

#[then("the plugin releases what the stream used")]
async fn the_plugin_releases(host: &mut Host) {
    assert_eq!(host.flows.items, [0, 2, 4]);
    let start = Instant::now();
    while !host.flows.released.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(10), "not released");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // It stopped too.
    let taken = host.flows.taken();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(host.flows.taken(), taken);
}

#[when("the plugin fails after 2 items")]
async fn fail_after_two(host: &mut Host) {
    let mut stream = load(&FLOWS, FLOWS_INTERFACE, host.runtime)
        .call_streaming::<_, u64>(METHOD_FAIL, &())
        .await
        .unwrap();
    while host.flows.read(&mut stream).await {}
}

#[then("the host gets 2 items, then one error, then the end")]
fn two_items_and_an_error(host: &mut Host) {
    assert_eq!(host.flows.items, [0, 1]);
    assert_eq!(host.flows.errors.len(), 1, "{:?}", host.flows.errors);
    let error = &host.flows.errors[0];
    assert!(error.contains("the stream broke"), "{error}");
}

#[given("a plugin that is loaded two times with different greetings")]
fn two_greeters(host: &mut Host) {
    for greeting in ["Hello", "Hej"] {
        let config = Config {
            greeting: greeting.to_string(),
        };
        let handle = load_configured(&GREETER, GREETER_INTERFACE, host.runtime, &config);
        let client = GreeterClient::from_handle(handle.unwrap()).unwrap();
        host.flows.greeters.push(client);
    }
}

#[then("each one answers with its own greeting")]
fn each_greeting(host: &mut Host) {
    let greet = |n: usize| host.flows.greeters[n].greet(&"Robin".to_string()).unwrap();
    assert_eq!(greet(0), "Hello, Robin");
    assert_eq!(greet(1), "Hej, Robin");
    assert_eq!(greet(0), "Hello, Robin");
}

#[when("the host loads a plugin with a wrong configuration")]
fn a_wrong_configuration(host: &mut Host) {
    // Not a `Config`.
    let load = load_configured(&GREETER, GREETER_INTERFACE, host.runtime, &7u8);
    host.flows.refusal = load.err();
}

#[then("the load fails and says that the configuration is wrong")]
fn the_configuration_is_wrong(host: &mut Host) {
    let error = host.flows.refusal.as_ref().expect("an error").to_string();
    assert!(error.to_lowercase().contains("config"), "{error}");
}

/// A host that counts the ticks and answers questions.
struct Office(Arc<AtomicU64>);

impl WorkHost for Office {
    fn tick(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
    fn answer(&self, question: String) -> String {
        format!("{question} Yes.")
    }
}

/// Load the worker, with the functions of the host or without them.
fn worker(runtime: Runtime, office: Option<Office>) -> PluginHandle {
    // The library or the package must stay while the plugin runs.
    static FOLDERS: Mutex<Vec<tempfile::TempDir>> = Mutex::new(Vec::new());
    let folder = tempfile::tempdir().unwrap();
    put(&WORKER, runtime, folder.path());
    let host = PluginHost::builder()
        .search_path(folder.path())
        .build()
        .unwrap();
    FOLDERS.lock().unwrap().push(folder);

    if runtime == Runtime::Native {
        let plugin = host.load(WORKER.native).unwrap();
        if let Some(office) = office {
            assert!(WorkHostBinding::bind_plugin(&plugin, Arc::new(office)).unwrap());
        }
        PluginHandle::from_loaded(plugin).unwrap()
    } else {
        let interface = &worker::__fidius_Worker::Worker_WASM_DESCRIPTOR;
        let handle = host.load_wasm(WORKER.name(), interface).unwrap();
        if let Some(office) = office {
            WorkHostBinding::bind_wasm(&handle, Arc::new(office)).unwrap();
        }
        handle
    }
}

#[when("the host starts 20 calls that each wait 200 ms")]
async fn twenty_calls(host: &mut Host) {
    let worker = worker(host.runtime, None);
    let start = Instant::now();
    let calls = (0..20).map(|_| worker.call_method_async::<_, u64>(METHOD_WAIT, &(200u64,)));
    let results = futures::future::join_all(calls).await;
    host.flows.elapsed = Some(start.elapsed());
    host.flows.items = results.into_iter().map(Result::unwrap).collect();
}

#[then("all of them end in much less than 4 seconds")]
fn much_less(host: &mut Host) {
    assert_eq!(host.flows.items, [200; 20]);
    let elapsed = host.flows.elapsed.unwrap();
    assert!(elapsed >= Duration::from_millis(200), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

#[given("a native or WASM plugin with an async method")]
fn an_async_plugin(host: &mut Host) {
    let office = Office(host.flows.ticks.clone());
    host.flows.worker = Some(worker(host.runtime, Some(office)));
}

#[when("the host drops the call before it ends")]
async fn drop_the_call(host: &mut Host) {
    let state = &mut host.flows;
    let work = state.worker().call_method_async::<_, u64>(METHOD_WORK, &());
    let dropped = tokio::time::timeout(Duration::from_millis(500), work).await;
    assert!(dropped.is_err(), "the call ended: {dropped:?}");
    // One tick can be on its way.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let soon = state.ticks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let later = state.ticks.load(Ordering::SeqCst);
    state.ticks_after = Some((soon, later));
}

#[then("the plugin stops the work")]
fn the_plugin_stops(host: &mut Host) {
    let (soon, later) = host.flows.ticks_after.unwrap();
    assert!(soon > 2, "the plugin did not work: {soon} ticks");
    assert_eq!(soon, later, "the plugin works on");
}

#[then("the next call works")]
async fn the_next_call_works(host: &mut Host) {
    let wait = host
        .flows
        .worker()
        .call_method_async::<_, u64>(METHOD_WAIT, &(1u64,));
    assert_eq!(wait.await.unwrap(), 1);
}

#[given("a native or WASM plugin that uses a function of the host")]
fn a_plugin_with_a_host_function(host: &mut Host) {
    host.flows.answers.clear();
}

async fn ask(host: &mut Host, office: Option<Office>) {
    let worker = worker(host.runtime, office);
    let question = "Is it open?".to_string();
    let answer = worker.call_method_async::<_, String>(METHOD_ASK, &(question,));
    host.flows.answers = vec![answer.await];
    host.flows.worker = Some(worker);
}

#[when("the host binds the function")]
async fn the_host_binds(host: &mut Host) {
    let office = Office(host.flows.ticks.clone());
    ask(host, Some(office)).await;
}

#[then("the plugin gets its result")]
fn the_plugin_gets_its_result(host: &mut Host) {
    let answer = host.flows.answers.pop().expect("an answer");
    assert_eq!(answer.unwrap(), "Is it open? Yes.");
}

#[when("the host does not bind it")]
async fn the_host_does_not_bind(host: &mut Host) {
    ask(host, None).await;
}

#[then("the plugin gets a clear error, and the host keeps running")]
async fn the_plugin_gets_an_error(host: &mut Host) {
    let answer = host.flows.answers.pop().expect("an answer");
    let Err(CallError::Plugin(error)) = answer else {
        panic!("not an error of the plugin: {answer:?}");
    };
    // The plugin saw it, and gave it a code of its own.
    assert_eq!(error.code, "NO_HOST");
    assert!(error.message.contains("bound"), "{}", error.message);
    the_next_call_works(host).await;
}
