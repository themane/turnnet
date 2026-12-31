// Every call of the SDK, in and out of place (web plan M35). The desktop
// host answers each of the tab's moves with one of its own and never ends.
import { expect, test } from './support.mjs';

/** Runs `f(kit, args)` in a page that has the SDK and has joined a game. */
async function inGame({ game, page }, f, args, opts = {}) {
  const { invite } = await game.host({ moves: 100_000, timeout: 60, ...opts });
  await page.goto(game.server.url + 'blank.html');
  return page.evaluate(async ({ relay, invite, body, args }) => {
    const sdk = await import('/sdk/index.js');
    const bot = await import('/bot.js');
    const code = async (g) => { try { await g(); return 'ok'; } catch (e) { return e instanceof sdk.TurnNetError ? e.code : `untyped ${e}`; } };
    const turnnet = await sdk.TurnNet.start({ relays: [relay] });
    const join = () => turnnet.joinInvite({ appId: bot.APP, invite: bot.unhex(invite) });
    const session = await join();
    const events = [], diagnostics = [];
    session.onEvent((e) => events.push(e));
    session.onDiagnostic((d) => diagnostics.push(d));
    const until = async (what, g, ms = 20_000) => {
      const end = performance.now() + ms;
      for (;;) {
        const v = g();
        if (v) return v;
        if (performance.now() > end) throw new Error(`timed out: ${what}; ${JSON.stringify(events.slice(-5))}`);
        await new Promise((r) => setTimeout(r, 10));
      }
    };
    const count = () => bot.counterOf(session.snapshot);
    const myTurn = () => until('my turn', () => session.snapshot.peers.length === 2 && count() % 2 === 1);
    const result = (id, n = 1) => until(`result of ${id}`, () => events.filter((e) => e.actionId === id && e.type !== 'ActionSubmitted')[n - 1]);
    await myTurn();
    const kit = { sdk, bot, code, turnnet, session, join, events, diagnostics, until, count, myTurn, result, invite, relay };
    return (0, eval)(`(${body})`)(kit, args);
  }, { relay: game.relay, invite, body: f.toString(), args });
}

const ONE = [1];
const ID = 'ab'.repeat(16);

test('a repeated action id counts once', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ session, events, diagnostics, count, until, result }, { ONE, ID }) => {
    const before = count(), move = new Uint8Array(ONE);
    for (let i = 0; i < 3; i++) session.submitAction(move, ID); // An impatient player.
    const first = await result(ID);
    await until('the answer', () => count() === before + 2);
    session.submitAction(move, ID); // Again, much later.
    const again = await result(ID, 2);
    await new Promise((r) => setTimeout(r, 500));
    return { first, again, grew: count() - before, pending: diagnostics.filter((d) => d.type === 'Core' && d.detail.includes('ActionPending')).length };
  }, { ONE, ID });
  expect(r.first.type).toBe('ActionCommitted');
  expect(r.again).toEqual(r.first);
  expect(r.pending).toBe(2);
  expect(r.grew, 'one move of mine, one of the host').toBe(2);
});

test('a double click without an id plays one move', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ session, events, count, until }) => {
    const before = count();
    session.submitAction(new Uint8Array([1]));
    session.submitAction(new Uint8Array([1]));
    const ends = () => events.filter((e) => e.type === 'ActionCommitted' || e.type === 'ActionRejected');
    await until('both results', () => ends().length === 2);
    await new Promise((r) => setTimeout(r, 500));
    return { ends: ends().map((e) => e.reason ?? e.type), grew: count() - before };
  });
  expect(r.ends.sort()).toEqual(['ActionCommitted', 'StaleContext']);
  expect(r.grew).toBe(2);
});

test('refused actions say why and change nothing', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ session, code, count, result }) => {
    const before = count(), id = (n) => String(n).repeat(32);
    session.submitAction(new Uint8Array([0]), id(1));
    const rules = await result(id(1));
    session.submitAction(new Uint8Array(65025), id(2));
    const large = await result(id(2));
    session.submitAction(new Uint8Array(65024), id(3));
    const fits = await result(id(3));
    const badIds = [];
    for (const bad of ['', 'xyz', 'ab', 'g'.repeat(32), 'é'.repeat(16), '+1'.repeat(16)]) {
      badIds.push(await code(() => session.submitAction(new Uint8Array([1]), bad)));
    }
    return { rules, large, fits, badIds, grew: count() - before };
  });
  expect(r.rules).toMatchObject({ type: 'ActionRejected', reason: 'GameRules', code: 2 });
  expect(r.large).toMatchObject({ type: 'ActionRejected', reason: 'PayloadTooLarge' });
  expect(r.large).not.toHaveProperty('code');
  // The largest allowed reaches the host, whose rules then refuse it.
  expect(r.fits).toMatchObject({ reason: 'GameRules' });
  expect(r.badIds).toEqual(Array(6).fill('InvalidId'));
  expect(r.grew).toBe(0);
});

test('a second game at once is Busy; bad join options are refused', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ sdk, bot, turnnet, session, join, code, events, until, invite }) => {
    const out = { busy: await code(join) };
    session.leave();
    await session.stopped;
    const j = (o) => code(() => turnnet.joinInvite({ appId: bot.APP, invite: bot.unhex(invite), ...o }));
    out.noApp = await j({ appId: new Uint8Array() });
    out.longApp = await j({ appId: new Uint8Array(129) });
    out.longMeta = await j({ displayMetadata: new Uint8Array(257) });
    out.badInvite = await j({ invite: new Uint8Array([1, 2, 3]) });
    // None of that used up the page's one place: it can join again.
    const again = await join();
    const outcome = await new Promise((r) => again.onEvent((e) => /^(SessionJoined|JoinRejected)$/.test(e.type) && r(e)));
    out.again = outcome.type;
    return out;
  });
  expect(r).toEqual({ busy: 'Busy', noApp: 'InvalidOptions', longApp: 'InvalidOptions', longMeta: 'InvalidOptions', badInvite: 'InvalidInvite', again: 'SessionJoined' });
});

test('calls after leave and after shutdown', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ session, turnnet, join, code, events }) => {
    session.leave();
    await session.stopped;
    const calls = async () => [await code(() => session.submitAction(new Uint8Array([1]))), await code(() => session.leave())];
    const left = await calls();
    const last = events.at(-1), state = session.snapshot.state;
    await turnnet.shutdown();
    await turnnet.shutdown(); // Again is fine.
    return { left, last, state, down: [...await calls(), await code(join)], relayReady: turnnet.relayReady };
  });
  expect(r.left).toEqual(['SessionClosed', 'SessionClosed']);
  expect(r.last).toEqual({ type: 'SessionEnded', reason: 'Left' });
  expect(r.state).toBe('Ended');
  expect(r.down).toEqual(['SessionClosed', 'SessionClosed', 'ShutDown']);
  expect(r.relayReady).toBe(false);
});

test('shutdown in the middle of a join and of a network change', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ sdk, bot, session, turnnet, relay, invite }) => {
    dispatchEvent(new Event('online'));
    await turnnet.shutdown();
    await session.stopped;
    const other = await sdk.TurnNet.start({ relays: [relay] });
    const joining = other.joinInvite({ appId: bot.APP, invite: bot.unhex(invite) }).then((s) => s.stopped).then(() => 'stopped', (e) => e.code);
    await other.shutdown();
    dispatchEvent(new Event('online')); // Nobody listens any more.
    return joining;
  });
  expect(r).toBe('stopped');
});

test('an exception in a page handler does not stop the session', async ({ game, page }) => {
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const r = await inGame({ game, page }, async ({ session, myTurn, count, result }) => {
    for (const on of ['onEvent', 'onSnapshot', 'onDiagnostic']) session[on](() => { throw new Error(`page fault in ${on}`); });
    const before = count(), ends = [];
    for (let i = 1; i <= 3; i++) {
      await myTurn();
      session.submitAction(new Uint8Array([1]), String(i).repeat(32));
      ends.push((await result(String(i).repeat(32))).type);
    }
    await myTurn();
    return { ends, grew: count() - before };
  });
  expect(r).toEqual({ ends: Array(3).fill('ActionCommitted'), grew: 6 });
  expect(errors).toContain('page fault in onEvent');
  expect(errors).toContain('page fault in onSnapshot');
});

test('handlers: early events, order, unsubscribing, fresh snapshots', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ sdk, bot, session, turnnet, join, myTurn, count, result, events, until }) => {
    // The first handler saw the join, though it came before anyone listened.
    const out = { joined: events.filter((e) => e.type === 'SessionJoined').length };
    const gone = [], stay = [], snaps = [];
    const off = session.onEvent((e) => gone.push(e));
    session.onEvent((e) => stay.push({ e, counter: count() }));
    session.onSnapshot((s) => snaps.push(s));
    off();
    off();
    const before = count(), state = session.snapshot.gameState;
    session.submitAction(new Uint8Array([1]), '5'.repeat(32));
    await result('5'.repeat(32));
    await myTurn();
    out.gone = gone.length;
    out.late = stay.some((x) => x.e.type === 'SessionJoined');
    // At `ActionCommitted` the snapshot holds the move already.
    out.fresh = stay.find((x) => x.e.type === 'ActionCommitted').counter >= before + 1;
    out.replaced = session.snapshot.gameState !== state;
    out.distinct = snaps.every((s, i) => s !== snaps[i - 1]);
    out.last = snaps.at(-1) === session.snapshot;
    const commits = stay.filter((x) => x.e.type === 'StateCommitted').map((x) => x.e.commitIndex);
    out.ordered = commits.length >= 2 && commits.every((c, i) => i === 0 || c === commits[i - 1] + 1);
    out.me = session.snapshot.peers.filter((p) => p.isMe).map((p) => p.peerId === session.snapshot.myPeerId && p.connectivity === null);
    return out;
  });
  expect(r).toEqual({ joined: 1, gone: 0, late: false, fresh: true, replaced: true, distinct: true, last: true, ordered: true, me: [true] });
});

test('invites as text, and what they say', async ({ game, page }) => {
  const r = await inGame({ game, page }, async ({ sdk, bot, code, invite }) => {
    const bytes = bot.unhex(invite), text = sdk.inviteToText(bytes);
    const info = await sdk.decodeInvite(bytes);
    const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
    const all = Uint8Array.from({ length: 256 }, (_, i) => i);
    return {
      text, info: { ...info, appId: new TextDecoder().decode(info.appId), hostDisplayMetadata: undefined },
      keys: Object.keys(info).length,
      back: same(sdk.inviteFromText(text), bytes),
      everyByte: [0, 1, 2, 3].every((n) => same(sdk.inviteFromText(sdk.inviteToText(all.subarray(n))), all.subarray(n))),
      bad: await Promise.all(['', 'a', 'a b', 'ab==', 'a+b/', 'é'].map((b) => code(() => sdk.inviteFromText(b)))),
      damaged: await code(() => sdk.decodeInvite(bytes.slice(0, 30))),
      version: await sdk.TurnNet.version(),
    };
  });
  expect(r.text).toMatch(/^[A-Za-z0-9_-]+$/);
  expect(r.info).toMatchObject({ appId: 'turnnet.peer.counter', playProfile: 'Internet', protocolMajor: 2 });
  expect(r.info.sessionId).toMatch(/^[0-9a-f]{32}$/);
  expect(r.keys, 'no secret among them').toBe(6);
  expect(r.back && r.everyByte).toBe(true);
  expect(r.bad).toEqual(Array(6).fill('InvalidInvite'));
  expect(r.damaged).toBe('InvalidInvite');
  expect(r.version).toMatch(/^\d+\.\d+\.\d+/);
});
