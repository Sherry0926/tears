//! One client connection: handshake, status, offline-mode login,
//! configuration and a minimal play session in the flat world.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use md5::{Digest, Md5};
use tears_protocol::wire::{Reader, WireError, Writer};
use tears_protocol::{FrameError, PacketLimits, VarIntError, read_frame};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, interval, timeout};
use tracing::{debug, info};

use crate::registries::REGISTRIES;
use crate::{Config, world};

/// Minecraft Java 1.21.11 protocol version.
pub const PROTOCOL_VERSION: i32 = 774;
/// Game version name shown in the server list.
pub const VERSION_NAME: &str = "1.21.11";

/// Serverbound packets are small; anything larger is hostile or broken.
const LIMITS: PacketLimits = PacketLimits { max_packet_bytes: 32 * 1024 };
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(10);

/// State shared by all connections.
#[derive(Debug)]
pub struct Shared {
    /// Server settings.
    pub config: Config,
    /// Players currently in the play state.
    pub online: AtomicUsize,
    /// The chunk body shared by every chunk.
    pub chunk_body: Vec<u8>,
    /// Source of entity ids.
    pub next_entity: AtomicUsize,
}

impl Shared {
    /// Builds shared state, encoding the flat chunk once.
    #[must_use]
    pub fn new(config: Config) -> Arc<Self> {
        Arc::new(Self {
            config,
            online: AtomicUsize::new(0),
            chunk_body: world::chunk_body(),
            next_entity: AtomicUsize::new(1),
        })
    }
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn wire(e: &WireError) -> io::Error {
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

struct Conn {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl Conn {
    async fn read_packet(&mut self) -> io::Result<(i32, Vec<u8>)> {
        loop {
            match read_frame(&self.buf, LIMITS) {
                Ok((payload, used)) => {
                    let mut r = Reader::new(payload);
                    let id = r.var_i32().map_err(|e| wire(&e))?;
                    let body = payload[payload.len() - r.remaining()..].to_vec();
                    self.buf.drain(..used);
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

    async fn send(&mut self, id: i32, body: &[u8]) -> io::Result<()> {
        self.stream.write_all(&Writer::frame(id, body)).await
    }
}

/// Runs one connection to completion. Errors only mean "this client is done".
///
/// # Errors
///
/// Returns the I/O or protocol error that ended the connection.
pub async fn handle(stream: TcpStream, shared: Arc<Shared>) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut c = Conn { stream, buf: Vec::with_capacity(1024) };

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

    let mut w = Writer::new();
    w.bytes(&uuid).string(name).var_i32(0);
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
    info!(player = name, "joined");
    let result = play(c, shared).await;
    info!(player = name, "left");
    result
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
    let mut w = Writer::new();
    w.var_i32(0); // no tags yet
    c.send(0x0d, &w.into_inner()).await?;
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

const SPAWN: (f64, f64, f64) = (0.5, world::SURFACE_Y as f64 + 1.0, 0.5);

fn pack_position(x: i32, y: i32, z: i32) -> i64 {
    let (x, y, z) = (i64::from(x) & 0x3ff_ffff, i64::from(y) & 0xfff, i64::from(z) & 0x3ff_ffff);
    (x << 38) | (z << 12) | y
}

async fn play(c: &mut Conn, shared: &Arc<Shared>) -> io::Result<()> {
    let cfg = &shared.config;
    let entity = i32::try_from(shared.next_entity.fetch_add(1, Ordering::Relaxed))
        .map_err(|_| invalid("entity id overflow"))?;

    // login
    let mut w = Writer::new();
    w.i32(entity).bool(false).var_i32(1).string("minecraft:overworld");
    w.var_len(cfg.max_players)
        .var_i32(i32::from(cfg.view_distance))
        .var_i32(i32::from(cfg.view_distance));
    w.bool(false).bool(true).bool(false);
    // SpawnInfo
    w.var_i32(0).string("minecraft:overworld").i64(0).i8(1).u8(0xff).bool(false).bool(true);
    w.bool(false).var_i32(0).var_i32(-63);
    w.bool(false); // enforcesSecureChat
    c.send(0x30, &w.into_inner()).await?;

    // abilities: creative-style flags (invulnerable | allow flying), default speeds
    let mut w = Writer::new();
    w.u8(0x01 | 0x04).f32(0.05).f32(0.1);
    c.send(0x3e, &w.into_inner()).await?;

    // position (teleport id 1)
    let mut w = Writer::new();
    w.var_i32(1).f64(SPAWN.0).f64(SPAWN.1).f64(SPAWN.2).f64(0.0).f64(0.0).f64(0.0);
    w.f32(0.0).f32(0.0).u32(0);
    c.send(0x46, &w.into_inner()).await?;

    // spawn position
    let mut w = Writer::new();
    w.string("minecraft:overworld")
        .i64(pack_position(0, world::SURFACE_Y + 1, 0))
        .f32(0.0)
        .f32(0.0);
    c.send(0x5f, &w.into_inner()).await?;

    // time
    let mut w = Writer::new();
    w.i64(0).i64(6000).bool(false);
    c.send(0x6f, &w.into_inner()).await?;

    // health: clients treat the first update as "the player exists"
    let mut w = Writer::new();
    w.f32(20.0).var_i32(20).f32(5.0);
    c.send(0x66, &w.into_inner()).await?;

    // "start waiting for level chunks"
    let mut w = Writer::new();
    w.u8(13).f32(0.0);
    c.send(0x26, &w.into_inner()).await?;

    let mut w = Writer::new();
    w.var_i32(0).var_i32(0);
    c.send(0x5c, &w.into_inner()).await?;

    c.send(0x0c, &[]).await?; // chunk batch start
    let radius = i32::from(cfg.view_distance);
    let mut count = 0;
    let mut packet = Vec::with_capacity(8 + shared.chunk_body.len());
    for cx in -radius..=radius {
        for cz in -radius..=radius {
            packet.clear();
            packet.extend_from_slice(&cx.to_be_bytes());
            packet.extend_from_slice(&cz.to_be_bytes());
            packet.extend_from_slice(&shared.chunk_body);
            c.send(0x2c, &packet).await?;
            count += 1;
        }
    }
    let mut w = Writer::new();
    w.var_i32(count);
    c.send(0x0b, &w.into_inner()).await?;

    // Keep-alive loop. Other serverbound packets are read and ignored in M1.
    let mut tick = interval(KEEP_ALIVE_EVERY);
    tick.tick().await;
    let mut pending: Option<(i64, Instant)> = None;
    let mut counter = 0_i64;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if pending.is_some_and(|(_, at)| at.elapsed() > READ_TIMEOUT) {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "keep-alive timeout"));
                }
                counter += 1;
                let mut w = Writer::new();
                w.i64(counter);
                c.send(0x2b, &w.into_inner()).await?;
                pending.get_or_insert((counter, Instant::now()));
            }
            packet = c.read_packet() => {
                let (id, body) = packet?;
                if id == 0x1b {
                    let got = Reader::new(&body).i64().map_err(|e| wire(&e))?;
                    if pending.is_some_and(|(sent, _)| sent == got) {
                        pending = None;
                    }
                } else {
                    debug!(id, "ignored serverbound play packet");
                }
            }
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

    #[test]
    fn position_packing_matches_vanilla() {
        assert_eq!(pack_position(0, -60, 0), 0xfc4);
        assert_eq!(pack_position(1, 0, 0), 1 << 38);
    }
}
