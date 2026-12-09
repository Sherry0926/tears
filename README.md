# tears

Tears is an in-progress, high-performance **Rust** server core for Minecraft: Java Edition **1.21.11 and above**, with a planned Java Bukkit compatibility bridge.

> Status: **M1 prototype**. Tears accepts connections, answers server-list pings, logs players in (offline mode) and sends them into a fixed flat world. This is verified only with the `mineflayer` bot library, **not with the official Minecraft client**. There is no plugin support, no world saving, no gameplay and no performance claim yet.

### What M1 does and does not do

| Works (tested with bots) | Not yet |
| --- | --- |
| Handshake, status ping, offline-mode login for protocol 774 (1.21.11) | Online-mode authentication, encryption, compression |
| Configuration phase with keys-only registries (client uses its built-in `minecraft:core` pack) | Tags, real registry data, chat, commands |
| Flat world chunks (bedrock/dirt/dirt/grass), keep-alive | Movement handling, blocks, entities, other players |
| Packet size, string length, connection and player caps | Bukkit bridge, benchmarks, persistence |

Known caveat: `mineflayer` cannot read keys-only registries, so the bot test (`tests/bots/join.js`) supplies the overworld dimension height locally. The server's own output is unaffected by that shim.

The Rust core will own networking, protocol validation, world simulation, storage and observability. Bukkit plugins are JVM JARs, so they will run through a Java bridge rather than pretending that native Rust can execute them directly.

See [the architecture document](docs/ARCHITECTURE.md) for the compatibility roadmap and performance rules.
See the [product specification](docs/PRODUCT_SPEC.md) for the multi-threaded scheduling design, version policy, security model, configuration surface, and plugin contract.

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
node join.js 25599                   # with the server running on that port
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
