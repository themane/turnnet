// A long game in which everything happens (web plan M36): reloads, network
// cuts, hidden tabs and dying hosts at 8 players. About a minute by default;
// TN_MIXED_MIN=30 for the plan's 30 minutes, TN_MIXED_SEED=n to repeat a run.
import { expect, handOf, sleep, test, until } from './support.mjs';

const MINUTES = Number(process.env.TN_MIXED_MIN ?? 1);
const SEED = Number(process.env.TN_MIXED_SEED ?? Math.floor(Math.random() * 1e9));
const DESKTOPS = 4, TABS = 4;

/** Mulberry32: the same faults for the same seed. */
function random(a) {
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

test(`mixed faults for ${MINUTES} min at 8 players`, async ({ game, context }) => {
  test.setTimeout((MINUTES * 3 + 6) * 60_000);
  console.log(`seed ${SEED}`);
  const rnd = random(SEED), pick = (list) => list[Math.floor(rnd() * list.length)];
  // The faults stop at the time; the game then runs to `moves`.
  const moves = Math.round(MINUTES * 60 * 1.2) + 40;
  const o = { moves, cards: true, 'move-delay': 500, 'remove-after': 45, timeout: (MINUTES * 3 + 5) * 60 };
  const { host, invite } = await game.host({ players: DESKTOPS + TABS, ...o });
  const tabs = [];
  for (let i = 0; i < TABS; i++) {
    const tab = game.tab(invite, { moves, cards: 1, again: 1 });
    tab.page = await (await context.browser().newContext()).newPage();
    await tab.page.goto(tab.url);
    tab.me = (await tab.saw((m) => m.what === 'joined')).me;
    tabs.push(tab);
  }
  const alive = [host, ...Array.from({ length: DESKTOPS - 1 }, () => game.join(invite, o))];
  for (const p of alive.slice(1)) await p.line(/^READY/);
  const counter = () => Math.max(0, ...tabs.flatMap((t) => t.log.slice(-50).filter((m) => m.what === 'state').map((m) => m.counter)));
  await until('the first moves', () => counter() > 0);

  const did = { reload: 0, cut: 0, 'host killed': 0 };
  const end = Date.now() + MINUTES * 60_000;
  // The host dies at even intervals, as long as two desktop players remain.
  const deaths = [0.3, 0.6].map((x) => end - (1 - x) * MINUTES * 60_000);
  const busy = new Set();
  const cut = async (tab, ms) => {
    busy.add(tab);
    await tab.page.context().setOffline(true);
    await sleep(ms);
    await tab.page.context().setOffline(false);
    busy.delete(tab);
  };
  const cuts = [];
  while (Date.now() < end && counter() < moves - 10) {
    await sleep(1_000 + rnd() * 4_000);
    if (deaths.length && Date.now() > deaths[0]) {
      deaths.shift();
      // The first host, then whoever removed it: that is the new one.
      const i = did['host killed'] === 0 ? 0 : alive.findIndex((p) => p.lines.some((l) => l.text.startsWith('REMOVED_PEER')));
      if (i >= 0) { alive.splice(i, 1)[0].kill(); did['host killed']++; }
      continue;
    }
    const tab = pick(tabs.filter((t) => !busy.has(t)));
    if (!tab) continue;
    if (rnd() < 0.6) {
      const t = Date.now();
      await tab.page.reload();
      const back = await tab.saw((m) => ['restored', 'joined', 'done'].includes(m.what) && m.t >= t);
      expect(back, `${JSON.stringify(did)}`).toMatchObject({ what: 'restored', me: tab.me });
      did.reload++;
    } else {
      cuts.push(cut(tab, 1_000 + rnd() * 24_000));
      did.cut++;
    }
  }
  await Promise.all(cuts);
  const seat = await tabs[0].page.evaluate(() => Object.values(sessionStorage).join('').length);
  console.log(`faults: ${JSON.stringify(did)}; at move ${counter()} of ${moves}; a seat takes ${seat} bytes`);
  const ends = await Promise.all(tabs.map((t) => t.done((MINUTES + 3) * 60_000)));
  const re = new RegExp(`^DONE counter=${moves} .*hash=([0-9a-f]+)`);
  const hashes = await Promise.all(alive.map(async (p) => (await p.line(re))[1]));
  expect(new Set([...hashes, ...ends.map((d) => d.hash)]).size, 'one state for all').toBe(1);
  for (const d of ends) {
    expect(d.ended).toBe('Ended');
    const h = handOf(d);
    expect(new Set(h).size, 'no move counted twice').toBe(h.length);
  }
});
