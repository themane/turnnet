// Hidden cards (Decisions PRIV-009, PRIV-010): a page gets its own hand and
// nothing of the others', and never holds a backup of the full state.
import { expect, test } from './support.mjs';

function onlyItsOwn(d) {
  const mine = `CARD-${d.me.slice(0, 8)}-`;
  expect(d.hand.length).toBe(d.moves);
  expect(d.moves).toBeGreaterThan(0);
  expect(d.hand.every((c) => c.startsWith(mine)), `${d.hand}`).toBe(true);
  expect(d.stateKeys.sort()).toEqual(['kind', 'privateState', 'publicState']);
  // The scan works: it finds the player's own cards.
  expect(d.memory).toEqual(expect.arrayContaining(d.hand));
  expect(d.memory.filter((c) => !c.startsWith(mine)), "others' cards in the page's memory").toEqual([]);
}

for (const players of [2, 4, 8]) {
  test(`cards: a tab in a game of ${players} sees only its own hand`, async ({ game, page }) => {
    const moves = players * 3;
    const { host, invite } = await game.host({ players, moves, cards: true });
    // The tab joins second: "the first two" would make it a backup.
    const tab = game.tab(invite, { moves, cards: 1 });
    await page.goto(tab.url);
    await tab.saw((m) => m.what === 'joined');
    for (let i = 2; i < players; i++) game.join(invite, { moves, cards: true });
    const d = await tab.done();
    expect(d.error).toBeUndefined();
    const [, hash] = await host.line(new RegExp(`^DONE counter=${moves} .*hash=([0-9a-f]+)`));
    expect(d.hash).toBe(hash);
    onlyItsOwn(d);
  });
}

test('cards: the host dies; a desktop player takes over and the tab keeps its hand', async ({ game, page }) => {
  test.setTimeout(120_000);
  const slow = { moves: 18, cards: true, 'remove-after': 5, 'move-delay': 300 };
  const { host, invite } = await game.host({ players: 3, ...slow });
  const tab = game.tab(invite, { moves: 18, cards: 1 });
  await page.goto(tab.url);
  await tab.saw((m) => m.what === 'joined');
  const other = game.join(invite, slow);
  await tab.saw((m) => m.what === 'moved' && m.n === 2);
  host.kill();
  await tab.saw((m) => m.what === 'event' && m.text.includes('HostChanged'), 60_000);
  const d = await tab.done(60_000);
  expect(d.error).toBeUndefined();
  expect(d.host, 'a page never hosts').toBe(false);
  const [, hash] = await other.line(/^DONE counter=18 .*hash=([0-9a-f]+)/);
  expect(d.hash).toBe(hash);
  expect(d.moves).toBeGreaterThan(2);
  onlyItsOwn(d);
});

test('cards: a tab without the game\'s policy is refused', async ({ game, page }) => {
  const { invite } = await game.host({ cards: true });
  const tab = game.tab(invite);
  await page.goto(tab.url);
  expect((await tab.done()).error).toBe('JoinRejected PolicyMismatch');
});
