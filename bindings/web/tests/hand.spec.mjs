// The page for hand tests on phones (web plan M37) does what the checklist
// asks of it.
import { expect, test } from './support.mjs';

const link = (game, invite, moves) => `${game.server.url}hand/?relay=${game.relay}&moves=${moves}#${invite}`;
const says = (page, id, text, timeout = 30_000) => expect(page.locator(id)).toContainText(text, { timeout });
const count = async (page) => Number(await page.locator('#counter').textContent());

test('hand-test page: joins, moves, reloads, goes offline, plays to the end', async ({ game, page, context }) => {
  const o = { moves: 40, 'move-delay': 100 };
  const { host, invite } = await game.host({ players: 2, ...o });
  await page.goto(link(game, invite, 40));
  await says(page, '#players', '(you)');
  await says(page, '#log', 'BACK IN PLAY');
  await expect.poll(() => count(page), { timeout: 20_000 }).toBeGreaterThan(4);

  const before = await count(page);
  await page.reload();
  await says(page, '#log', 'back in the saved seat');
  // Newest first. Not the state from the seat: a move made since.
  await says(page, '#log', /BACK IN PLAY [0-9.]+ s after: page opened\n(.*\n)*.*back in the saved seat/);
  await expect.poll(() => count(page), { timeout: 20_000 }).toBeGreaterThan(before + 2);

  await context.setOffline(true);
  await says(page, '#log', 'offline');
  await new Promise((r) => setTimeout(r, 5_000));
  await context.setOffline(false);
  await says(page, '#log', /BACK IN PLAY [0-9.]+ s after: online/);
  await says(page, '#status', 'The game is over', 60_000);
  await says(page, '#log', 'END Ended at 40');
  await host.line(/^DONE counter=40 /);
});

test('hand-test page: moves by hand, then leaves', async ({ game, page }) => {
  const { invite } = await game.host({ players: 2, moves: 1000 });
  await page.addInitScript(() => addEventListener('DOMContentLoaded', () => (document.getElementById('auto').checked = false)));
  await page.goto(link(game, invite, 1000));
  for (let i = 0; i < 3; i++) {
    await says(page, '#status', 'Your turn');
    const n = await count(page);
    await page.locator('#move').click();
    await expect.poll(() => count(page)).toBeGreaterThan(n);
  }
  await page.locator('#leave').click();
  await says(page, '#status', 'The game is over');
  await says(page, '#hint', 'Left');
});

test('hand-test page: a bad link, no link, and a second tab say what to do', async ({ game, page, context }) => {
  await page.goto(link(game, 'zz', 10));
  await says(page, '#status', 'Could not start');
  await page.goto('about:blank');
  await page.goto(`${game.server.url}hand/?relay=${game.relay}`);
  await says(page, '#status', 'No game in this link');

  const { invite } = await game.host({ players: 2, moves: 1000, 'move-delay': 100 });
  await page.goto('about:blank');
  await page.goto(link(game, invite, 1000));
  await expect.poll(() => count(page), { timeout: 20_000 }).toBeGreaterThan(2);
  const saved = await page.evaluate(() => ({ ...sessionStorage }));
  const twin = await context.newPage();
  await twin.addInitScript((s) => { for (const k in s) sessionStorage.setItem(k, s[k]); }, saved);
  await twin.goto(link(game, invite, 1000));
  await says(twin, '#status', 'open in another tab');
});
