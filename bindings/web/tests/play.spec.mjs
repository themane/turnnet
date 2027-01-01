// Joining, playing and leaving, in real Chrome next to desktop players.
import { expect, test } from './support.mjs';

/** The tab played to the end and holds exactly the host's game. */
async function sameGame(tab, host, moves, ms) {
  const d = await tab.done(ms);
  expect(d.error).toBeUndefined();
  expect(d.ended).toBe('Ended');
  expect(d.host, 'a page never hosts').toBe(false);
  const [, counter, hash] = await host.line(/^DONE counter=(\d+) .*hash=([0-9a-f]+)/);
  expect(Number(counter)).toBe(moves);
  expect(d.counter).toBe(moves);
  expect(d.hash).toBe(hash);
  expect(d.intact).toBe(true);
  return d;
}

for (const players of [2, 4, 8]) {
  test(`one tab in a game of ${players}`, async ({ game, page }) => {
    const moves = players * 5;
    const { host, invite } = await game.host({ players, moves });
    for (let i = 2; i < players; i++) game.join(invite, { moves });
    const tab = game.tab(invite, { moves });
    await page.goto(tab.url);
    const d = await sameGame(tab, host, moves);
    expect(d.moves).toBe(5);
    expect(d.paths).toEqual(Array(players - 1).fill('Relayed'));
  });
}

test('two tabs and two desktop players', async ({ game, context }) => {
  const { host, invite } = await game.host({ players: 4 });
  game.join(invite);
  const tabs = [game.tab(invite), game.tab(invite)];
  // A window each: only the front tab of a window counts as visible.
  for (const t of tabs) await (await context.browser().newPage()).goto(t.url);
  const [a, b] = await Promise.all(tabs.map((t) => sameGame(t, host, 20)));
  expect(a.moves + b.moves).toBe(10);
});

test('seven tabs and one desktop host', async ({ game, context }) => {
  const { host, invite } = await game.host({ players: 8, moves: 24 });
  const tabs = Array.from({ length: 7 }, () => game.tab(invite, { moves: 24 }));
  for (const t of tabs) await (await context.browser().newPage()).goto(t.url);
  const all = await Promise.all(tabs.map((t) => sameGame(t, host, 24)));
  expect(all.map((d) => d.moves)).toEqual(Array(7).fill(3));
});

for (const [name, pad, opts] of [['1 MiB', 1 << 20, {}], ['16 MiB', 16 << 20, { maxState: 16 << 20 }]]) {
  test(`a ${name} state arrives intact`, async ({ game, page }) => {
    // Sends 128 MiB at 16 MiB: 20 s in Firefox on a fast computer, and more
    // than 30 s on GitHub's.
    test.setTimeout(120_000);
    const { host, invite } = await game.host({ pad, moves: 8 });
    const tab = game.tab(invite, { moves: 8, ...opts });
    await page.goto(tab.url);
    expect((await sameGame(tab, host, 8, 90_000)).bytes).toBe(pad);
  });
}

test('a tab leaves; the others play on', async ({ game, page }) => {
  const { host, invite } = await game.host({ players: 3 });
  game.join(invite);
  const tab = game.tab(invite, { leaveAt: 7 });
  await page.goto(tab.url);
  const d = await tab.done();
  expect(d.error).toBeUndefined();
  expect(d.ended).toBe('Left');
  await host.line(/^EV PeerLeft .*reason: Voluntary/);
  const [, counter] = await host.line(/^DONE counter=(\d+)/);
  expect(Number(counter)).toBe(20);
});

test('a closed tab does not disturb the others', async ({ game, page }) => {
  // Thinking time, so that the game is not over before the tab closes.
  const { host, invite } = await game.host({ players: 3, 'remove-after': 5, 'move-delay': 300 });
  game.join(invite, { 'remove-after': 5, 'move-delay': 300 });
  const tab = game.tab(invite);
  await page.goto(tab.url);
  await tab.saw((m) => m.what === 'moved');
  await page.close();
  // The game's own rule here: drop a player who is out of touch for 5 s.
  await host.line(/^REMOVED_PEER/, 45_000);
  const [, counter] = await host.line(/^DONE counter=(\d+)/);
  expect(Number(counter)).toBe(20);
});

test('a browser that wrongly says it is offline can still play', async ({ game, page }) => {
  await page.addInitScript(() => Object.defineProperty(Navigator.prototype, 'onLine', { get: () => false }));
  const { host, invite } = await game.host({ players: 2 });
  const tab = game.tab(invite);
  await page.goto(tab.url);
  const d = await tab.done();
  const [, hash] = await host.line(/^DONE counter=20 .*hash=([0-9a-f]+)/);
  expect(d.hash).toBe(hash);
});
