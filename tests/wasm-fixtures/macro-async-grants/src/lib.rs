// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// WASI 0.3 grants fixture (FIDIUS-T-0213). Each method reaches a WASI 0.3
// interface through the `wasip3` bindings, so the host test sees what a 0.3
// guest gets under each grant.

#![allow(async_fn_in_trait)]

include!("interface.rs");

mod wasi_io;

use wasi_io::{loopback, read_file, tcp_echo, write_file};
use wasip3::sockets::types::{IpAddress, IpAddressFamily, TcpSocket, UdpSocket};

pub struct AsyncGrantsPlugin;

#[fidius_macro::plugin_impl(AsyncGrants, crate = "fidius_guest")]
impl AsyncGrants for AsyncGrantsPlugin {
    async fn probe(&self, port: u16) -> String {
        probe(port).await
    }

    async fn exit_now(&self) -> String {
        wasip3::cli::exit::exit(Ok(()));
        "not reached".to_string()
    }

    async fn env_var(&self, name: String) -> String {
        wasip3::cli::environment::get_environment()
            .into_iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
            .unwrap_or_else(|| "UNSET".to_string())
    }

    async fn read_file(&self, path: String) -> String {
        read_file(&path).await.unwrap_or_default()
    }

    async fn write_file(&self, path: String, contents: String) -> bool {
        write_file(&path, contents.into_bytes()).await.is_ok()
    }

    async fn tcp_echo(&self, addr: String, payload: Vec<u8>) -> Vec<u8> {
        tcp_echo(&addr, &payload).await.unwrap_or_default()
    }

    async fn tcp_seq(&self, addrs: Vec<String>, payload: Vec<u8>) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for addr in addrs {
            out.push(tcp_echo(&addr, &payload).await.unwrap_or_default());
        }
        out
    }

    async fn lookup(&self, name: String) -> String {
        match wasip3::sockets::ip_name_lookup::resolve_addresses(name).await {
            Ok(addrs) => addrs
                .iter()
                .map(show_ip)
                .collect::<Vec<_>>()
                .join(","),
            Err(e) => format!("ERROR: {e:?}"),
        }
    }
}

fn show_ip(ip: &IpAddress) -> String {
    match ip {
        IpAddress::Ipv4((a, b, c, d)) => format!("{a}.{b}.{c}.{d}"),
        IpAddress::Ipv6(s) => std::net::Ipv6Addr::new(s.0, s.1, s.2, s.3, s.4, s.5, s.6, s.7)
            .to_string(),
    }
}


/// One `key=value` line per check; a WASI error shows as `ERR(<code>)`.
async fn probe(port: u16) -> String {
    let mut out = Vec::new();
    let mut line = |k: &str, v: String| out.push(format!("{k}={v}"));

    // wasi:cli/environment
    line(
        "env",
        wasip3::cli::environment::get_environment().len().to_string(),
    );
    line(
        "args",
        wasip3::cli::environment::get_arguments().len().to_string(),
    );
    line(
        "cwd",
        format!("{:?}", wasip3::cli::environment::get_initial_cwd()),
    );

    // wasi:cli/stdin, stdout, stderr
    let (stdin, stdin_done) = wasip3::cli::stdin::read_via_stream();
    let read = stdin.collect().await;
    line("stdin", format!("{}:{:?}", read.len(), stdin_done.await));
    let (mut tx, rx) = wasip3::wit_stream::new::<u8>();
    let done = wasip3::cli::stdout::write_via_stream(rx);
    tx.write_all(b"probe stdout\n".to_vec()).await;
    drop(tx);
    line("stdout", format!("{:?}", done.await));
    let (mut tx, rx) = wasip3::wit_stream::new::<u8>();
    let done = wasip3::cli::stderr::write_via_stream(rx);
    tx.write_all(b"probe stderr\n".to_vec()).await;
    drop(tx);
    line("stderr", format!("{:?}", done.await));

    // wasi:cli/terminal-* (terminal-input / -output are their resources)
    line(
        "terminal_stdin",
        wasip3::cli::terminal_stdin::get_terminal_stdin()
            .is_some()
            .to_string(),
    );
    line(
        "terminal_stdout",
        wasip3::cli::terminal_stdout::get_terminal_stdout()
            .is_some()
            .to_string(),
    );
    line(
        "terminal_stderr",
        wasip3::cli::terminal_stderr::get_terminal_stderr()
            .is_some()
            .to_string(),
    );

    // wasi:clocks/* (baseline)
    let _ = wasip3::clocks::monotonic_clock::now();
    let _ = wasip3::clocks::system_clock::now();
    wasip3::clocks::monotonic_clock::wait_for(1_000).await;
    line("clocks", "ok".to_string());

    // wasi:random/* (baseline)
    let bytes = wasip3::random::random::get_random_bytes(8);
    let _ = wasip3::random::insecure::get_insecure_random_u64();
    let _ = wasip3::random::insecure_seed::get_insecure_seed();
    line("random", bytes.len().to_string());

    // wasi:filesystem/preopens, types
    line(
        "preopens",
        wasip3::filesystem::preopens::get_directories()
            .len()
            .to_string(),
    );

    // wasi:sockets/ip-name-lookup
    line(
        "lookup",
        match wasip3::sockets::ip_name_lookup::resolve_addresses("localhost".to_string()).await {
            Ok(a) => format!("ok:{}", a.len()),
            Err(e) => format!("ERR({e:?})"),
        },
    );

    // wasi:sockets/types: TCP connect, TCP bind + listen, UDP send
    line(
        "tcp_connect",
        match TcpSocket::create(IpAddressFamily::Ipv4) {
            Ok(s) => match s.connect(loopback(port)).await {
                Ok(()) => "ok".to_string(),
                Err(e) => format!("ERR({e:?})"),
            },
            Err(e) => format!("ERR({e:?})"),
        },
    );
    line(
        "tcp_listen",
        match TcpSocket::create(IpAddressFamily::Ipv4) {
            Ok(s) => match s.bind(loopback(0)).and_then(|()| s.listen().map(drop)) {
                Ok(()) => "ok".to_string(),
                Err(e) => format!("ERR({e:?})"),
            },
            Err(e) => format!("ERR({e:?})"),
        },
    );
    line(
        "udp_send",
        match UdpSocket::create(IpAddressFamily::Ipv4) {
            Ok(s) => match s.send(b"probe".to_vec(), Some(loopback(port))).await {
                Ok(()) => "ok".to_string(),
                Err(e) => format!("ERR({e:?})"),
            },
            Err(e) => format!("ERR({e:?})"),
        },
    );

    out.join("\n")
}

