//! Creative-mode block interaction: breaking, placing and the hotbar that decides what to place.
//!
//! Everything here is synchronous and independent of the network, so it can be unit tested.
//! The server is authoritative: every edit is checked for rate, reach, loaded chunk and world
//! bounds, and the caller always tells the client the real block state afterwards.

use std::time::Duration;

use tears_protocol::wire::{Reader, WireError};
use tokio::time::Instant;

use crate::blocks_data::PLACEABLE;
use crate::play::{RateLimit, Streamer};
use crate::state::{Player, Shared};
use crate::world::{AIR, MAX_Y, MIN_Y, SetResult, chunk_coord, is_air};

/// A block position `(x, y, z)`.
pub type BlockPos = (i32, i32, i32);

/// How far from the player's eyes a block may be, measured to its center.
const REACH: f64 = 7.0;
/// Eye height above the feet.
const EYE_HEIGHT: f64 = 1.62;
/// Most edits a player may attempt per second.
const EDITS_PER_SECOND: usize = 100;

/// Decodes the packed block position used on the wire (26-bit x, 26-bit z, 12-bit y).
#[must_use]
pub fn unpack_position(v: i64) -> BlockPos {
    let narrow = |n: i64| i32::try_from(n).unwrap_or_default();
    (narrow(v >> 38), narrow((v << 52) >> 52), narrow((v << 26) >> 38))
}

/// Encodes a block position for the wire.
#[must_use]
pub fn pack_position(x: i32, y: i32, z: i32) -> i64 {
    let (x, y, z) = (i64::from(x) & 0x3ff_ffff, i64::from(y) & 0xfff, i64::from(z) & 0x3ff_ffff);
    (x << 38) | (z << 12) | y
}

/// The block next to a face (0 down, 1 up, 2 north, 3 south, 4 west, 5 east).
#[must_use]
pub fn face_offset(face: i32) -> Option<BlockPos> {
    Some(match face {
        0 => (0, -1, 0),
        1 => (0, 1, 0),
        2 => (0, 0, -1),
        3 => (0, 0, 1),
        4 => (-1, 0, 0),
        5 => (1, 0, 0),
        _ => return None,
    })
}

/// Whether a block is close enough to a player standing at `feet` to be edited.
#[must_use]
pub fn within_reach(feet: (f64, f64, f64), block: BlockPos) -> bool {
    let dx = f64::from(block.0) + 0.5 - feet.0;
    let dy = f64::from(block.1) + 0.5 - (feet.1 + EYE_HEIGHT);
    let dz = f64::from(block.2) + 0.5 - feet.2;
    dx * dx + dy * dy + dz * dz <= REACH * REACH
}

/// The block state that placing `item` produces, if creative placement supports it.
#[must_use]
pub fn placeable_state(item: u32) -> Option<u16> {
    let i = PLACEABLE.binary_search_by_key(&item, |&(id, _)| id).ok()?;
    u16::try_from(PLACEABLE[i].1).ok()
}

/// Per-player hotbar and edit budget.
#[derive(Debug)]
pub struct Interaction {
    hotbar: [Option<u32>; 9],
    held: usize,
    limit: RateLimit,
}

impl Default for Interaction {
    fn default() -> Self {
        Self::new()
    }
}

impl Interaction {
    /// An empty hotbar with slot 0 selected.
    #[must_use]
    pub fn new() -> Self {
        Self {
            hotbar: [None; 9],
            held: 0,
            limit: RateLimit::new(EDITS_PER_SECOND, Duration::from_secs(1)),
        }
    }

    /// Selects a hotbar slot. Returns false for a slot outside 0..=8.
    pub fn select(&mut self, slot: i16) -> bool {
        match usize::try_from(slot) {
            Ok(s) if s < 9 => {
                self.held = s;
                true
            }
            _ => false,
        }
    }

    /// Handles a `set_creative_slot` body: remembers hotbar contents (slots 36..=44).
    ///
    /// # Errors
    ///
    /// Fails if the packet is truncated or the item id is negative.
    pub fn creative_slot(&mut self, body: &[u8]) -> Result<(), WireError> {
        let mut r = Reader::new(body);
        let slot = r.i16()?;
        let count = r.var_i32()?;
        let item = if count > 0 {
            // Components that follow do not matter for placement and are not parsed.
            Some(u32::try_from(r.var_i32()?).map_err(|_| WireError::BadValue)?)
        } else {
            None
        };
        if let Some(i) =
            usize::try_from(slot).ok().and_then(|s| s.checked_sub(36)).filter(|&i| i < 9)
        {
            self.hotbar[i] = item;
        }
        Ok(())
    }

    /// The item in the selected slot.
    #[must_use]
    pub fn held_item(&self) -> Option<u32> {
        self.hotbar[self.held]
    }
}

/// What an edit needs to know about the player making it.
#[derive(Debug)]
pub struct Ctx<'a> {
    /// Shared server state.
    pub shared: &'a Shared,
    /// The player.
    pub me: &'a Player,
    /// Chunks the player currently holds.
    pub loaded: &'a Streamer,
    /// Where the player's feet are.
    pub pos: (f64, f64, f64),
}

impl Ctx<'_> {
    fn editable(&self, p: BlockPos) -> bool {
        (MIN_Y..=MAX_Y).contains(&p.1)
            && self.loaded.contains((chunk_coord(p.0), chunk_coord(p.2)))
            && within_reach(self.pos, p)
    }

    fn announce(&self, p: BlockPos, state: u16) {
        self.shared.announce_block(self.me.entity, p.0, p.1, p.2, state);
    }
}

/// Breaks the block at `pos` (creative: instantly). Returns the position to resync.
pub fn apply_break(ctx: &Ctx, inter: &mut Interaction, pos: BlockPos, now: Instant) -> BlockPos {
    if inter.limit.allow(now) && ctx.editable(pos) {
        let result = ctx.shared.world().set(pos.0, pos.1, pos.2, AIR);
        if result == SetResult::Changed {
            ctx.announce(pos, AIR);
        }
    }
    pos
}

/// Places the held block against `face` of `clicked`. Returns the position to resync.
///
/// The target must be empty and the clicked block solid; both are checked under one
/// world lock so two players cannot place into the same space.
pub fn apply_place(
    ctx: &Ctx,
    inter: &mut Interaction,
    clicked: BlockPos,
    face: i32,
    now: Instant,
) -> BlockPos {
    let Some(off) = face_offset(face) else { return clicked };
    let target = (clicked.0 + off.0, clicked.1 + off.1, clicked.2 + off.2);
    let Some(state) = inter.held_item().and_then(placeable_state) else { return target };
    if !(inter.limit.allow(now) && ctx.editable(clicked) && ctx.editable(target)) {
        return target;
    }
    let placed = {
        let mut world = ctx.shared.world();
        let solid = world.get(clicked.0, clicked.1, clicked.2).is_some_and(|s| !is_air(s));
        let empty = world.get(target.0, target.1, target.2).is_some_and(is_air);
        solid && empty && world.set(target.0, target.1, target.2, state) == SetResult::Changed
    };
    if placed {
        ctx.announce(target, state);
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use crate::state::Event;
    use std::sync::Arc;

    fn setup() -> (Arc<Shared>, Player, Streamer) {
        let shared = Shared::new(Config::default());
        let me = Player { entity: 7, uuid: [7; 16], name: "me".into() };
        let mut loaded = Streamer::new(2);
        loaded.move_to((0, 0));
        (shared, me, loaded)
    }

    fn hold(inter: &mut Interaction, item: i32) {
        let mut body = 36_i16.to_be_bytes().to_vec();
        body.push(1); // count
        body.push(u8::try_from(item).unwrap()); // item id < 128 is a one-byte VarInt
        body.extend_from_slice(&[0, 0]); // no components
        inter.creative_slot(&body).unwrap();
    }

    #[test]
    fn position_packing_round_trips_including_negatives() {
        for p in [(0, -60, 0), (-1, -64, -1), (33_554_431, 319, -33_554_432), (123, 0, -456)] {
            assert_eq!(unpack_position(pack_position(p.0, p.1, p.2)), p);
        }
        assert_eq!(pack_position(0, -60, 0), 0xfc4);
    }

    #[test]
    fn faces_and_reach() {
        assert_eq!(face_offset(1), Some((0, 1, 0)));
        assert_eq!(face_offset(6), None);
        assert!(within_reach((0.5, -60.0, 0.5), (0, -61, 3)));
        assert!(!within_reach((0.5, -60.0, 0.5), (0, -61, 30)));
        assert!(!within_reach((0.5, -60.0, 0.5), (0, 100, 0)));
    }

    #[test]
    fn stone_is_placeable_and_water_is_not() {
        assert_eq!(placeable_state(1), Some(1)); // stone
        assert_eq!(placeable_state(0), None); // air item
        assert_eq!(placeable_state(u32::MAX), None);
    }

    #[test]
    fn hotbar_tracking() {
        let mut i = Interaction::new();
        assert_eq!(i.held_item(), None);
        hold(&mut i, 1);
        assert_eq!(i.held_item(), Some(1));
        assert!(i.select(3));
        assert_eq!(i.held_item(), None);
        assert!(!i.select(9) && !i.select(-1));
        assert!(i.select(0));
        // An empty stack clears the slot; slots outside the hotbar are ignored.
        let mut clear = 36_i16.to_be_bytes().to_vec();
        clear.push(0);
        i.creative_slot(&clear).unwrap();
        assert_eq!(i.held_item(), None);
        assert!(i.creative_slot(&[0]).is_err(), "truncated");
    }

    #[test]
    fn break_removes_the_block_and_announces_it() {
        let (shared, me, loaded) = setup();
        let mut rx = shared.subscribe();
        let ctx = Ctx { shared: &shared, me: &me, loaded: &loaded, pos: (0.5, -60.0, 0.5) };
        let mut inter = Interaction::new();
        assert_eq!(apply_break(&ctx, &mut inter, (0, -61, 1), Instant::now()), (0, -61, 1));
        assert_eq!(shared.world().get(0, -61, 1), Some(AIR));
        assert!(matches!(rx.try_recv(), Ok(Event::Block { origin: 7, y: -61, state: 0, .. })));
    }

    #[test]
    fn break_out_of_reach_or_unloaded_or_out_of_world_is_refused() {
        let (shared, me, loaded) = setup();
        let ctx = Ctx { shared: &shared, me: &me, loaded: &loaded, pos: (0.5, -60.0, 0.5) };
        let mut inter = Interaction::new();
        // Out of reach, in an unloaded chunk, and above the world.
        for p in [(0, -61, 40), (100, -61, 0), (0, 400, 0)] {
            apply_break(&ctx, &mut inter, p, Instant::now());
        }
        assert_eq!(shared.world().edited_chunks(), 0, "nothing was edited");
        assert_eq!(shared.world().get(0, -61, 40), Some(9), "still grass");
    }

    #[test]
    fn place_puts_the_held_block_on_the_clicked_face() {
        let (shared, me, loaded) = setup();
        let mut rx = shared.subscribe();
        let ctx = Ctx { shared: &shared, me: &me, loaded: &loaded, pos: (0.5, -60.0, 0.5) };
        let mut inter = Interaction::new();
        hold(&mut inter, 1);
        // Click the top face (1) of the grass block at y=-61.
        let target = apply_place(&ctx, &mut inter, (0, -61, 2), 1, Instant::now());
        assert_eq!(target, (0, -60, 2));
        assert_eq!(shared.world().get(0, -60, 2), Some(1));
        assert!(matches!(rx.try_recv(), Ok(Event::Block { x: 0, y: -60, z: 2, state: 1, .. })));
    }

    #[test]
    fn place_is_refused_into_a_solid_block_against_air_or_with_nothing_held() {
        let (shared, me, loaded) = setup();
        let ctx = Ctx { shared: &shared, me: &me, loaded: &loaded, pos: (0.5, -60.0, 0.5) };
        let mut inter = Interaction::new();
        apply_place(&ctx, &mut inter, (0, -61, 2), 1, Instant::now()); // nothing held
        hold(&mut inter, 1);
        apply_place(&ctx, &mut inter, (0, -61, 2), 0, Instant::now()); // target is dirt
        apply_place(&ctx, &mut inter, (0, -50, 2), 1, Instant::now()); // clicked block is air
        apply_place(&ctx, &mut inter, (0, -61, 2), 9, Instant::now()); // bad face
        assert_eq!(shared.world().edited_chunks(), 0);
    }

    #[test]
    fn edit_rate_is_limited() {
        let mut inter = Interaction::new();
        let now = Instant::now();
        let allowed = (0..150).filter(|_| inter.limit.allow(now)).count();
        assert_eq!(allowed, EDITS_PER_SECOND);
        assert!(inter.limit.allow(now + Duration::from_millis(1100)), "window slides");
    }
}
