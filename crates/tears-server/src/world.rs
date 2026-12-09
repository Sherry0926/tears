//! A fixed flat world, encoded once and shared by every connection.

use tears_protocol::wire::Writer;

use crate::registries::REGISTRIES;

/// Lowest block Y of the overworld.
pub const MIN_Y: i32 = -64;
/// Number of 16-block sections in a 384-high overworld.
pub const SECTIONS: usize = 24;
/// Light sections include one padding section above and below.
const LIGHT_SECTIONS: usize = SECTIONS + 2;

/// Default block state ids for 1.21.11.
const AIR: i32 = 0;
const BEDROCK: i32 = 85;
const DIRT: i32 = 10;
const GRASS_BLOCK: i32 = 9;

/// Y of the top grass layer in the flat world.
pub const SURFACE_Y: i32 = MIN_Y + 3;

/// Index of `minecraft:plains` in the biome registry.
fn plains_id() -> i32 {
    let (_, biomes) = REGISTRIES
        .iter()
        .find(|(id, _)| *id == "minecraft:worldgen/biome")
        .expect("biome registry");
    let index = biomes.iter().position(|k| *k == "minecraft:plains").expect("plains biome");
    i32::try_from(index).expect("small index")
}

/// Writes a single-valued paletted container (no data array in 1.21.5+).
fn single_valued(w: &mut Writer, value: i32) {
    w.u8(0).var_i32(value);
}

/// Encodes the section data for one flat-world chunk column.
fn chunk_sections() -> Vec<u8> {
    let plains = plains_id();
    let mut w = Writer::new();
    for section in 0..SECTIONS {
        if section == 0 {
            // Four solid layers: bedrock, dirt, dirt, grass; 4096 entries at 4 bits each.
            w.i16(16 * 16 * 4);
            w.u8(4).var_i32(4).var_i32(AIR).var_i32(BEDROCK).var_i32(DIRT).var_i32(GRASS_BLOCK);
            for layer in 0..16 {
                let index: u64 = match layer {
                    0 => 1,
                    1 | 2 => 2,
                    3 => 3,
                    _ => 0,
                };
                // One layer is 256 entries = 16 longs of 16 nibbles each.
                let long = index * 0x1111_1111_1111_1111;
                for _ in 0..16 {
                    w.i64(i64::from_be_bytes(long.to_be_bytes()));
                }
            }
        } else {
            w.i16(0);
            single_valued(&mut w, 0);
        }
        single_valued(&mut w, plains);
    }
    w.into_inner()
}

/// Builds the chunk-data body shared by every chunk (everything after x and z).
///
/// # Panics
///
/// Panics only if the built-in registry table lacks `minecraft:plains`.
#[must_use]
pub fn chunk_body() -> Vec<u8> {
    let mut w = Writer::new();
    w.var_i32(0); // no heightmaps
    let data = chunk_sections();
    w.var_len(data.len()).bytes(&data);
    w.var_i32(0); // no block entities
    let all: u64 = (1 << LIGHT_SECTIONS) - 1;
    w.var_i32(1).i64(i64::try_from(all).expect("fits")); // sky light mask
    w.var_i32(0); // block light mask
    w.var_i32(0); // empty sky light mask
    w.var_i32(1).i64(i64::try_from(all).expect("fits")); // empty block light mask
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

    #[test]
    fn section_zero_decodes_to_expected_layers() {
        let data = chunk_sections();
        let mut r = Reader::new(&data);
        assert_eq!(i16::from_be_bytes([r.u8().unwrap(), r.u8().unwrap()]), 1024);
        assert_eq!(r.u8().unwrap(), 4);
        assert_eq!(r.var_i32().unwrap(), 4);
        let palette: Vec<i32> = (0..4).map(|_| r.var_i32().unwrap()).collect();
        assert_eq!(palette, [AIR, BEDROCK, DIRT, GRASS_BLOCK]);
        let mut blocks = Vec::new();
        for _ in 0..256 {
            let long = u64::from_be_bytes(r.i64().unwrap().to_be_bytes());
            for n in 0..16 {
                blocks.push(usize::try_from((long >> (4 * n)) & 0xf).unwrap());
            }
        }
        let at = |y: usize| palette[blocks[(y * 16 + 5) * 16 + 7]];
        assert_eq!((at(0), at(1), at(2), at(3), at(4)), (BEDROCK, DIRT, DIRT, GRASS_BLOCK, AIR));
    }

    #[test]
    fn body_is_stable_and_bounded() {
        let body = chunk_body();
        assert!(body.len() < 70_000, "{}", body.len());
        assert_eq!(body, chunk_body());
    }
}
