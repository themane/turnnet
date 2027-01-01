// The Integration Guide's web chapter shows the tested code as it is.
import fs from 'node:fs';
import path from 'node:path';
import { expect, test } from '@playwright/test';

const root = path.resolve(import.meta.dirname, '../../..');
const lf = (f) => fs.readFileSync(path.join(root, f), 'utf8').replaceAll('\r\n', '\n');

test("the guide's web chapter shows the tested code", () => {
  const chapter = lf('docs/Game_Integration_Guide.md').split(/^## 17\. Browser players$/m)[1];
  const blocks = [...chapter.matchAll(/^```(\w+)\n([\s\S]*?)^```\n(?:<!-- tested: (\S+) -->)?/gm)].filter(([, lang]) => lang !== 'bash');
  expect(blocks.map(([, , , file]) => path.basename(file ?? 'a block with no "tested" line'))).toEqual(['WebHost.kt', 'vite.config.js', 'config.ts', 'main.ts']);
  for (const [, lang, code, file] of blocks) {
    // A page of the game is shown whole, of the Kotlin app only a part.
    if (lang === 'kotlin') expect(lf(file), file).toContain(code);
    else expect(code, file).toBe(lf(file));
  }
});
