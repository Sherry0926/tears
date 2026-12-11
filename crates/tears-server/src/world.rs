//! The world: an untouched flat default plus sparse per-chunk edits, and chunk encoding.
//!
//! Chunks nobody has modified are not stored; they share one pre-encoded body. The first
//! edit copies the flat chunk into `edited`, and its encoding is cached until the next edit.

use std::collections::HashMap;
use std::sync::Arc;

use tears_protocol::wire::Writer;

use crate::blocks_data::{AIR_STATES, MAX_STATE};
use crate::registries::REGISTRIES;

/// Lowest block Y of the overworld.
pub const MIN_Y: i32 = -64;
/// Highest block Y of the overworld.
pub const MAX_Y: i32 = 319;
/// Number of 16-block sections in a 384-high overworld.
pub const SECTIONS: usize = 24;
/// Light sections include one padding section above and below.
const LIGHT_SECTIONS: usize = SECTIONS + 2;
/// Blocks per section.
const SECTION_VOLUME: usize = 16 * 16 * 16;
/// Bits per entry of the direct (global) palette: `ceil(log2(MAX_STATE + 1))`.
const DIRECT_BITS: u32 = 15;
/// Most chunks that may hold edits; further edits in new chunks are refused.
pub const MAX_EDITED_CHUNKS: usize = 4096;

/// Block state ids for 1.21.11.
pub const AIR: u16 = 0;
const BEDROCK: u16 = 85;
const DIRT: u16 = 10;
const GRASS_BLOCK: u16 = 9;

/// Y of the top grass layer in the flat world.
pub const SURFACE_Y: i32 = MIN_Y + 3;

/// The block state at height `y` in the untouched flat world.
#[must_use]
pub fn flat_state(y: i32) -> u16 {
    match y - MIN_Y {
        0 => BEDROCK,
        1 | 2 => DIRT,
        3 => GRASS_BLOCK,
        _ => AIR,
    }
}

/// Whether `state` is one of the air blocks.
#[must_use]
pub fn is_air(state: u16) -> bool {
    AIR_STATES.contains(&u32::from(state))
}

/// Chunk coordinate containing block coordinate `v`.
#[must_use]
pub fn chunk_coord(v: i32) -> i32 {
    v >> 4
}

/// Index of a block inside its section.
fn index_in_section(x: i32, y: i32, z: i32) -> usize {
    // `& 15` on a two's-complement value is the floor modulus, also for negatives,
    // so the result is always in 0..16 and the conversion cannot fail.
    let low = |v: i32| usize::try_from(v & 15).unwrap_or_default();
    (low(y) * 16 + low(z)) * 16 + low(x)
}

/// Section index of a height already checked to be inside the world.
fn section_of(y: i32) -> usize {
    usize::try_from((y - MIN_Y) >> 4).unwrap_or_default()
}

#[derive(Debug, Clone)]
enum Section {
    Uniform(u16),
    Blocks(Box<[u16; SECTION_VOLUME]>),
}

impl Section {
    fn get(&self, index: usize) -> u16 {
        match self {
            Self::Uniform(v) => *v,
            Self::Blocks(b) => b[index],
        }
    }

    fn set(&mut self, index: usize, state: u16) {
        match self {
            Self::Uniform(v) if *v == state => {}
            Self::Uniform(v) => {
                let mut blocks = Box::new([*v; SECTION_VOLUME]);
                blocks[index] = state;
                *self = Self::Blocks(blocks);
            }
            Self::Blocks(b) => b[index] = state,
        }
    }
}

#[derive(Debug, Clone)]
struct Chunk {
    sections: Vec<Section>,
    /// Encoded head, valid until the next edit.
    encoded: Option<Arc<[u8]>>,
}

impl Chunk {
    fn flat() -> Self {
        let mut sections = vec![Section::Uniform(AIR); SECTIONS];
        let mut bottom = Box::new([AIR; SECTION_VOLUME]);
        for (i, slot) in bottom.iter_mut().enumerate() {
            let layer = i32::try_from(i / 256).expect("0..16");
            *slot = flat_state(MIN_Y + layer);
        }
        sections[0] = Section::Blocks(bottom);
        Self { sections, encoded: None }
    }
}

/// Outcome of [`World::set`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetResult {
    /// The block changed.
    Changed,
    /// The block already had that state.
    Unchanged,
    /// The edit is outside the world, names an unknown state, or the edit budget is spent.
    Rejected,
}

/// All block data.
#[derive(Debug)]
pub struct World {
    edited: HashMap<(i32, i32), Chunk>,
    flat_head: Arc<[u8]>,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// Creates a flat world.
    #[must_use]
    pub fn new() -> Self {
        Self { edited: HashMap::new(), flat_head: encode_head(&Chunk::flat().sections).into() }
    }

    /// Block state at a position, or `None` above or below the world.
    #[must_use]
    pub fn get(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        if !(MIN_Y..=MAX_Y).contains(&y) {
            return None;
        }
        Some(match self.edited.get(&(chunk_coord(x), chunk_coord(z))) {
            Some(chunk) => chunk.sections[section_of(y)].get(index_in_section(x, y, z)),
            None => flat_state(y),
        })
    }

    /// Sets a block.
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: u16) -> SetResult {
        if !(MIN_Y..=MAX_Y).contains(&y) || u32::from(state) > MAX_STATE {
            return SetResult::Rejected;
        }
        if self.get(x, y, z) == Some(state) {
            return SetResult::Unchanged;
        }
        let key = (chunk_coord(x), chunk_coord(z));
        if !self.edited.contains_key(&key) && self.edited.len() >= MAX_EDITED_CHUNKS {
            return SetResult::Rejected;
        }
        let chunk = self.edited.entry(key).or_insert_with(Chunk::flat);
        chunk.sections[section_of(y)].set(index_in_section(x, y, z), state);
        chunk.encoded = None;
        SetResult::Changed
    }

    /// The encoded block data of a chunk (everything before the light data).
    ///
    /// Untouched chunks all return the same shared allocation.
    pub fn chunk_head(&mut self, cx: i32, cz: i32) -> Arc<[u8]> {
        match self.edited.get_mut(&(cx, cz)) {
            None => Arc::clone(&self.flat_head),
            Some(chunk) => {
                let sections = &chunk.sections;
                Arc::clone(chunk.encoded.get_or_insert_with(|| encode_head(sections).into()))
            }
        }
    }

    /// Number of chunks holding edits.
    #[must_use]
    pub fn edited_chunks(&self) -> usize {
        self.edited.len()
    }
}

/// Index of `minecraft:plains` in the biome registry.
fn plains_id() -> i32 {
    let (_, biomes) = REGISTRIES
        .iter()
        .find(|(id, _)| *id == "minecraft:worldgen/biome")
        .expect("biome registry");
    let index = biomes.iter().position(|k| *k == "minecraft:plains").expect("plains biome");
    i32::try_from(index).expect("small index")
}

/// Writes `entries` packed `bits` per value, never spanning two longs (1.21.5+ format).
fn write_packed(w: &mut Writer, bits: u32, entry: impl Fn(usize) -> u64) {
    let per_long = (64 / bits) as usize;
    for first in (0..SECTION_VOLUME).step_by(per_long) {
        let mut long = 0_u64;
        for i in 0..per_long.min(SECTION_VOLUME - first) {
            long |= entry(first + i) << (u32::try_from(i).unwrap_or_default() * bits);
        }
        w.i64(i64::from_be_bytes(long.to_be_bytes()));
    }
}

fn encode_section(w: &mut Writer, section: &Section, plains: i32) {
    match section {
        Section::Uniform(v) => {
            w.i16(if is_air(*v) { 0 } else { 4096 });
            w.u8(0).var_i32(i32::from(*v));
        }
        Section::Blocks(blocks) => {
            let non_air = blocks.iter().filter(|&&v| !is_air(v)).count();
            w.i16(i16::try_from(non_air).expect("at most 4096"));
            let mut palette: Vec<u16> = Vec::new();
            let mut slot_of: HashMap<u16, u64> = HashMap::new();
            for &v in blocks.iter() {
                slot_of.entry(v).or_insert_with(|| {
                    palette.push(v);
                    (palette.len() - 1) as u64
                });
            }
            if palette.len() == 1 {
                w.u8(0).var_i32(i32::from(palette[0]));
            } else if palette.len() <= 256 {
                let bits = palette.len().next_power_of_two().trailing_zeros().max(4);
                w.u8(u8::try_from(bits).expect("4..=8")).var_len(palette.len());
                for &v in &palette {
                    w.var_i32(i32::from(v));
                }
                write_packed(w, bits, |i| slot_of[&blocks[i]]);
            } else {
                w.u8(u8::try_from(DIRECT_BITS).expect("15"));
                write_packed(w, DIRECT_BITS, |i| u64::from(blocks[i]));
            }
        }
    }
    w.u8(0).var_i32(plains); // biomes: single value
}

/// Heightmaps (none), section data and block entities (none).
fn encode_head(sections: &[Section]) -> Vec<u8> {
    let plains = plains_id();
    let mut data = Writer::new();
    for section in sections {
        encode_section(&mut data, section, plains);
    }
    let data = data.into_inner();
    let mut w = Writer::new();
    w.var_i32(0); // no heightmaps
    w.var_len(data.len()).bytes(&data);
    w.var_i32(0); // no block entities
    w.into_inner()
}

/// The light data that follows the block data of every chunk packet.
///
/// Everything is fully sky-lit and there is no block light; edits do not update lighting.
///
/// # Panics
///
/// Never in practice: the light section count fits the mask.
#[must_use]
pub fn light_tail() -> Vec<u8> {
    let all: u64 = (1 << LIGHT_SECTIONS) - 1;
    let all = i64::try_from(all).expect("26 bits");
    let mut w = Writer::new();
    w.var_i32(1).i64(all); // sky light mask
    w.var_i32(0); // block light mask
    w.var_i32(0); // empty sky light mask
    w.var_i32(1).i64(all); // empty block light mask
    w.var_len(LIGHT_SECTIONS);
    for _ in 0..LIGHT_SECTIONS {
        w.var_i32(2048).bytes(&[0xff; 2048]);
    }
    w.var_i32(0); // block light arrays
    w.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tears_protocol::wire::Reader;

    /// Decodes an encoded head back into 24 sections of 4096 states, plus bits used per section.
    fn decode(head: &[u8]) -> (Vec<Vec<u16>>, Vec<u8>) {
        let mut r = Reader::new(head);
        assert_eq!(r.var_i32().unwrap(), 0);
        let len = usize::try_from(r.var_i32().unwrap()).unwrap();
        assert_eq!(r.remaining(), len + 1, "data then one byte for no block entities");
        let (mut sections, mut bits_used) = (Vec::new(), Vec::new());
        for _ in 0..SECTIONS {
            let count = i16::from_be_bytes([r.u8().unwrap(), r.u8().unwrap()]);
            let bits = r.u8().unwrap();
            bits_used.push(bits);
            let blocks: Vec<u16> = if bits == 0 {
                vec![u16::try_from(r.var_i32().unwrap()).unwrap(); SECTION_VOLUME]
            } else {
                let palette: Option<Vec<u16>> = (bits <= 8).then(|| {
                    let n = r.var_i32().unwrap();
                    (0..n).map(|_| u16::try_from(r.var_i32().unwrap()).unwrap()).collect()
                });
                let per_long = 64 / usize::from(bits);
                let mut out = Vec::new();
                for _ in 0..SECTION_VOLUME.div_ceil(per_long) {
                    let long = u64::from_be_bytes(r.i64().unwrap().to_be_bytes());
                    for i in 0..per_long {
                        let v = (long >> (i * usize::from(bits))) & ((1 << bits) - 1);
                        out.push(match &palette {
                            Some(p) => p[usize::try_from(v).unwrap()],
                            None => u16::try_from(v).unwrap(),
                        });
                    }
                }
                out.truncate(SECTION_VOLUME);
                out
            };
            let non_air = i16::try_from(blocks.iter().filter(|&&v| !is_air(v)).count()).unwrap();
            assert_eq!(count, non_air, "block_count");
            assert_eq!(r.u8().unwrap(), 0, "biome container is single-valued");
            r.var_i32().unwrap();
            sections.push(blocks);
        }
        (sections, bits_used)
    }

    fn assert_matches(world: &mut World, cx: i32, cz: i32) -> Vec<u8> {
        let head = world.chunk_head(cx, cz);
        let (sections, bits) = decode(&head);
        for (s, blocks) in sections.iter().enumerate() {
            for (i, &state) in blocks.iter().enumerate() {
                let y = MIN_Y + i32::try_from(s * 16 + i / 256).unwrap();
                let (lz, lx) = ((i / 16) % 16, i % 16);
                let (x, z) =
                    (cx * 16 + i32::try_from(lx).unwrap(), cz * 16 + i32::try_from(lz).unwrap());
                assert_eq!(Some(state), world.get(x, y, z), "{x},{y},{z}");
            }
        }
        bits
    }

    #[test]
    fn flat_world_layers() {
        let w = World::new();
        let layers: Vec<_> = (-65..=-59).map(|y| w.get(0, y, 0)).collect();
        assert_eq!(
            layers,
            [None, Some(BEDROCK), Some(DIRT), Some(DIRT), Some(GRASS_BLOCK), Some(AIR), Some(AIR)]
        );
        assert_eq!(w.get(0, 320, 0), None);
    }

    #[test]
    fn untouched_chunks_share_one_allocation_and_decode_as_flat() {
        let mut w = World::new();
        let (a, b) = (w.chunk_head(0, 0), w.chunk_head(-7, 12));
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(w.edited_chunks(), 0);
        let bits = assert_matches(&mut w, 0, 0);
        assert_eq!(bits[0], 4, "bedrock, dirt, grass, air need a 4-bit palette");
        assert!(bits[1..].iter().all(|&b| b == 0));
    }

    #[test]
    fn edits_work_across_negative_coordinates_and_invalidate_the_cache() {
        let mut w = World::new();
        assert_eq!(w.set(-1, -60, -17, 1), SetResult::Changed);
        assert_eq!(w.get(-1, -60, -17), Some(1));
        assert_eq!(w.get(0, -60, -17), Some(AIR));
        assert_eq!(w.set(-1, -60, -17, 1), SetResult::Unchanged);
        let before = w.chunk_head(-1, -2);
        assert!(Arc::ptr_eq(&before, &w.chunk_head(-1, -2)), "cached between edits");
        assert!(!Arc::ptr_eq(&before, &w.chunk_head(0, 0)));
        w.set(-1, -59, -17, 1);
        assert!(!Arc::ptr_eq(&before, &w.chunk_head(-1, -2)), "edit invalidates the cache");
        assert_matches(&mut w, -1, -2);
        assert_eq!(w.edited_chunks(), 1);
    }

    #[test]
    fn palette_width_grows_with_distinct_states() {
        let mut w = World::new();
        // Section 1 starts uniform air; 16 distinct states plus air need 5 bits.
        for i in 0..16 {
            w.set(i, -48, 0, u16::try_from(i + 1).unwrap());
        }
        assert_eq!(assert_matches(&mut w, 0, 0)[1], 5);
        // 300 distinct states exceed an 8-bit palette: direct, 15 bits.
        for i in 0..300_u16 {
            let (x, z) = (i32::from(i % 16), i32::from(i / 16));
            w.set(x, -47, z, i + 1);
        }
        assert_eq!(assert_matches(&mut w, 0, 0)[1], 15);
    }

    #[test]
    fn single_non_air_state_section_is_single_valued() {
        let mut w = World::new();
        for x in 0..16 {
            for y in -48..-32 {
                for z in 0..16 {
                    w.set(x, y, z, 1);
                }
            }
        }
        let bits = assert_matches(&mut w, 0, 0);
        assert_eq!(bits[1], 0);
    }

    #[test]
    fn rejects_out_of_range_edits_and_bounds_the_edit_budget() {
        let mut w = World::new();
        assert_eq!(w.set(0, 320, 0, 1), SetResult::Rejected);
        assert_eq!(w.set(0, -65, 0, 1), SetResult::Rejected);
        assert_eq!(w.set(0, 0, 0, u16::MAX), SetResult::Rejected);
        for i in 0..i32::try_from(MAX_EDITED_CHUNKS).unwrap() {
            assert_eq!(w.set(i * 16, 0, 0, 1), SetResult::Changed);
        }
        assert_eq!(w.set(-16, 0, 0, 1), SetResult::Rejected, "budget spent");
        assert_eq!(w.set(0, 1, 0, 1), SetResult::Changed, "existing chunks stay editable");
    }

    #[test]
    fn light_tail_is_stable() {
        assert_eq!(light_tail(), light_tail());
        assert!(light_tail().len() > 50_000);
    }
}
