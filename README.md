# tears

Tears is an in-progress, high-performance **Rust** server core for Minecraft: Java Edition **1.21.11 and above**, with a planned Java Bukkit compatibility bridge.

> Status: **M1 prototype**. Tears accepts connections, answers server-list pings, logs players in (offline mode) and sends them into a fixed flat world. This is verified only with the `mineflayer` bot library, **not with the official Minecraft client**. There is no plugin support, no world saving, no gameplay and no performance claim yet.

### What works and what does not

| Works (tested with bots; a real 1.21.11 client joins) | Not yet |
| --- | --- |
| Handshake, status ping, offline-mode login for protocol 774 (1.21.11) | Online-mode authentication, encryption |
| Packet compression (threshold 256) with decompression-bomb limits | Real registry data, `game_event` / POI tags |
| Configuration with keys-only registries and generated 1.21.11 tags (`tools/gen_tags.js`) | Commands, signed chat |
| Flat world; chunks stream in and out as you move | Saving the world to disk, terrain generation |
| Creative-mode block breaking and placing (736 full-cube blocks), broadcast to other players, with reach, rate and loaded-chunk checks | Survival mode, block entities, lighting updates, multi-block placement (doors, beds) |
| Player list, chat with a rate limit, join/leave updates | Seeing other players in the world (entities), gameplay |
| Movement validation (finite, in bounds, max 64 blocks per packet) | Real anti-cheat, physics |
| Packet size, string length, connection and player caps | Bukkit bridge, benchmarks, persistence |

There is no performance claim yet. Chunk packets are compressed per player; caching or
sharing that work is a planned optimization, to be measured before it is claimed.

Known caveats:

- Edits live in memory only and are lost on restart. Only chunks that were edited are stored
  (capped at 4096); untouched chunks share one pre-encoded copy.
- Lighting is not recalculated after edits, and placement does not check for players standing
  in the target block.
- `mineflayer` cannot read keys-only registries, so the bot tests supply the overworld
  dimension height locally. The server's own output is unaffected.
- NBT text (chat) is written as Java's modified UTF-8. The bot library decodes it as plain
  UTF-8, so emoji look garbled to bots; this is checked by a unit test, not by the bots.

## Development

Install Rust 1.85 or newer, then run:

```powershell
cargo test --workspace
cargo run -p tears-server            # listens on 0.0.0.0:25565
cargo run -p tears-server -- 127.0.0.1:25599
```

Bot join test (needs Node.js):

```powershell
cd tests/bots
npm install
node join.js 25599                   # join, blocks, status ping
node play.js 25599                   # player list, chat, movement, chunk streaming
node blocks.js 25599                 # break/place, late-joiner chunk encoding, refused edits
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
