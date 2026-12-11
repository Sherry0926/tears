// M2b checks: break/place are broadcast, edited chunks encode correctly for late joiners
// (including a palette that needs 5 bits), and out-of-reach edits are refused.
const { Vec3 } = require('vec3');
const { fail, makeBot, sleep, until } = require('./helper');
const port = Number(process.argv[2] || 25565);
setTimeout(() => fail('overall timeout'), 90000);

const spawned = (bot) => new Promise((r) => bot.once('spawn', r));
const name = (bot, x, y, z) => bot.blockAt(new Vec3(x, y, z))?.name;

(async () => {
  const a = makeBot('Alice', port);
  await spawned(a);
  await a.waitForChunksToLoad();
  const b = makeBot('Bob', port);
  await spawned(b);
  await b.waitForChunksToLoad();
  const Item = require('prismarine-item')(a.registry);

  // The world lives in memory and this test edits it, so it needs a freshly started server.
  if (name(a, 0, -61, 1) !== 'grass_block' || name(a, -4, -60, 2) !== 'air') {
    fail('the world is not fresh (an earlier run edited it): restart the server, then run again');
  }

  // 1. Break: Alice digs the grass at (0,-61,1); Bob sees air.
  if (name(b, 0, -61, 1) !== 'grass_block') fail('expected grass before digging');
  await a.dig(a.blockAt(new Vec3(0, -61, 1)));
  await until('Alice sees air', () => name(a, 0, -61, 1) === 'air');
  await until('Bob sees air', () => name(b, 0, -61, 1) === 'air');
  console.log('break ok: broadcast to Bob');

  // 2. Place 20 different full blocks on the grass so the chunk palette needs 5 bits.
  const materials = ['stone', 'granite', 'diorite', 'andesite', 'cobblestone', 'oak_planks',
    'spruce_planks', 'birch_planks', 'sand', 'gravel', 'glass', 'bricks', 'sandstone', 'gold_block',
    'iron_block', 'diamond_block', 'emerald_block', 'netherrack', 'obsidian', 'quartz_block'];
  const placed = [];
  for (let i = 0; i < materials.length; i++) {
    const x = (i % 10) - 4, z = 2 + Math.floor(i / 10);
    const item = a.registry.itemsByName[materials[i]];
    if (!item) fail(`unknown item ${materials[i]}`);
    await a.creative.setInventorySlot(36, new Item(item.id, 1));
    a.setQuickBarSlot(0);
    await a.placeBlock(a.blockAt(new Vec3(x, -61, z)), new Vec3(0, 1, 0));
    placed.push([x, -60, z, materials[i]]);
  }
  for (const [x, y, z, n] of placed) {
    await until(`Bob sees ${n} at ${x},${y},${z}`, () => name(b, x, y, z) === n);
  }
  console.log('place ok: %d different blocks broadcast to Bob', placed.length);

  // 3. A late joiner receives the edited chunk from the server's encoder (5-bit palette).
  const c = makeBot('Carol', port);
  await spawned(c);
  await c.waitForChunksToLoad();
  if (name(c, 0, -61, 1) !== 'air') fail(`late joiner sees ${name(c, 0, -61, 1)} where Alice dug`);
  for (const [x, y, z, n] of placed) {
    if (name(c, x, y, z) !== n) fail(`late joiner sees ${name(c, x, y, z)} at ${x},${y},${z}, expected ${n}`);
  }
  if (name(c, 5, -61, 0) !== 'grass_block' || name(c, 5, -64, 0) !== 'bedrock') fail('untouched blocks changed');
  console.log('late joiner ok: edited chunk decodes to the same blocks');

  // 4. Refused edits. (0,-61,40) is inside a chunk every player holds but 40 blocks from Alice,
  // so only the server's reach check can stop it; (0,300,0) is above the world.
  if (name(a, 0, -61, 40) !== 'grass_block') fail('expected grass at the far block');
  a._client.write('block_dig', { status: 0, location: new Vec3(0, -61, 40), face: 1, sequence: 900 });
  a._client.write('block_dig', { status: 0, location: new Vec3(0, 300, 0), face: 1, sequence: 901 });
  await sleep(700);
  // Alice's own view is corrected by the server's resync, and everyone else never saw a change.
  if (name(a, 0, -61, 40) !== 'grass_block') fail('far dig was accepted for Alice');
  if (name(b, 0, -61, 40) !== 'grass_block') fail('far dig reached Bob');
  const d = makeBot('Dave', port);
  await spawned(d);
  await d.waitForChunksToLoad();
  if (name(d, 0, -61, 40) !== 'grass_block') fail('far dig changed the world');
  console.log('refused edits ok: out-of-reach dig left the world unchanged');

  for (const bot of [a, b, c, d]) bot.quit();
  await sleep(300);
  console.log('PASS');
  process.exit(0);
})().catch((e) => fail(e.stack || e));
