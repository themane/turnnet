// What a browser cannot do, and what goes wrong before a game: each has its
// own clear answer (web plan P-6).
import { expect, sleep, startRelay, test } from './support.mjs';

/** Calls `TurnNet.start` in a page; returns the error's code and text. */
async function start(page, server, options) {
  await page.goto(server.url + 'blank.html');
  return page.evaluate(async (options) => {
    const { TurnNet, TurnNetError } = await import('/sdk/index.js');
    if (options.relayRootCerts) options.relayRootCerts = [new Uint8Array(options.relayRootCerts)];
    try {
      await (await TurnNet.start(options)).shutdown();
      return { code: 'started' };
    } catch (e) {
      return { code: e.code, typed: e instanceof TurnNetError, message: e.message };
    }
  }, options);
}

const relays = ['http://127.0.0.1:1'];
for (const [what, options, code, text] of [
  ['a relay', { relays }, 'started'],
  ['the Internet profile', { relays, profile: 'INTERNET' }, 'started'],
  ['local network play', { relays, profile: 'LOCAL_LAN' }, 'NotInBrowser', 'local network'],
  ['same-room play', { relays, profile: 'SAME_ROOM_AUTO' }, 'NotInBrowser', 'same-room'],
  ['a bind address', { relays, bind: '0.0.0.0:7000' }, 'NotInBrowser', 'bind address'],
  ['a private relay certificate', { relays, relayRootCerts: [1, 2, 3] }, 'NotInBrowser', 'certificate'],
  ['an unknown profile', { relays, profile: 'MOON' }, 'InvalidOptions', 'profile'],
  ['no relay', { relays: [] }, 'BadRelayConfig', 'relays'],
  ['a broken relay address', { relays: ['not a url'] }, 'BadRelayConfig', 'relay'],
  ['the largest limits', { relays, maxStateBytes: 16 << 20, maxActionBytes: 65024 }, 'started'],
  ['a state limit over 16 MiB', { relays, maxStateBytes: (16 << 20) + 1 }, 'InvalidOptions', 'maxStateBytes'],
  ['a state limit of nothing', { relays, maxStateBytes: 0 }, 'InvalidOptions', 'maxStateBytes'],
  ['a state limit that is no number', { relays, maxStateBytes: NaN }, 'InvalidOptions', 'maxStateBytes'],
  ['an action limit over the largest message', { relays, maxActionBytes: 65025 }, 'InvalidOptions', 'maxActionBytes'],
  ['half a byte', { relays, maxActionBytes: 1.5 }, 'InvalidOptions', 'maxActionBytes'],
]) {
  test(`start with ${what}: ${code}`, async ({ game, page }) => {
    const r = await start(page, game.server, options);
    expect(r.code, r.message).toBe(code);
    if (text) {
      expect(r.typed).toBe(true);
      expect(r.message).toContain(text);
    }
  });
}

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
  expect((await tab.done()).ended).toBe('Ended');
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
