// Protocol-level check: join with mineflayer, verify spawn, chunk encoding and status ping.
const mineflayer = require('mineflayer');
const mc = require('minecraft-protocol');
const nbt = require('prismarine-nbt');
const port = Number(process.argv[2] || 25565);
const fail = (m) => { console.error('FAIL', m); process.exit(1); };
setTimeout(() => fail('timeout'), 30000);

mc.ping({ host: '127.0.0.1', port, version: '1.21.11' }, (err, r) => {
  if (err) return fail('ping ' + err);
  console.log('ping ok:', r.version.name, r.version.protocol, r.players.max);
  const bot = mineflayer.createBot({ host: '127.0.0.1', port, username: 'Tester', version: '1.21.11', auth: 'offline' });
  // mineflayer cannot load registries sent as keys-only (valid for a real client holding the
  // `minecraft:core` known pack). Supply the overworld dimension data it needs locally; this
  // shim does not affect what the server sends, and the chunk checks below do not depend on it.
  const original = bot.registry.loadDimensionCodec.bind(bot.registry);
  bot.registry.loadDimensionCodec = (codec) => {
    if (codec.id !== 'minecraft:dimension_type') return;
    const value = nbt.comp({ min_y: nbt.int(-64), height: nbt.int(384) });
    original({ id: codec.id, entries: codec.entries.map((e) => ({ key: e.key, value })) });
  };
  bot.on('error', (e) => fail('bot error ' + e));
  bot.on('kicked', (r) => fail('kicked ' + r));
  bot.once('spawn', async () => {
    await bot.waitForChunksToLoad();
    const at = (y) => bot.blockAt(bot.entity.position.offset(0, 0, 0).floored().set(0, y, 0));
    const names = [-64, -63, -62, -61, -60].map((y) => at(y)?.name);
    console.log('blocks y=-64..-60:', names.join(','));
    const want = ['bedrock', 'dirt', 'dirt', 'grass_block', 'air'];
    if (JSON.stringify(names) !== JSON.stringify(want)) return fail('wrong blocks');
    console.log('pos', bot.entity.position.toString());
    bot.quit(); setTimeout(() => { console.log('PASS'); process.exit(0); }, 300);
  });
});
