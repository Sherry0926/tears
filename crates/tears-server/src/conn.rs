//! One client connection: handshake, status, offline-mode login,
//! configuration and a minimal play session in the flat world.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use md5::{Digest, Md5};
use tears_protocol::compress::{build_frame, open_payload};
use tears_protocol::wire::{Reader, WireError, Writer};
use tears_protocol::{FrameError, PacketLimits, VarIntError, read_frame};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tracing::{debug, info};

use crate::play;
use crate::registries::REGISTRIES;
use crate::state::Player;
pub use crate::state::Shared;

/// Minecraft Java 1.21.11 protocol version.
pub const PROTOCOL_VERSION: i32 = 774;
/// Game version name shown in the server list.
pub const VERSION_NAME: &str = "1.21.11";

/// Serverbound packets are small; anything larger is hostile or broken.
const LIMITS: PacketLimits = PacketLimits { max_packet_bytes: 32 * 1024 };
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest decompressed serverbound packet.
const MAX_UNCOMPRESSED: usize = 128 * 1024;

pub(crate) fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

pub(crate) fn wire(e: &WireError) -> io::Error {
    invalid(e.to_string())
}

/// Offline-mode UUID, identical to vanilla's `OfflinePlayer:<name>` scheme.
#[must_use]
pub fn offline_uuid(name: &str) -> [u8; 16] {
    let mut hash: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}").as_bytes()).into();
    hash[6] = (hash[6] & 0x0f) | 0x30;
    hash[8] = (hash[8] & 0x3f) | 0x80;
    hash
}

/// Atomically claims one player slot; false when `max` are already taken.
/// A compare-exchange loop works on every supported Rust version, unlike
/// `fetch_update`, which newer toolchains deprecate.
fn try_reserve_slot(online: &AtomicUsize, max: usize) -> bool {
    let mut current = online.load(Ordering::Acquire);
    loop {
        if current >= max {
            return false;
        }
        match online.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(actual) => current = actual,
        }
    }
}

fn valid_username(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) struct Conn {
    stream: TcpStream,
    buf: Vec<u8>,
    /// `Some(n)` once `set_compression` has been sent: packets of `n` bytes or more are deflated.
    threshold: Option<usize>,
}

impl Conn {
    pub(crate) async fn read_packet(&mut self) -> io::Result<(i32, Vec<u8>)> {
        loop {
            match read_frame(&self.buf, LIMITS) {
                Ok((payload, used)) => {
                    let packet = match self.threshold {
                        Some(t) => open_payload(payload, t, MAX_UNCOMPRESSED)
                            .map_err(|e| invalid(e.to_string()))?,
                        None => payload.to_vec(),
                    };
                    self.buf.drain(..used);
                    let mut r = Reader::new(&packet);
                    let id = r.var_i32().map_err(|e| wire(&e))?;
                    let body = packet[packet.len() - r.remaining()..].to_vec();
                    return Ok((id, body));
                }
                Err(FrameError::Incomplete | FrameError::Length(VarIntError::Incomplete)) => {}
                Err(e) => return Err(invalid(format!("bad frame: {e:?}"))),
            }
            let n = timeout(READ_TIMEOUT, self.stream.read_buf(&mut self.buf))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "read timed out"))??;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }

    pub(crate) async fn send(&mut self, id: i32, body: &[u8]) -> io::Result<()> {
        self.stream.write_all(&build_frame(id, body, self.threshold)).await
    }
}

/// Runs one connection to completion. Errors only mean "this client is done".
///
/// # Errors
///
/// Returns the I/O or protocol error that ended the connection.
pub async fn handle(stream: TcpStream, shared: Arc<Shared>) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut c = Conn { stream, buf: Vec::with_capacity(1024), threshold: None };

    let (id, body) = c.read_packet().await?;
    if id != 0x00 {
        return Err(invalid("expected handshake"));
    }
    let mut r = Reader::new(&body);
    let protocol = r.var_i32().map_err(|e| wire(&e))?;
    let _host = r.string(255).map_err(|e| wire(&e))?;
    let _port = r.u16().map_err(|e| wire(&e))?;
    let next = r.var_i32().map_err(|e| wire(&e))?;
    match next {
        1 => status(&mut c, &shared).await,
        2 | 3 => login(&mut c, &shared, protocol).await,
        _ => Err(invalid("bad next state")),
    }
}

async fn status(c: &mut Conn, shared: &Shared) -> io::Result<()> {
    loop {
        let (id, body) = c.read_packet().await?;
        match id {
            0x00 => {
                let json = serde_json::json!({
                    "version": {"name": VERSION_NAME, "protocol": PROTOCOL_VERSION},
                    "players": {
                        "max": shared.config.max_players,
                        "online": shared.online.load(Ordering::Relaxed),
                        "sample": [],
                    },
                    "description": {"text": shared.config.motd},
                    "enforcesSecureChat": false,
                });
                let mut w = Writer::new();
                w.string(&json.to_string());
                c.send(0x00, &w.into_inner()).await?;
            }
            0x01 => {
                let t = Reader::new(&body).i64().map_err(|e| wire(&e))?;
                let mut w = Writer::new();
                w.i64(t);
                c.send(0x01, &w.into_inner()).await?;
                return Ok(());
            }
            _ => return Err(invalid("unexpected status packet")),
        }
    }
}

async fn login_disconnect(c: &mut Conn, reason: &str) -> io::Result<()> {
    let mut w = Writer::new();
    w.string(&serde_json::json!({"text": reason}).to_string());
    c.send(0x00, &w.into_inner()).await
}

async fn login(c: &mut Conn, shared: &Arc<Shared>, protocol: i32) -> io::Result<()> {
    let (id, body) = c.read_packet().await?;
    if id != 0x00 {
        return Err(invalid("expected login start"));
    }
    let mut r = Reader::new(&body);
    let name = r.string(16).map_err(|e| wire(&e))?.to_owned();
    let _client_uuid = r.uuid().map_err(|e| wire(&e))?;

    if protocol != PROTOCOL_VERSION {
        return login_disconnect(c, &format!("Tears supports Minecraft {VERSION_NAME}")).await;
    }
    if !valid_username(&name) {
        return login_disconnect(c, "Invalid username").await;
    }
    // Reserve a slot atomically so concurrent logins cannot exceed the limit.
    let max = shared.config.max_players;
    if !try_reserve_slot(&shared.online, max) {
        return login_disconnect(c, "Server is full").await;
    }
    let result = session(c, shared, &name).await;
    shared.online.fetch_sub(1, Ordering::AcqRel);
    result
}

async fn session(c: &mut Conn, shared: &Arc<Shared>, name: &str) -> io::Result<()> {
    let uuid = offline_uuid(name);
    let entity = i32::try_from(shared.next_entity.fetch_add(1, Ordering::Relaxed))
        .map_err(|_| invalid("entity id overflow"))?;
    let me = Arc::new(Player { entity, uuid, name: name.to_owned() });

    // Subscribe before joining the roster so no other player's join is missed.
    let events = shared.subscribe();
    let Some(roster) = shared.add_player(Arc::clone(&me)) else {
        return login_disconnect(c, "You are already logged in").await;
    };
    let result = join(c, shared, &me, events, roster).await;
    shared.remove_player(uuid);
    info!(player = name, "left");
    result
}

async fn join(
    c: &mut Conn,
    shared: &Arc<Shared>,
    me: &Arc<Player>,
    events: tokio::sync::broadcast::Receiver<crate::state::Event>,
    roster: Vec<Arc<Player>>,
) -> io::Result<()> {
    if let Some(t) = shared.config.compression_threshold {
        let mut w = Writer::new();
        w.var_len(t);
        c.send(0x03, &w.into_inner()).await?; // sent uncompressed, then it applies
        c.threshold = Some(t);
    }

    let mut w = Writer::new();
    w.bytes(&me.uuid).string(&me.name).var_i32(0);
    c.send(0x02, &w.into_inner()).await?;
    loop {
        let (id, _) = c.read_packet().await?;
        if id == 0x03 {
            break;
        }
        if id != 0x04 && id != 0x02 {
            return Err(invalid("unexpected packet during login"));
        }
    }

    configuration(c).await?;
    info!(player = %me.name, "joined");
    play::run(c, shared, me, events, roster).await
}

async fn configuration(c: &mut Conn) -> io::Result<()> {
    let mut w = Writer::new();
    w.var_i32(1).string("minecraft").string("core").string(VERSION_NAME);
    c.send(0x0e, &w.into_inner()).await?;

    // The client answers with its known packs; brand and settings may arrive first.
    loop {
        let (id, _) = c.read_packet().await?;
        match id {
            0x07 => break,
            0x00 | 0x02 | 0x04 | 0x05 => {}
            _ => return Err(invalid("unexpected configuration packet")),
        }
    }

    for (registry, keys) in REGISTRIES {
        let mut w = Writer::new();
        w.string(registry).var_len(keys.len());
        for key in *keys {
            w.string(key).bool(false);
        }
        c.send(0x07, &w.into_inner()).await?;
    }
    let mut w = Writer::new();
    w.var_i32(1).string("minecraft:vanilla");
    c.send(0x0c, &w.into_inner()).await?;
    c.send(0x0d, &crate::tags::update_tags_body()).await?;
    c.send(0x03, &[]).await?;

    loop {
        let (id, _) = c.read_packet().await?;
        match id {
            0x03 => return Ok(()),
            0x00 | 0x02 | 0x04 | 0x05 | 0x07 => {}
            _ => return Err(invalid("unexpected configuration packet")),
        }
    }
}

/// Accepts connections until the listener fails, enforcing the connection cap.
///
/// # Errors
///
/// Returns the error from `accept`.
pub async fn serve(listener: tokio::net::TcpListener, shared: Arc<Shared>) -> io::Result<()> {
    let permits = Arc::new(tokio::sync::Semaphore::new(shared.config.max_connections));
    loop {
        let (stream, peer) = listener.accept().await?;
        let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
            tracing::warn!(%peer, "connection limit reached");
            continue;
        };
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            if let Err(e) = handle(stream, shared).await {
                debug!(%peer, error = %e, "connection closed");
            }
            drop(permit);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_is_version_3() {
        let u = offline_uuid("Tester");
        assert_eq!(u[6] >> 4, 3);
        assert_eq!(u[8] >> 6, 0b10);
        assert_eq!(u, offline_uuid("Tester"));
        assert_ne!(u, offline_uuid("tester"));
    }

    #[test]
    fn slot_reservation_respects_the_cap() {
        let n = AtomicUsize::new(0);
        assert!(try_reserve_slot(&n, 2));
        assert!(try_reserve_slot(&n, 2));
        assert!(!try_reserve_slot(&n, 2));
        assert_eq!(n.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn username_rules() {
        assert!(valid_username("Steve_1"));
        assert!(!valid_username(""));
        assert!(!valid_username("seventeen_chars_ab"));
        assert!(!valid_username("bad name"));
    }
}
