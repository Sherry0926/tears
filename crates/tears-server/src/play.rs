//! The play state: world entry, movement, chunk streaming, player list and chat.

use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tears_protocol::wire::{Reader, Writer};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, interval};
use tracing::{debug, info, warn};

use crate::conn::{Conn, READ_TIMEOUT, invalid, wire};
use crate::state::{Event, Player, Shared};

const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(10);
/// Largest legal coordinate (vanilla's world border limit).
const MAX_COORD: f64 = 30_000_000.0;
/// Largest horizontal move accepted in a single movement packet.
const MAX_STEP: f64 = 64.0;
/// Longest chat message vanilla allows.
const MAX_CHAT_CHARS: usize = 256;

/// Where players appear.
pub const SPAWN: (f64, f64, f64) = (0.5, -60.0, 0.5);

/// Block coordinate to chunk coordinate.
#[must_use]
pub fn chunk_of(coord: f64) -> i32 {
    // MAX_COORD keeps the value far inside i32.
    #[allow(clippy::cast_possible_truncation)]
    {
        (coord / 16.0).floor() as i32
    }
}

/// A chunk column coordinate.
pub type ChunkPos = (i32, i32);

/// Chunks to send and to forget after the view center moves.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Delta {
    /// New chunks, nearest first.
    pub load: Vec<ChunkPos>,
    /// Chunks that left the view.
    pub unload: Vec<ChunkPos>,
}

/// Tracks which chunks a client currently holds.
#[derive(Debug)]
pub struct Streamer {
    radius: i32,
    loaded: HashSet<(i32, i32)>,
}

impl Streamer {
    /// Creates a streamer that keeps a `(2 * radius + 1)` square around the player.
    #[must_use]
    pub fn new(radius: i32) -> Self {
        Self { radius, loaded: HashSet::new() }
    }

    /// Moves the view center, returning what to load (nearest first) and unload.
    pub fn move_to(&mut self, center: ChunkPos) -> Delta {
        let r = self.radius;
        let (cx, cz) = center;
        let mut load = Vec::new();
        for x in cx.saturating_sub(r)..=cx.saturating_add(r) {
            for z in cz.saturating_sub(r)..=cz.saturating_add(r) {
                if self.loaded.insert((x, z)) {
                    load.push((x, z));
                }
            }
        }
        load.sort_by_key(|&(x, z)| {
            let (dx, dz) = (i64::from(x) - i64::from(cx), i64::from(z) - i64::from(cz));
            dx * dx + dz * dz
        });
        let unload: Vec<_> = self
            .loaded
            .iter()
            .copied()
            .filter(|&(x, z)| (x - cx).abs() > r || (z - cz).abs() > r)
            .collect();
        for key in &unload {
            self.loaded.remove(key);
        }
        Delta { load, unload }
    }

    /// Number of chunks currently held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.loaded.len()
    }

    /// Whether no chunks are held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.loaded.is_empty()
    }
}

/// Allows `capacity` messages per `window`; extra ones are refused.
#[derive(Debug)]
pub struct RateLimit {
    capacity: usize,
    window: Duration,
    stamps: Vec<Instant>,
}

impl RateLimit {
    /// Creates a limiter.
    #[must_use]
    pub fn new(capacity: usize, window: Duration) -> Self {
        Self { capacity, window, stamps: Vec::new() }
    }

    /// Records an attempt at `now`; false if it exceeds the limit.
    pub fn allow(&mut self, now: Instant) -> bool {
        let window = self.window;
        self.stamps.retain(|&t| now.duration_since(t) < window);
        if self.stamps.len() >= self.capacity {
            return false;
        }
        self.stamps.push(now);
        true
    }
}

/// Whether a chat message is acceptable: non-empty, short, no control characters or `§`.
#[must_use]
pub fn valid_chat(msg: &str) -> bool {
    !msg.trim().is_empty()
        && msg.chars().count() <= MAX_CHAT_CHARS
        && msg.chars().all(|c| !c.is_control() && c != '\u{a7}')
}

/// Checks a client-reported position; returns it if finite and in bounds.
#[must_use]
pub fn sane_position(x: f64, y: f64, z: f64) -> Option<(f64, f64, f64)> {
    let ok = |v: f64| v.is_finite() && v.abs() <= MAX_COORD;
    (ok(x) && ok(y) && ok(z)).then_some((x, y, z))
}

/// Whether moving from `from` to `to` in one packet is too fast to accept.
#[must_use]
pub fn too_fast(from: (f64, f64), to: (f64, f64)) -> bool {
    (to.0 - from.0).hypot(to.1 - from.1) > MAX_STEP
}

fn pack_position(x: i32, y: i32, z: i32) -> i64 {
    let (x, y, z) = (i64::from(x) & 0x3ff_ffff, i64::from(y) & 0xfff, i64::from(z) & 0x3ff_ffff);
    (x << 38) | (z << 12) | y
}

fn player_info_body(players: &[Arc<Player>]) -> Vec<u8> {
    // add_player | update_game_mode | update_listed | update_latency
    let mut w = Writer::new();
    w.u8(0x01 | 0x04 | 0x08 | 0x10).var_len(players.len());
    for p in players {
        w.bytes(&p.uuid).string(&p.name).var_i32(0); // no skin properties
        w.var_i32(1).bool(true).var_i32(0); // creative, listed, 0 ms
    }
    w.into_inner()
}

async fn system_chat(c: &mut Conn, text: &str) -> io::Result<()> {
    let mut w = Writer::new();
    w.text_component(text).bool(false);
    c.send(0x77, &w.into_inner()).await
}

async fn kick(c: &mut Conn, reason: &str) -> io::Result<()> {
    let mut w = Writer::new();
    w.text_component(reason);
    c.send(0x20, &w.into_inner()).await
}

async fn send_chunks(
    c: &mut Conn,
    shared: &Shared,
    delta: &Delta,
    scratch: &mut Vec<u8>,
) -> io::Result<()> {
    let (load, unload) = (&delta.load, &delta.unload);
    for &(x, z) in unload {
        let mut w = Writer::new();
        w.i32(z).i32(x);
        c.send(0x25, &w.into_inner()).await?;
    }
    if load.is_empty() {
        return Ok(());
    }
    c.send(0x0c, &[]).await?; // chunk batch start
    for &(x, z) in load {
        scratch.clear();
        scratch.extend_from_slice(&x.to_be_bytes());
        scratch.extend_from_slice(&z.to_be_bytes());
        scratch.extend_from_slice(&shared.chunk_body);
        c.send(0x2c, scratch).await?;
    }
    let mut w = Writer::new();
    w.var_len(load.len());
    c.send(0x0b, &w.into_inner()).await
}

/// Sends everything a client needs to appear in the world, up to the first chunks.
async fn enter_world(
    c: &mut Conn,
    shared: &Shared,
    me: &Player,
    roster: &[Arc<Player>],
) -> io::Result<()> {
    let cfg = &shared.config;
    let radius = i32::from(cfg.view_distance);

    // login
    let mut w = Writer::new();
    w.i32(me.entity).bool(false).var_i32(1).string("minecraft:overworld");
    w.var_len(cfg.max_players).var_i32(radius).var_i32(radius);
    w.bool(false).bool(true).bool(false);
    // SpawnInfo: overworld, flat, creative
    w.var_i32(0).string("minecraft:overworld").i64(0).i8(1).u8(0xff).bool(false).bool(true);
    w.bool(false).var_i32(0).var_i32(-63);
    w.bool(false); // enforcesSecureChat
    c.send(0x30, &w.into_inner()).await?;

    // abilities: invulnerable | allow flying
    let mut w = Writer::new();
    w.u8(0x01 | 0x04).f32(0.05).f32(0.1);
    c.send(0x3e, &w.into_inner()).await?;

    c.send(0x44, &player_info_body(roster)).await?;

    // position (teleport id 1)
    let mut w = Writer::new();
    w.var_i32(1).f64(SPAWN.0).f64(SPAWN.1).f64(SPAWN.2).f64(0.0).f64(0.0).f64(0.0);
    w.f32(0.0).f32(0.0).u32(0);
    c.send(0x46, &w.into_inner()).await?;

    // spawn position
    let mut w = Writer::new();
    w.string("minecraft:overworld").i64(pack_position(0, -60, 0)).f32(0.0).f32(0.0);
    c.send(0x5f, &w.into_inner()).await?;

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
    c.send(0x26, &w.into_inner()).await
}

/// Runs the play state until the client leaves or misbehaves.
///
/// `events` must have been subscribed to before `roster` was taken.
// `x`/`y`/`z` coordinates and the `w`/`r` writer/reader are conventional short names here.
#[allow(clippy::many_single_char_names)]
pub(crate) async fn run(
    c: &mut Conn,
    shared: &Arc<Shared>,
    me: &Arc<Player>,
    mut events: tokio::sync::broadcast::Receiver<Event>,
    roster: Vec<Arc<Player>>,
) -> io::Result<()> {
    enter_world(c, shared, me, &roster).await?;
    let radius = i32::from(shared.config.view_distance);

    let mut stream = Streamer::new(radius);
    let mut center = (chunk_of(SPAWN.0), chunk_of(SPAWN.2));
    let mut w = Writer::new();
    w.var_i32(center.0).var_i32(center.1);
    c.send(0x5c, &w.into_inner()).await?;
    let mut scratch = Vec::with_capacity(8 + shared.chunk_body.len());
    let delta = stream.move_to(center);
    send_chunks(c, shared, &delta, &mut scratch).await?;

    let mut last = (SPAWN.0, SPAWN.2);
    let mut chat_limit = RateLimit::new(5, Duration::from_secs(3));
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
            event = events.recv() => match event {
                Ok(Event::Join(p)) if p.uuid != me.uuid => {
                    c.send(0x44, &player_info_body(std::slice::from_ref(&p))).await?;
                }
                Ok(Event::Leave(uuid)) if uuid != me.uuid => {
                    let mut w = Writer::new();
                    w.var_i32(1).bytes(&uuid);
                    c.send(0x43, &w.into_inner()).await?;
                }
                Ok(Event::Chat(line)) => system_chat(c, &line).await?,
                Ok(_) => {}
                Err(RecvError::Lagged(n)) => warn!(player = %me.name, missed = n, "event queue overflowed"),
                Err(RecvError::Closed) => return Ok(()),
            },
            packet = c.read_packet() => {
                let (id, body) = packet?;
                match id {
                    0x1b => {
                        let got = Reader::new(&body).i64().map_err(|e| wire(&e))?;
                        if pending.is_some_and(|(sent, _)| sent == got) {
                            pending = None;
                        }
                    }
                    0x1d | 0x1e => {
                        let mut r = Reader::new(&body);
                        let (x, y, z) = (
                            r.f64().map_err(|e| wire(&e))?,
                            r.f64().map_err(|e| wire(&e))?,
                            r.f64().map_err(|e| wire(&e))?,
                        );
                        let Some((x, _, z)) = sane_position(x, y, z) else {
                            return Err(invalid("non-finite or out-of-range position"));
                        };
                        if too_fast(last, (x, z)) {
                            return kick(c, "Moved too quickly").await;
                        }
                        last = (x, z);
                        let now = (chunk_of(x), chunk_of(z));
                        if now != center {
                            center = now;
                            let mut w = Writer::new();
                            w.var_i32(center.0).var_i32(center.1);
                            c.send(0x5c, &w.into_inner()).await?;
                            let delta = stream.move_to(center);
                            send_chunks(c, shared, &delta, &mut scratch).await?;
                        }
                    }
                    0x08 => {
                        let msg = Reader::new(&body).string(MAX_CHAT_CHARS).map_err(|e| wire(&e))?;
                        if !valid_chat(msg) {
                            return kick(c, "Illegal characters in chat").await;
                        }
                        if chat_limit.allow(Instant::now()) {
                            info!(player = %me.name, "chat: {msg}");
                            shared.broadcast_chat(&format!("<{}> {msg}", me.name));
                        } else {
                            system_chat(c, "You are sending messages too quickly.").await?;
                        }
                    }
                    0x06 | 0x07 => system_chat(c, "Commands are not implemented yet.").await?,
                    _ => debug!(id, "ignored serverbound play packet"),
                }
            }
        }
    }
}

/// Number of entity ids handed out so far (for diagnostics).
#[must_use]
pub fn entities_assigned(shared: &Shared) -> usize {
    shared.next_entity.load(Ordering::Relaxed) - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_of_floors_negatives() {
        assert_eq!((chunk_of(0.5), chunk_of(15.9), chunk_of(16.0)), (0, 0, 1));
        assert_eq!((chunk_of(-0.1), chunk_of(-16.0), chunk_of(-16.1)), (-1, -1, -2));
    }

    #[test]
    fn first_move_loads_a_full_square_nearest_first() {
        let mut s = Streamer::new(2);
        let Delta { load, unload } = s.move_to((0, 0));
        assert_eq!(load.len(), 25);
        assert_eq!(unload, Vec::<ChunkPos>::new());
        assert_eq!(load[0], (0, 0));
        assert_eq!(s.len(), 25);
    }

    #[test]
    fn stepping_one_chunk_loads_and_unloads_one_row() {
        let mut s = Streamer::new(2);
        s.move_to((0, 0));
        let Delta { load, unload } = s.move_to((1, 0));
        assert_eq!(load.len(), 5);
        assert!(load.iter().all(|&(x, _)| x == 3));
        assert_eq!(unload.len(), 5);
        assert!(unload.iter().all(|&(x, _)| x == -2));
        assert_eq!(s.len(), 25);
        assert_eq!(s.move_to((1, 0)), Delta::default());
    }

    #[test]
    fn a_far_jump_replaces_everything() {
        let mut s = Streamer::new(1);
        s.move_to((0, 0));
        let Delta { load, unload } = s.move_to((100, 100));
        assert_eq!((load.len(), unload.len(), s.len()), (9, 9, 9));
    }

    #[test]
    fn rate_limit_is_a_sliding_window() {
        let t0 = Instant::now();
        let mut r = RateLimit::new(2, Duration::from_secs(3));
        assert!(r.allow(t0));
        assert!(r.allow(t0 + Duration::from_secs(1)));
        assert!(!r.allow(t0 + Duration::from_secs(2)));
        assert!(r.allow(t0 + Duration::from_secs(4)));
    }

    #[test]
    fn chat_validation() {
        assert!(valid_chat("hello 你好 😀"));
        assert!(!valid_chat("   "));
        assert!(!valid_chat("bad\u{7}bell"));
        assert!(!valid_chat("\u{a7}ccolored"));
        assert!(!valid_chat(&"a".repeat(257)));
    }

    #[test]
    fn position_sanity_and_speed() {
        assert!(sane_position(1.0, -60.0, 2.0).is_some());
        assert!(sane_position(f64::NAN, 0.0, 0.0).is_none());
        assert!(sane_position(0.0, f64::INFINITY, 0.0).is_none());
        assert!(sane_position(3.1e7, 0.0, 0.0).is_none());
        assert!(!too_fast((0.0, 0.0), (10.0, 10.0)));
        assert!(too_fast((0.0, 0.0), (100.0, 0.0)));
    }

    #[test]
    fn position_packing_matches_vanilla() {
        assert_eq!(pack_position(0, -60, 0), 0xfc4);
        assert_eq!(pack_position(1, 0, 0), 1 << 38);
    }
}
