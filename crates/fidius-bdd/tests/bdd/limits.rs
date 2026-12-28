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

//! The steps of `limits.feature`. The plugin is `tests/bdd/explorer`. It is for
//! WASM only: a native or a Python plugin has no sandbox.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::Duration;

use cucumber::{given, then, when};
use explorer::ExplorerClient;
use fidius_host::executor::{EgressDenied, EgressPolicy};
use fidius_host::{CallError, LoadError, PluginHandle, PluginHost, PluginHostBuilder};
use tempfile::TempDir;

use crate::driver::{interface, load_from, put, Interface, Plugin};
use crate::Host;

static EXPLORER: Plugin = Plugin {
    krate: "explorer",
    feature: None,
    native: "",
    hash: explorer::__fidius_Explorer::Explorer_INTERFACE_HASH,
};
static FETCHER: Plugin = Plugin {
    feature: Some("http"),
    ..EXPLORER
};
static INTERFACE: Interface = interface!(
    explorer::__fidius_Explorer,
    Explorer_PYTHON_DESCRIPTOR,
    Explorer_WASM_DESCRIPTOR
);

#[derive(Default)]
pub struct State {
    tmp: Option<TempDir>,
    client: Option<ExplorerClient>,
    /// What the plugin or the host said about each attempt.
    answers: Vec<String>,
    errors: Vec<(String, LoadError)>,
    call: Option<Result<Result<u64, CallError>, tokio::time::error::Elapsed>>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("answers", &self.answers)
            .field("errors", &self.errors)
            .finish_non_exhaustive()
    }
}

impl State {
    /// The folder of the scenario. It has `certs/ca.pem`, `secret`, and a link
    /// from `certs/link` to `secret`.
    fn root(&mut self) -> PathBuf {
        let tmp = self.tmp.get_or_insert_with(|| {
            let tmp = tempfile::tempdir().unwrap();
            let certs = tmp.path().join("certs");
            std::fs::create_dir(&certs).unwrap();
            std::fs::write(certs.join("ca.pem"), "a certificate").unwrap();
            std::fs::write(tmp.path().join("secret"), "a secret").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(tmp.path().join("secret"), certs.join("link")).unwrap();
            tmp
        });
        tmp.path().canonicalize().unwrap()
    }

    /// Put the plugin in a new folder, with these grants in its package.
    fn package(&mut self, plugin: &Plugin, grants: &[String]) -> PluginHostBuilder {
        let folder = tempfile::tempdir_in(self.root()).unwrap().keep();
        let package = put(plugin, fidius_bdd::Runtime::Wasm, &folder);
        let manifest = package.join("package.toml");
        let mut text = std::fs::read_to_string(&manifest).unwrap();
        text += &format!("capabilities = {grants:?}\n");
        std::fs::write(manifest, text).unwrap();
        PluginHost::builder().search_path(folder)
    }

    fn load(
        &mut self,
        plugin: &Plugin,
        grants: &[String],
        with: impl FnOnce(PluginHostBuilder) -> PluginHostBuilder,
    ) -> Result<ExplorerClient, LoadError> {
        let host = with(self.package(plugin, grants));
        let handle = load_from(host, plugin, INTERFACE, fidius_bdd::Runtime::Wasm)?;
        ExplorerClient::from_handle(handle)
    }

    /// The plugin with these grants, on a host with no policy.
    fn given(&mut self, grants: &[String]) {
        let client = self.load(&EXPLORER, grants, |host| host).unwrap();
        self.client = Some(client);
    }

    fn client(&mut self) -> &ExplorerClient {
        if self.client.is_none() {
            self.given(&[]);
        }
        self.client.as_ref().unwrap()
    }

    fn read(&mut self, path: &str) -> String {
        let path = self.root().join(path).display().to_string();
        self.client().read(&path).unwrap()
    }
}

fn assert_denied(answer: &str) {
    assert!(answer.starts_with("denied: "), "not denied: {answer}");
}

/// A policy that allows the path `/open`, and nothing else.
struct OnlyOpen;

impl EgressPolicy for OnlyOpen {
    fn authorize(&self, request: &mut http::request::Parts) -> Result<(), EgressDenied> {
        match request.uri.path() {
            "/open" => Ok(()),
            path => Err(EgressDenied::new(format!("{path} is closed"))),
        }
    }
}

/// An HTTP server on this machine that answers each request.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 2048]);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello",
            );
        }
    });
    format!("http://{address}")
}

#[when("the plugin reads a file, an environment variable, or opens a connection")]
fn the_plugin_tries_each(host: &mut Host) {
    let state = &mut host.limits;
    // The host itself has all three.
    assert!(state.root().join("secret").exists() && std::env::vars().count() > 0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();

    let file = state.read("secret");
    let connection = state.client().connect(&address).unwrap();
    let variables = state.client().environment().unwrap();
    assert_eq!(variables, Vec::<String>::new());
    state.answers = vec![file, connection];
}

#[then("each attempt fails inside the plugin")]
fn each_attempt_fails(host: &mut Host) {
    assert!(!host.limits.answers.is_empty());
    for answer in &host.limits.answers {
        assert_denied(answer);
    }
}

#[then("the plugin can still answer the call")]
fn the_plugin_can_answer(host: &mut Host) {
    assert_eq!(host.limits.client().name().unwrap(), "explorer");
}

#[given(regex = r#"^a grant for the variable "(\w+)"$"#)]
fn a_grant_for_a_variable(host: &mut Host, name: String) {
    std::env::set_var(&name, "debug");
    std::env::set_var("FIDIUS_BDD_SECRET", "a secret");
    host.limits.given(&[format!("env:{name}")]);
}

#[then(regex = r#"^the plugin reads "(\w+)"$"#)]
fn the_plugin_reads_the_variable(host: &mut Host, name: String) {
    let variables = host.limits.client().environment().unwrap();
    assert!(
        variables.contains(&format!("{name}=debug")),
        "{variables:?}"
    );
}

#[then("it cannot see any other variable")]
fn no_other_variable(host: &mut Host) {
    assert_eq!(host.limits.client().environment().unwrap().len(), 1);
}

#[given(r#"a grant to read the folder "certs""#)]
fn a_grant_for_a_folder(host: &mut Host) {
    let certs = host.limits.root().join("certs");
    host.limits.given(&[format!("fs:ro:{}", certs.display())]);
}

#[then(r#"the plugin reads a file in "certs""#)]
fn the_plugin_reads_a_file(host: &mut Host) {
    assert_eq!(host.limits.read("certs/ca.pem"), "a certificate");
}

#[then("it cannot write there")]
fn it_cannot_write(host: &mut Host) {
    let certs = host.limits.root().join("certs");
    for name in ["ca.pem", "new"] {
        let path = certs.join(name).display().to_string();
        assert_denied(&host.limits.client().write(&path).unwrap());
    }
    assert!(!certs.join("new").exists());
}

#[then(r#"it cannot leave the folder, also through "..", or through a link"#)]
fn it_cannot_leave(host: &mut Host) {
    for path in ["secret", "certs/../secret", "certs/link"] {
        // The path is right: the host can read it.
        assert_eq!(
            std::fs::read_to_string(host.limits.root().join(path)).unwrap(),
            "a secret"
        );
        assert_denied(&host.limits.read(path));
    }
}

#[when("only the package asks for HTTP, or only the host allows it")]
fn one_key_only(host: &mut Host) {
    let url = format!("{}/open", server());
    let asks = host.limits.load(&FETCHER, &["http".into()], |host| host);
    let allows = host
        .limits
        .load(&FETCHER, &[], |host| host.egress(OnlyOpen));
    for client in [asks, allows] {
        // The host can refuse the plugin, or the plugin the request.
        host.limits.answers.push(match client {
            Err(error) => format!("denied: {error}"),
            Ok(client) => client.fetch(&url).unwrap(),
        });
    }
}

#[then("the plugin has no HTTP")]
fn no_http(host: &mut Host) {
    assert_eq!(host.limits.answers.len(), 2);
    for answer in &host.limits.answers {
        assert_denied(answer);
        assert!(answer.to_lowercase().contains("http"), "{answer}");
    }
}

#[when("both do")]
fn both_keys(host: &mut Host) {
    let load = host
        .limits
        .load(&FETCHER, &["http".into()], |host| host.egress(OnlyOpen));
    host.limits.client = Some(load.unwrap());
}

#[then("the policy of the host decides each request")]
fn the_policy_decides(host: &mut Host) {
    let server = server();
    let client = host.limits.client();
    assert_eq!(client.fetch(&format!("{server}/open")).unwrap(), "hello");
    assert_denied(&client.fetch(&format!("{server}/closed")).unwrap());
    assert_eq!(client.fetch(&format!("{server}/open")).unwrap(), "hello");
}

#[given("a grant for the network with no policy")]
fn a_grant_for_the_network(host: &mut Host) {
    // The grant gives something: with it, the plugin can look up a name.
    let localhost = "localhost".to_string();
    assert_denied(&host.limits.client().resolve(&localhost).unwrap());
    host.limits.given(&["network".into()]);
    assert_eq!(
        host.limits.client().resolve(&localhost).unwrap(),
        "resolved"
    );
}

#[when("the plugin connects to localhost, a private address, or cloud metadata")]
fn the_plugin_connects(host: &mut Host) {
    // Something listens here, so that only the sandbox can refuse.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    for address in [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        "10.0.0.1:80".to_string(),
        "192.168.0.1:80".to_string(),
        "169.254.169.254:80".to_string(),
    ] {
        let answer = host.limits.client().connect(&address).unwrap();
        host.limits.answers.push(answer);
    }
}

#[then("the connection is refused")]
fn the_connection_is_refused(host: &mut Host) {
    assert_eq!(host.limits.answers.len(), 5);
    for answer in &host.limits.answers {
        assert_denied(answer);
        // Not a network that is not there: the sandbox says no at once.
        assert!(answer.to_lowercase().contains("permission"), "{answer}");
    }
}

#[given("a package that asks for a folder and for HTTP")]
fn a_package_that_asks(host: &mut Host) {
    let certs = format!("fs:ro:{}", host.limits.root().join("certs").display());
    // With its own grants, the plugin has the folder.
    host.limits.given(&[certs, "http".into()]);
    assert_eq!(host.limits.read("certs/ca.pem"), "a certificate");
}

#[when("the host loads it and grants nothing")]
fn the_host_grants_nothing(host: &mut Host) {
    let certs = format!("fs:ro:{}", host.limits.root().join("certs").display());
    let grants = [certs, "http".to_string()];
    let mut load = |plugin: &Plugin| -> Result<PluginHandle, LoadError> {
        let from = host
            .limits
            .package(plugin, &grants)
            .egress(OnlyOpen)
            .build()?;
        from.load_wasm_configured_with_grants(plugin.name(), INTERFACE.wasm, &(), vec![], None)
    };
    let fetcher = load(&FETCHER);
    let explorer = load(&EXPLORER).unwrap();
    host.limits.client = Some(ExplorerClient::from_handle(explorer).unwrap());
    let url = format!("{}/open", server());
    host.limits.answers = vec![match fetcher {
        Err(error) => format!("denied: {error}"),
        Ok(handle) => ExplorerClient::from_handle(handle)
            .unwrap()
            .fetch(&url)
            .unwrap(),
    }];
}

#[then("the plugin has neither")]
fn the_plugin_has_neither(host: &mut Host) {
    assert_denied(&host.limits.read("certs/ca.pem"));
    assert_denied(&host.limits.answers[0]);
}

#[given(r#"a package that asks for "env", for "fs", or for a misspelled grant"#)]
fn wide_grants(host: &mut Host) {
    for grant in ["env", "fs", "netwrok"] {
        host.limits.answers.push(grant.to_string());
    }
}

pub fn the_host_loads_it(host: &mut Host) {
    for grant in std::mem::take(&mut host.limits.answers) {
        let load = host
            .limits
            .load(&EXPLORER, std::slice::from_ref(&grant), |host| host);
        let error = load
            .err()
            .unwrap_or_else(|| panic!("the host accepted {grant:?}"));
        host.limits.errors.push((grant, error));
    }
}

impl State {
    pub fn is_ready(&self) -> bool {
        !self.answers.is_empty()
    }
}

#[then("the load fails and names the grant")]
fn the_load_fails(host: &mut Host) {
    assert_eq!(host.limits.errors.len(), 3);
    for (grant, error) in &host.limits.errors {
        assert!(error.to_string().contains(&format!("'{grant}")), "{error}");
    }
}

#[given("a plugin with an endless loop")]
fn an_endless_plugin(host: &mut Host) {
    host.limits.given(&[]);
}

#[when("the host calls it with a time limit of 1 second")]
async fn a_call_with_a_limit(host: &mut Host) {
    let spin = host.limits.client.as_ref().unwrap().spin_async();
    host.limits.call = Some(tokio::time::timeout(Duration::from_secs(1), spin).await);
}

#[then("the call ends with a timeout")]
fn the_call_ends(host: &mut Host) {
    let call = host.limits.call.as_ref().expect("the host called it");
    assert!(call.is_err(), "{call:?}");
}

#[then("the host can use other plugins")]
fn the_host_can_use_others(host: &mut Host) {
    host.limits.given(&[]);
    assert_eq!(host.limits.client().name().unwrap(), "explorer");
}
