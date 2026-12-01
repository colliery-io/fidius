// Copyright 2026 Colliery, Inc. Licensed under Apache 2.0
//
// File and socket helpers over the `wasip3` bindings, shared by the WASI 0.3
// fixtures `macro-async-grants` and `macro-async-configured` (FIDIUS-T-0213).

#![allow(dead_code)]

use wasip3::filesystem::types::{Descriptor, DescriptorFlags, OpenFlags, PathFlags};
use wasip3::sockets::types::{
    IpAddress, IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, Ipv6SocketAddress, TcpSocket,
};

pub(crate) fn loopback(port: u16) -> IpSocketAddress {
    IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port,
        address: (127, 0, 0, 1),
    })
}

pub(crate) fn socket_addr(ip: IpAddress, port: u16) -> IpSocketAddress {
    match ip {
        IpAddress::Ipv4(address) => IpSocketAddress::Ipv4(Ipv4SocketAddress { port, address }),
        IpAddress::Ipv6(address) => IpSocketAddress::Ipv6(Ipv6SocketAddress {
            port,
            flow_info: 0,
            address,
            scope_id: 0,
        }),
    }
}

pub(crate) fn family(addr: &IpSocketAddress) -> IpAddressFamily {
    match addr {
        IpSocketAddress::Ipv4(_) => IpAddressFamily::Ipv4,
        IpSocketAddress::Ipv6(_) => IpAddressFamily::Ipv6,
    }
}

/// The preopen whose guest path holds `path`, and the rest of the path.
pub(crate) fn preopen_for(path: &str) -> Option<(Descriptor, String)> {
    wasip3::filesystem::preopens::get_directories()
        .into_iter()
        .find_map(|(dir, root)| {
            let rest = path.strip_prefix(root.trim_end_matches('/'))?;
            let rest = rest.strip_prefix('/')?;
            Some((dir, rest.to_string()))
        })
}

pub(crate) async fn read_file(path: &str) -> Result<String, String> {
    let (dir, rel) = preopen_for(path).ok_or("no preopen")?;
    let file = dir
        .open_at(
            PathFlags::empty(),
            rel,
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (data, done) = file.read_via_stream(0);
    let bytes = data.collect().await;
    done.await.map_err(|e| format!("{e:?}"))?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

pub(crate) async fn write_file(path: &str, contents: Vec<u8>) -> Result<(), String> {
    let (dir, rel) = preopen_for(path).ok_or("no preopen")?;
    let file = dir
        .open_at(
            PathFlags::empty(),
            rel,
            OpenFlags::CREATE | OpenFlags::TRUNCATE,
            DescriptorFlags::WRITE,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (mut tx, rx) = wasip3::wit_stream::new::<u8>();
    let done = file.write_via_stream(rx, 0);
    let unwritten = tx.write_all(contents).await;
    drop(tx);
    done.await.map_err(|e| format!("{e:?}"))?;
    if unwritten.is_empty() {
        Ok(())
    } else {
        Err("short write".to_string())
    }
}

/// Split `host:port` (`[v6]:port` too).
pub(crate) fn split_addr(addr: &str) -> Option<(String, u16)> {
    let (host, port) = addr.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    Some((host.to_string(), port.parse().ok()?))
}

/// Like `std::net::TcpStream::connect`: look the host up, then try each
/// address in turn.
pub(crate) async fn tcp_echo(addr: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let (host, port) = split_addr(addr).ok_or("bad address")?;
    let ips = wasip3::sockets::ip_name_lookup::resolve_addresses(host)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let mut last = "no address".to_string();
    for ip in ips {
        let remote = socket_addr(ip, port);
        let socket = TcpSocket::create(family(&remote)).map_err(|e| format!("{e:?}"))?;
        match socket.connect(remote).await {
            Ok(()) => return echo_on(&socket, payload).await,
            Err(e) => last = format!("{e:?}"),
        }
    }
    Err(last)
}

pub(crate) async fn echo_on(socket: &TcpSocket, payload: &[u8]) -> Result<Vec<u8>, String> {
    let (mut tx, rx) = wasip3::wit_stream::new::<u8>();
    let sent = socket.send(rx);
    tx.write_all(payload.to_vec()).await;
    drop(tx);
    sent.await.map_err(|e| format!("{e:?}"))?;
    let (data, done) = socket.receive();
    let mut back = data.collect().await;
    let _ = done.await;
    back.truncate(payload.len());
    Ok(back)
}
