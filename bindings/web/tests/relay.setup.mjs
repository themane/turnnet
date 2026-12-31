// One local relay for the whole run: the official server, plain HTTP on this
// machine. Tests that stop a relay or need none do not use this one.
import { startRelay } from './support.mjs';

export default async function () {
  const relay = await startRelay();
  process.env.TN_RELAY = relay.url;
  return () => relay.stop();
}
