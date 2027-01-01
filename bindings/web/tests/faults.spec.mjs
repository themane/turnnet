// The host, the network or a relay goes away (web plan M36).
import { expect, handOf, sleep, startRelay, test } from './support.mjs';

test.describe.configure({ mode: 'parallel' });

/** A card game: a desktop host, `desktops` more, and tabs in windows of their own. */
async function table(game, context, { desktops, tabs, moves, ...o }) {
  const peer = { moves, cards: true, 'move-delay': 300, 'remove-after': 5, timeout: 300, ...o };
  const { host, invite } = await game.host({ players: 1 + desktops + tabs, ...peer });
  const list = [];
  for (let i = 0; i < tabs; i++) {
    const tab = game.tab(invite, { moves, cards: 1, again: 1, ...(o.relay && { relay: o.relay }) });
    tab.page = await (await context.browser().newContext()).newPage();
    await tab.page.goto(tab.url);
    await tab.saw((m) => m.what === 'joined');
    list.push(tab);
  }
  const others = Array.from({ length: desktops }, () => game.join(invite, peer));
  await Promise.all(list.map((t) => t.saw((m) => m.what === 'moved')));
  return { host, others, tabs: list };
}

const once = (d) => { const h = handOf(d); expect(new Set(h).size, 'no move counted twice').toBe(h.length); };

/** Every tab finished, with the state of the desktop player that ended the game. */
async function allSame(tabs, desktops, moves, ms) {
  const ends = await Promise.all(tabs.map((t) => t.done(ms)));
  const re = new RegExp(`^DONE counter=${moves} .*hash=([0-9a-f]+)`);
  const hashes = await Promise.all(desktops.map((p) => p.line(re).then((m) => m[1])));
  for (const d of ends) {
    expect(d.error).toBeUndefined();
    expect(d.ended).toBe('Ended');
    expect(d.hash).toBe(hashes[0]);
    once(d);
  }
  expect(new Set(hashes).size).toBe(1);
}

for (const [players, desktops, tabs, reload] of [[4, 1, 2, false], [4, 1, 2, true], [8, 2, 5, false], [8, 2, 5, true]]) {
  test(`host killed, ${players} players${reload ? ', tabs reloaded during the change' : ''}`, async ({ game, context }) => {
    test.setTimeout(150_000);
    const moves = players * 6;
    const t = await table(game, context, { desktops, tabs, moves });
    const seats = await Promise.all(t.tabs.map((x) => x.saw((m) => m.what === 'joined')));
    t.host.kill();
    if (reload) {
      // Once while nobody has noticed, once while the others elect.
      await t.tabs[0].page.reload();
      await t.tabs[1].saw((m) => m.text?.includes('HostSuspected'), 40_000);
      await Promise.all(t.tabs.slice(1).map((x) => x.page.reload()));
      for (const [i, x] of t.tabs.entries()) expect((await x.saw((m) => m.what === 'restored')).me).toBe(seats[i].me);
    }
    await allSame(t.tabs, t.others, moves, 90_000);
  });
}

for (const [tabs, within] of [[1, 90], [3, 60], [7, 60]]) {
  test(`host killed, only ${tabs} tab${tabs > 1 ? 's' : ''} left: a clear end within ${within} s`, async ({ game, context }) => {
    test.setTimeout(150_000);
    const t = await table(game, context, { desktops: 0, tabs, moves: 1000 });
    // `again` would try the kept seat after this end; the first end counts.
    t.host.kill();
    const at = Date.now();
    const ends = await Promise.all(t.tabs.map((x) => x.saw((m) => m.what === 'again', (within + 5) * 1000)));
    console.log(`${tabs} tabs: ${ends.map((e) => `${e.after} after ${Math.round((e.t - at) / 1000)} s`).join(', ')}`);
    for (const e of ends) {
      expect(['NoEligibleHost', 'NoSurvivors']).toContain(e.after);
      expect(e.t - at).toBeLessThan(within * 1000);
    }
  });
}

for (const s of [5, 30, 120]) {
  test(`a tab offline for ${s} s comes back and catches up`, async ({ game, context }) => {
    test.setTimeout((s + 100) * 1000);
    const moves = 60;
    const t = await table(game, context, { desktops: 1, tabs: 1, moves, 'remove-after': 3600 });
    const [tab] = t.tabs, net = tab.page.context();
    await net.setOffline(true);
    await sleep(s * 1000);
    const at = Date.now();
    await net.setOffline(false);
    const back = await tab.saw((m) => m.what === 'moved' && m.t > at, 45_000);
    console.log(`offline ${s} s: next move after ${back.t - at} ms${tab.log.some((m) => m.what === 'again') ? ', from its seat' : ''}`);
    expect(back.t - at).toBeLessThan(10_000);
    await allSame(t.tabs, t.others, moves, 60_000);
  });
}

test('moves made while the connection is replaced get one answer each', async ({ game, page }) => {
  test.setTimeout(100_000);
  const { invite } = await game.host({ players: 2, moves: 100_000, timeout: 90, 'remove-after': 3600 });
  await page.goto(game.server.url + 'blank.html');
  const run = page.evaluate(async ([relay, invite]) => {
    const { TurnNet } = await import('/sdk/index.js');
    const { APP, counterOf, unhex } = await import('/bot.js');
    const session = await (await TurnNet.start({ relays: [relay] })).joinInvite({ appId: APP, invite: unhex(invite) });
    const answers = {}, sent = [];
    session.onEvent((e) => {
      if (e.type === 'ActionCommitted' || e.type === 'ActionRejected') (answers[e.actionId] ??= []).push(e.reason ?? e.type);
    });
    const wait = (ms) => new Promise((r) => setTimeout(r, ms));
    while (counterOf(session.snapshot) % 2 !== 1) await wait(10);
    await new Promise((r) => addEventListener('offline', r, { once: true }));
    await new Promise((r) => addEventListener('online', r, { once: true }));
    // Every 10 ms through the whole change.
    for (let i = 0; i < 300; i++) {
      const id = i.toString(16).padStart(32, '0');
      sent.push(id);
      session.submitAction(new Uint8Array([1]), id);
      await wait(10);
    }
    while (sent.some((id) => !answers[id])) await wait(50);
    await wait(1000);
    return { answers: sent.map((id) => answers[id]), same: session.snapshot.state };
  }, [game.relay, invite]);
  await sleep(2_000);
  await page.context().setOffline(true);
  await sleep(25_000);
  await page.context().setOffline(false);
  const r = await run;
  expect(r.same).toBe('ConnectedClient');
  expect(r.answers.filter((a) => a.length !== 1)).toEqual([]);
  expect(r.answers.flat()).toContain('ActionCommitted');
  for (const a of r.answers.flat()) expect(['ActionCommitted', 'StaleContext']).toContain(a);
});

test('offline too long for this game: removed, and told so', async ({ game, context }) => {
  test.setTimeout(150_000);
  const t = await table(game, context, { desktops: 1, tabs: 1, moves: 1000, 'remove-after': 5 });
  const net = t.tabs[0].page.context();
  await net.setOffline(true);
  await t.host.line(/^REMOVED_PEER/, 60_000);
  await net.setOffline(false);
  expect((await t.tabs[0].done(30_000)).ended).toBe('Removed');
});

test('the relay restarts: everyone reconnects', async ({ game, context }) => {
  test.setTimeout(150_000);
  const relay = await startRelay();
  let again;
  try {
    const moves = 40;
    const t = await table(game, context, { desktops: 1, tabs: 2, moves, relay: relay.url, 'remove-after': 3600 });
    await relay.stop();
    await sleep(5_000);
    again = await startRelay(Number(new URL(relay.url).port));
    const at = Date.now();
    const back = await Promise.all(t.tabs.map((x) => x.saw((m) => m.what === 'moved' && m.t > at, 60_000)));
    console.log(`relay back: next moves after ${back.map((b) => b.t - at)} ms`);
    await allSame(t.tabs, t.others, moves, 60_000);
    expect(t.host.lines.some((l) => l.text.startsWith('REMOVED_PEER'))).toBe(false);
  } finally {
    await again?.stop();
  }
});

test('the relay in use is lost: the game goes on over the other', async ({ game, context }) => {
  test.setTimeout(240_000);
  // Everyone starts on `a`: `b` is down until then. With both up each player
  // picks one, and the one stopped here might be nobody's. Iroh takes 30
  // to 45 s to change relays, on desktops as well, and now and then just over
  // 60 s in Firefox on a busy machine: so 90 s here, for the host as well.
  const a = await startRelay();
  let b = await startRelay();
  await b.stop();
  try {
    const moves = 40;
    const t = await table(game, context, { desktops: 1, tabs: 2, moves, relay: [a.url, b.url], 'remove-after': 90 });
    b = await startRelay(Number(new URL(b.url).port));
    await a.stop();
    const at = Date.now();
    const back = await Promise.all(t.tabs.map((x) => x.saw((m) => m.what === 'moved' && m.t > at + 1000, 90_000)));
    console.log(`one relay lost: next moves after ${back.map((m) => m.t - at)} ms`);
    await allSame(t.tabs, t.others, moves, 90_000);
    expect(t.host.lines.some((l) => l.text.startsWith('REMOVED_PEER'))).toBe(false);
  } finally {
    await b.stop();
  }
});
