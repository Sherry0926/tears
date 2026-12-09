//! Hostile-input and status tests against a real listener.

use std::time::Duration;

use tears_protocol::wire::{Reader, Writer};
use tears_server::Config;
use tears_server::conn::{PROTOCOL_VERSION, Shared, serve};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

async fn start(config: Config) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, Shared::new(config)));
    addr
}

fn handshake(protocol: i32, next: i32) -> Vec<u8> {
    let mut w = Writer::new();
    w.var_i32(protocol).string("localhost").u16(25565).var_i32(next);
    Writer::frame(0, &w.into_inner())
}

async fn read_all(s: &mut TcpStream) -> Vec<u8> {
    let mut out = Vec::new();
    timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await.expect("closed in time").ok();
    out
}

#[tokio::test]
async fn status_reports_version_and_echoes_ping() {
    let addr = start(Config::default()).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&handshake(PROTOCOL_VERSION, 1)).await.unwrap();
    s.write_all(&Writer::frame(0, &[])).await.unwrap();
    let mut ping = Writer::new();
    ping.i64(42);
    s.write_all(&Writer::frame(1, &ping.into_inner())).await.unwrap();
    let out = read_all(&mut s).await;
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("\"protocol\":774"), "{text}");
    assert_eq!(&out[out.len() - 10..], &[9, 1, 0, 0, 0, 0, 0, 0, 0, 42]);
}

#[tokio::test]
async fn oversized_frame_is_dropped() {
    let addr = start(Config::default()).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    // Claims a 100 MiB packet.
    s.write_all(&[0x80, 0x80, 0x80, 0x32]).await.unwrap();
    assert_eq!(read_all(&mut s).await, Vec::<u8>::new());
}

#[tokio::test]
async fn garbage_is_dropped() {
    let addr = start(Config::default()).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&[0xff; 64]).await.unwrap();
    assert_eq!(read_all(&mut s).await, Vec::<u8>::new());
}

#[tokio::test]
async fn wrong_protocol_gets_a_disconnect_message() {
    let addr = start(Config::default()).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&handshake(PROTOCOL_VERSION - 1, 2)).await.unwrap();
    let mut w = Writer::new();
    w.string("Steve").bytes(&[0; 16]);
    s.write_all(&Writer::frame(0, &w.into_inner())).await.unwrap();
    let out = read_all(&mut s).await;
    let mut r = Reader::new(&out);
    let _len = r.var_i32().unwrap();
    assert_eq!(r.var_i32().unwrap(), 0);
    assert!(r.string(1024).unwrap().contains("1.21.11"));
}

#[tokio::test]
async fn invalid_username_is_refused() {
    let addr = start(Config::default()).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&handshake(PROTOCOL_VERSION, 2)).await.unwrap();
    let mut w = Writer::new();
    w.string("bad name").bytes(&[0; 16]);
    s.write_all(&Writer::frame(0, &w.into_inner())).await.unwrap();
    let out = read_all(&mut s).await;
    assert!(String::from_utf8_lossy(&out).contains("Invalid username"));
}

#[tokio::test]
async fn full_server_refuses_login() {
    let addr = start(Config { max_players: 0, ..Config::default() }).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&handshake(PROTOCOL_VERSION, 2)).await.unwrap();
    let mut w = Writer::new();
    w.string("Steve").bytes(&[0; 16]);
    s.write_all(&Writer::frame(0, &w.into_inner())).await.unwrap();
    assert!(String::from_utf8_lossy(&read_all(&mut s).await).contains("full"));
}
