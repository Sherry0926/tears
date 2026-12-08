# Product specification

## Release targets

Tears supports Minecraft Java and Bedrock Edition **1.21.11 and above** through
separate, version-gated protocol adapters. A version is only marked supported
after login, play, persistence and vanilla-behaviour conformance tests pass;
preview and snapshot protocols are opt-in experimental builds. Newer versions
are added after validation, rather than being claimed automatically.

## Performance: region ownership scheduler

The core innovation is a **region ownership scheduler**. Instead of one global
tick thread or unrestricted parallel mutation, each active world region has one
owner for the duration of a tick. Independent regions tick concurrently; an
entity crossing a border transfers through a deterministic mailbox at the next
tick boundary. This preserves a reproducible vanilla order within a region
while using all available cores.

- Dynamic region split/merge responds to player density and measured tick cost.
- An adaptive work budget reserves CPU for player simulation before chunk
  generation, compression and disk flushing.
- Cross-region messages are bounded and coalesced; overload lowers view
  distance or defers non-critical work rather than allocating without limit.
- Every release publishes p50/p95/p99 MSPT, queue depth, allocation rate and
  simulation-distance benchmark results against a fixed scenario suite.

The Bukkit bridge presents its required main-thread event ordering. Plugins do
not receive unrestricted concurrent world mutation.

## Compatibility

Java and Bedrock use separate transport and packet codecs but share a
version-neutral simulation API. A capability table selects protocol features;
unsupported packets fail closed with a clear disconnect reason. Vanilla
mechanics are regression-tested with golden tick traces, deterministic seeds,
and differential tests against selected vanilla behaviours.

## Security

- Bounds-check every length, nesting depth, collection count and decompressed
  payload before allocation.
- Per-address connection, handshake, login and packet-rate limits; bounded
  queues provide backpressure.
- Stateless pre-auth path; authenticated sessions use timeouts and replay-safe
  state transitions.
- Plugin bridge grants least privilege by default: explicit filesystem,
  network and native-library policy; audit log for denied actions.
- Dependency advisories, fuzzing for codecs and parsers, and regression tests
  for every disclosed security defect.

## Flexibility

All optional systems are feature-gated in `tears.toml`: Bedrock listener,
metrics endpoint, bridge, worlds, generation, compression, experimental
protocols, and each performance policy. The configuration validator rejects
unsafe combinations and emits the effective configuration at startup.

## Extensibility

The supported extension contract is a versioned event/command/scheduler API.
The first Java bridge milestone loads `plugin.yml`, resolves dependency order,
and implements `JavaPlugin` lifecycle calls. Each release publishes a Bukkit
compatibility matrix; plugins that require CraftBukkit/NMS internals are
explicitly unsupported until an adapter exists.
