# Product specification

## Release targets

Tears supports Minecraft Java Edition **1.21.11 and above** through
version-gated protocol adapters. A version is only marked supported
after login, play, persistence and vanilla-behaviour conformance tests pass;
preview and snapshot protocols are opt-in experimental builds. Newer versions
are added after validation, rather than being claimed automatically.

## Performance: region ownership scheduler (design goal)

Tears plans a region ownership scheduler, informed by Folia's regionised
ticking model. Instead of one global tick thread or unrestricted parallel
mutation, each active world region would have one owner for the duration of a
tick. Independent regions could tick concurrently; an entity crossing a border
would transfer through a deterministic mailbox at the next tick boundary.

The intended distinction is adaptive region split/merge based on measured cost,
bounded cross-region mailboxes, and an explicit simulation budget that favours
player interaction over background work. These are design targets, not current
implementation claims.

- Dynamic region split/merge would respond to player density and measured tick
  cost.
- An adaptive work budget would reserve CPU for player simulation before chunk
  generation, compression and disk flushing.
- Cross-region messages would be bounded and coalesced; overload would lower
  view distance or defer non-critical work rather than allocating without
  limit.
- The release process is planned to publish p50/p95/p99 MSPT, queue depth,
  allocation rate and simulation-distance benchmark results against a fixed
  scenario suite.

The Bukkit bridge presents its required main-thread event ordering. Plugins do
not receive unrestricted concurrent world mutation.

## Compatibility

Java uses version-gated packet codecs. A capability table selects protocol features;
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

All optional systems are feature-gated in `tears.toml`: metrics endpoint,
bridge, worlds, generation, compression, experimental
protocols, and each performance policy. The configuration validator rejects
unsafe combinations and emits the effective configuration at startup.

## Extensibility

The supported extension contract is a versioned event/command/scheduler API.
The first Java bridge milestone loads `plugin.yml`, resolves dependency order,
and implements `JavaPlugin` lifecycle calls. Each release publishes a Bukkit
compatibility matrix; plugins that require CraftBukkit/NMS internals are
explicitly unsupported until an adapter exists.
