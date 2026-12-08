# tears

Tears is an in-progress, high-performance **Rust** server core for Minecraft: Java and Bedrock Edition **1.21.11 and above**, with a planned Java Bukkit compatibility bridge.

> Status: foundation stage. This repository does not yet run a playable Minecraft server or claim universal Bukkit-plugin compatibility.

The Rust core will own networking, protocol validation, world simulation, storage and observability. Bukkit plugins are JVM JARs, so they will run through a Java bridge rather than pretending that native Rust can execute them directly.

See [the architecture document](docs/ARCHITECTURE.md) for the compatibility roadmap and performance rules.
See the [product specification](docs/PRODUCT_SPEC.md) for the multi-threaded region ownership scheduler, version policy, security model, configuration surface, and plugin contract.

## Development

Install Rust 1.85 or newer, then run:

```powershell
cargo test --workspace
cargo run -p tears-server
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
