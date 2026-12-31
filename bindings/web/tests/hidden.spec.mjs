// Hidden and frozen tabs (web plan P-5). Chrome slows a hidden page to one
// timer a minute after 10 s here (5 min by default); a frozen page runs
// nothing at all. `TN_HIDDEN_S=420` hides them for the plan's 7 minutes.
import { expect, plainChrome, sleep, test } from './support.mjs';

const HIDDEN_S = Number(process.env.TN_HIDDEN_S ?? 80);
const lost = (l) => /connectivity: (Degraded|Unreachable)|LinkLost/.test(l.text);

test.describe.configure({ mode: 'parallel' });
test.setTimeout((HIDDEN_S + 120) * 1000);

for (const frozen of [false, true]) {
  test(`a ${frozen ? 'frozen' : 'hidden'} tab is back in play at once`, async ({ game }) => {
    const slow = { players: 3, moves: 30, 'remove-after': 3600, timeout: 3600, 'move-delay': 200 };
    const { host, invite } = await game.host(slow);
    const { players: _, ...rest } = slow;
    game.join(invite, rest);
    const tab = game.tab(invite, { moves: 30 });
    const chrome = await plainChrome();
    try {
      const page = await chrome.open(tab.url);
      await tab.saw((m) => m.what === 'moved');
      await chrome.show(await chrome.open('about:blank'));
      await tab.saw((m) => m.what === 'visibility' && m.hidden);
      const hiddenAt = Date.now();
      if (frozen) await chrome.lifecycle(page, 'frozen');
      await sleep(HIDDEN_S * 1000);

      const shownAt = Date.now();
      if (frozen) await chrome.lifecycle(page, 'active');
      await chrome.show(page);
      const back = await tab.saw((m) => m.what === 'moved' && m.t >= shownAt);
      const shown = tab.log.find((m) => m.what === 'visibility' && !m.hidden);
      console.log(`${frozen ? 'frozen' : 'hidden'} ${HIDDEN_S} s: next move after ${back.t - shownAt} ms, slowest 1 s timer ${shown.slowestTimerMs} ms`);
      expect(back.t - shownAt).toBeLessThan(10_000);

      const away = (l) => l.t > hiddenAt && l.t < shownAt && lost(l);
      if (frozen) {
        expect(host.lines.some(away), 'the others notice the frozen page').toBe(true);
      } else {
        expect(shown.slowestTimerMs, 'Chrome did slow the page').toBeGreaterThan(20_000);
        expect(host.lines.filter(away), 'a hidden tab stays connected').toEqual([]);
      }
      const d = await tab.done();
      const [, hash] = await host.line(/^DONE counter=30 .*hash=([0-9a-f]+)/);
      expect(d.hash).toBe(hash);
    } finally {
      await chrome.close();
    }
  });
}
