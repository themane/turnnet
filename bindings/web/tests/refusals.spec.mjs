// What a browser cannot do, and what goes wrong before a game: each has its
// own clear answer (web plan P-6).
import { expect, sleep, startRelay, test } from './support.mjs';

/** Calls `Runtime.start` in a page; returns the error's code and text. */
async function start(page, server, args) {
  await page.goto(server.url + 'blank.html');
  return page.evaluate(async (args) => {
    const { default: init, Runtime } = await import('/pkg/turnnet_web.js');
    await init();
    try {
      await (await Runtime.start(...args)).shutdown();
      return { code: 'started' };
    } catch (e) {
      return { code: e.code, name: e.name, message: e.message };
    }
  }, args);
}

const R = 'http://127.0.0.1:1';
for (const [what, args, code, text] of [
  ['the Internet profile', [[R], 'INTERNET'], 'started'],
  ['local network play', [[R], 'LOCAL_LAN'], 'NotInBrowser', 'local network'],
  ['same-room play', [[R], 'SAME_ROOM_AUTO'], 'NotInBrowser', 'same-room'],
  ['a bind address', [[R], undefined, '0.0.0.0:7000'], 'NotInBrowser', 'bind address'],
  ['an unknown profile', [[R], 'MOON'], 'InvalidOptions', 'profile'],
  ['no relay', [[]], 'BadRelayConfig', 'relays'],
  ['a broken relay address', [['not a url']], 'BadRelayConfig', 'relay'],
]) {
  test(`start with ${what}: ${code}`, async ({ game, page }) => {
    const r = await start(page, game.server, args);
    expect(r.code).toBe(code);
    if (text) {
      expect(r.name).toBe('TurnNetError');
      expect(r.message).toContain(text);
    }
  });
}

test('start with a private relay certificate: NotInBrowser', async ({ game, page }) => {
  await page.goto(game.server.url + 'blank.html');
  const code = await page.evaluate(async () => {
    const { default: init, Runtime } = await import('/pkg/turnnet_web.js');
    await init();
    return Runtime.start(['http://127.0.0.1:1'], undefined, undefined, [new Uint8Array([1, 2, 3])]).then(() => 'started', (e) => e.code);
  });
  expect(code).toBe('NotInBrowser');
});

test('an expired invite is refused', async ({ game, page }) => {
  const { invite } = await game.host({ 'invite-only': true, 'invite-ttl': 300 });
  await sleep(500);
  const tab = game.tab(invite);
  await page.goto(tab.url);
  expect((await tab.done()).error).toContain('CapabilityExpired');
});

test('a revoked invite is refused', async ({ game, page }) => {
  const { invite } = await game.host({ 'invite-only': true, 'invite-revoked': true });
  const tab = game.tab(invite);
  await page.goto(tab.url);
  expect((await tab.done()).error).toContain('CapabilityInvalid');
});

test('a damaged or empty invite is refused at once', async ({ game, context }) => {
  const { invite } = await game.host();
  for (const bad of [invite.slice(0, 40), 'ff'.repeat(60), '']) {
    const tab = game.tab(bad);
    const page = await context.newPage();
    await page.goto(tab.url);
    expect((await tab.done()).error).toMatch(/^InvalidInvite: /);
  }
});

test('a full game refuses one more player', async ({ game, page }) => {
  const { invite } = await game.host({ 'move-delay': 1000 });
  const other = game.join(invite, { 'move-delay': 1000 });
  await other.line(/^JOINED/);
  const tab = game.tab(invite);
  await page.goto(tab.url);
  expect((await tab.done()).error).toContain('SessionFull');
});

test('a good invite is accepted in an invite-only game', async ({ game, page }) => {
  const { invite } = await game.host({ 'invite-only': true });
  const tab = game.tab(invite);
  await page.goto(tab.url);
  expect((await tab.done()).ended).toContain('Ended');
});

test('an unreachable relay is reported, never a hang', async ({ game, page }) => {
  test.setTimeout(150_000);
  const relay = await startRelay();
  const { invite } = await game.host({ relay: relay.url });
  await relay.stop();
  const tab = game.tab(invite, { relay: relay.url });
  await page.goto(tab.url);
  const d = await tab.done(120_000);
  expect(d.error).toMatch(/JoinRejected.*(Unreachable|Timeout)/);
  expect(d.relayReady).toBe(false);
  console.log(`unreachable relay: ${d.error} after ${d.ms} ms`);
});
