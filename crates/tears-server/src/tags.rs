//! Tags sent in the configuration phase.
//!
//! The 1.21.11 client resolves tags while parsing its own built-in registry data
//! (enchantments reference item tags, for example) and refuses to join when they are
//! unbound. The tables in `tags_data.rs` are generated from the official 1.21.11 data
//! pack by `tools/gen_tags.js`.
//!
//! Not sent yet: `game_event` and `point_of_interest_type` tags, because their network
//! id order is not available to the generator.

use tears_protocol::wire::Writer;

use crate::tags_data::TAGS;

/// Builds the body of the configuration-phase `update_tags` packet.
///
/// # Panics
///
/// Panics only if a generated registry id does not fit in `i32`.
#[must_use]
pub fn update_tags_body() -> Vec<u8> {
    let mut w = Writer::new();
    w.var_len(TAGS.len());
    for (registry, tags) in TAGS {
        w.string(registry).var_len(tags.len());
        for (name, ids) in *tags {
            w.string(name).var_len(ids.len());
            for &id in *ids {
                w.var_i32(i32::try_from(id).expect("registry ids are small"));
            }
        }
    }
    w.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registries::REGISTRIES;

    fn tag<'a>(registry: &str, name: &str) -> &'a [u32] {
        let (_, tags) = TAGS.iter().find(|(r, _)| *r == registry).expect("registry");
        tags.iter().find(|(n, _)| *n == name).expect("tag").1
    }

    #[test]
    fn dynamic_registry_ids_are_in_range() {
        for (registry, keys) in REGISTRIES {
            let Some((_, tags)) = TAGS.iter().find(|(r, _)| r == registry) else { continue };
            for (name, ids) in *tags {
                assert!(ids.iter().all(|&i| (i as usize) < keys.len()), "{registry} {name}");
            }
        }
    }

    #[test]
    fn covers_every_tag_the_client_reported_unbound() {
        for name in ["pause_screen_additions", "quick_actions"] {
            tag("minecraft:dialog", &format!("minecraft:{name}"));
        }
        for name in ["armor", "boots", "bow", "crossbow", "damage", "mining", "riptide"] {
            tag("minecraft:enchantment", &format!("minecraft:exclusive_set/{name}"));
        }
        for name in ["in_end", "in_nether", "in_overworld"] {
            tag("minecraft:timeline", &format!("minecraft:{name}"));
        }
    }

    #[test]
    fn overworld_timelines_include_the_universal_tag_members() {
        let (_, keys) = REGISTRIES.iter().find(|(r, _)| *r == "minecraft:timeline").unwrap();
        let ids = tag("minecraft:timeline", "minecraft:in_overworld");
        let names: Vec<&str> = ids.iter().map(|&i| keys[i as usize]).collect();
        assert!(names.contains(&"minecraft:day") && names.contains(&"minecraft:moon"), "{names:?}");
        assert!(names.len() > 3, "#universal should be expanded: {names:?}");
    }

    #[test]
    fn packet_body_is_reasonably_small() {
        let body = update_tags_body();
        assert!(body.len() < 100_000, "{}", body.len());
    }
}
