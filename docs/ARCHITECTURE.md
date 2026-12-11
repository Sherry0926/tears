# Architecture

## Scope of the first milestone

Tears uses version-gated Java protocol adapters for version 1.21.11 and above. The current tree is an M1 prototype: bounded wire primitives, a `tokio` connection state machine (handshake, status, offline login, configuration, flat-world play) and tick-budget reporting. A shared in-memory world stores only edited chunks on top of a flat default. It is checked with bot clients only.

## Runtime boundaries

World state is owned by the game thread. Network tasks decode bounded packet frames and submit immutable intents. Disk, compression and generation jobs use a bounded worker queue and return results to the game thread. No worker mutates world state directly.

## Bukkit compatibility plan

Existing Bukkit plugins are JVM JARs. Tears will run a separate Java bridge with a versioned RPC boundary to this Rust core.

1. Read `plugin.yml`; resolve dependency order; run `onLoad`, `onEnable`, and `onDisable`.
2. Implement plugin manager, events, commands, scheduler, permissions and configuration APIs.
3. Add player, world, entity and inventory facades backed by batched bridge calls.
4. Test selected open-source Bukkit plugins and publish a compatibility matrix.

Plugins relying on `net.minecraft.server`, `org.bukkit.craftbukkit`, reflection against server internals, or Paper-only APIs remain unsupported until explicit adapters exist.

## Performance rules

- All untrusted frame sizes have strict limits before allocation.
- Background work is bounded; overload is observable instead of an OOM failure.
- Each tick reports its time budget; profiling will track p50/p95/p99 tick duration and queue depth.
- Optimisations require a benchmark or regression test.
