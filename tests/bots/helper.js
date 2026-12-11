// Shared helpers for the bot tests.
const mineflayer = require('mineflayer');
const nbt = require('prismarine-nbt');

exports.fail = (m) => { console.error('FAIL', m); process.exit(1); };

// mineflayer cannot load registries sent as keys-only (valid for a real client holding the
// `minecraft:core` known pack). Supply the overworld dimension data it needs locally; this
// shim does not affect what the server sends.
exports.makeBot = (username, port) => {
  const bot = mineflayer.createBot({ host: '127.0.0.1', port, username, version: '1.21.11', auth: 'offline' });
  const original = bot.registry.loadDimensionCodec.bind(bot.registry);
  bot.registry.loadDimensionCodec = (codec) => {
    if (codec.id !== 'minecraft:dimension_type') return;
    const value = nbt.comp({ min_y: nbt.int(-64), height: nbt.int(384) });
    original({ id: codec.id, entries: codec.entries.map((e) => ({ key: e.key, value })) });
  };
  bot.on('error', (e) => exports.fail(`${username} error ${e}`));
  bot.on('kicked', (r) => exports.fail(`${username} kicked ${JSON.stringify(r)}`));
  return bot;
};

exports.sleep = (ms) => new Promise((r) => setTimeout(r, ms));
exports.until = async (what, fn, ms = 10000) => {
  const end = Date.now() + ms;
  while (Date.now() < end) { if (await fn()) return; await exports.sleep(100); }
  exports.fail(`timed out waiting for ${what}`);
};
