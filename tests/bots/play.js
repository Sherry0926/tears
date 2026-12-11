// M2a checks: player list, chat, rate limit, movement-driven chunk streaming, leave.
const { fail, makeBot, sleep, until } = require('./helper');
const port = Number(process.argv[2] || 25565);
setTimeout(() => fail('overall timeout'), 60000);

const spawned = (bot) => new Promise((r) => bot.once('spawn', r));
const columns = (bot) => new Set(bot.world.getColumns().map((c) => `${c.chunkX},${c.chunkZ}`));

(async () => {
  const a = makeBot('Alice', port);
  await spawned(a);
  await a.waitForChunksToLoad();
  const b = makeBot('Bob', port);
  const heard = [];
  b.on('messagestr', (m) => heard.push(m));
  await spawned(b);

  // Player list: each bot learns about the other.
  await until('Alice sees Bob in the list', () => a.players.Bob);
  await until('Bob sees Alice in the list', () => b.players.Alice);
  console.log('player list ok:', Object.keys(a.players).sort().join(','));

  // Chat reaches other players. Non-ASCII BMP text is checked here; emoji are not, because
  // prismarine-nbt decodes NBT strings as plain UTF-8 while the real client uses Java's
  // modified UTF-8 (covered by a Rust unit test, and worth trying in a real client).
  a.chat('hello 你好');
  await until('Bob hears chat', () => heard.some((m) => m === '<Alice> hello 你好'));
  console.log('chat ok:', heard.find((m) => m.includes('hello')));

  // Chat rate limit: a burst is dropped with a notice instead of kicking.
  const notices = [];
  a.on('messagestr', (m) => notices.push(m));
  for (let i = 0; i < 12; i++) a.chat(`spam ${i}`);
  await until('rate limit notice', () => notices.some((m) => m.includes('too quickly')));
  console.log('rate limit ok');

  // Movement streams chunks: walk across a chunk boundary and check the view window moved.
  const before = columns(a);
  if (!before.has('0,0') || !before.has('0,-4')) fail(`unexpected initial columns ${[...before]}`);
  await a.look(Math.PI, 0, true); // mineflayer: yaw 0 faces -z, so pi faces +z
  a.setControlState('forward', true);
  await until('Alice to cross into chunk z=1', () => a.entity.position.z >= 17, 15000);
  a.setControlState('forward', false);
  await until('new row z=5 loaded and z=-4 dropped', () => {
    const c = columns(a);
    return c.has('0,5') && !c.has('0,-4');
  });
  const after = columns(a);
  console.log('streaming ok: moved to z=%s, %d columns held', a.entity.position.z.toFixed(1), after.size);
  if (after.size !== 81) fail(`expected 81 columns, have ${after.size}`);

  // Leaving removes the player from the other's list.
  b.quit();
  await until('Alice sees Bob leave', () => !a.players.Bob);
  console.log('leave ok');

  a.quit();
  await sleep(300);
  console.log('PASS');
  process.exit(0);
})().catch((e) => fail(e.stack || e));
