// Makes the game in `game/` a project outside this repository that knows the
// SDK only as the packed file, and builds it for production.
// TN_KOTLIN=1: also publishes turnnet-kotlin to Maven local and builds the
// app player on it, for the tests with an app host (needs a JDK).
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { startRelay } from '../tests/support.mjs';

const here = import.meta.dirname;
const web = path.resolve(here, '..');
const platform = path.resolve(web, '../../platform');
const run = (cwd, cmd, ...args) => execFileSync(cmd, args, { cwd, stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8' });

export default async function () {
  const { version } = JSON.parse(fs.readFileSync(path.join(web, 'js/package.json'), 'utf8'));
  const tgz = path.join(web, `turnnet-web-${version}.tgz`);
  if (!fs.existsSync(tgz)) throw new Error(`no ${tgz}: run bindings/web/build.sh`);
  const relay = await startRelay();
  const project = fs.mkdtempSync(path.join(os.tmpdir(), 'tn-web-game-'));
  const clean = async () => { await relay.stop(); fs.rmSync(project, { recursive: true }); };
  try {
    fs.cpSync(path.join(here, 'game'), project, { recursive: true, filter: (f) => path.basename(f) !== 'node_modules' });
    // The one change to the game: this machine's relay.
    const config = path.join(project, 'src/config.ts');
    const text = fs.readFileSync(config, 'utf8');
    if (!text.includes('"https://relay.example"')) throw new Error(`no relay to replace in ${config}`);
    fs.writeFileSync(config, text.replace('"https://relay.example"', JSON.stringify(relay.url)));
    run(project, 'npm', 'ci', '--silent', '--no-audit', '--no-fund');
    // As a game does it; this writes the dependency into its package.json.
    run(project, 'npm', 'install', '--silent', '--no-audit', '--no-fund', tgz);
    run(project, 'npm', 'run', 'build');
    if (process.env.TN_KOTLIN) {
      const gradlew = path.join(platform, 'gradlew');
      const quiet = ['--console=plain', '-q', '-PjvmOnly'];
      run(platform, gradlew, ...quiet, 'publishToMavenLocal');
      run(platform, gradlew, '-p', 'consumer-check', ...quiet, '--refresh-dependencies', ':desktop:installDist');
      process.env.TN_KOTLIN_APP = path.join(platform, 'consumer-check/desktop/build/install/desktop/bin/desktop');
    }
  } catch (e) {
    await clean();
    throw e;
  }
  Object.assign(process.env, { TN_RELAY: relay.url, TN_GAME: project, TN_TGZ: tgz });
  return clean;
}
