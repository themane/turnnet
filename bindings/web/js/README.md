# turnnet-web

Browser players for games built on [TurnNet](https://github.com/themane/turnnet): they join and play Internet games that an app hosts. TypeScript, no dependencies. Tested in Chrome and Firefox.

```ts
import { TurnNet, inviteFromText } from "turnnet-web";

const appId = new TextEncoder().encode("example.game.1");
const turnnet = await TurnNet.start({ relays: ["https://relay.example"] });
const session = (await turnnet.restore({ appId })) // after a reload
  ?? (await turnnet.joinInvite({ appId, invite: inviteFromText(location.hash.slice(1)) }));

session.onSnapshot((s) => render(s.gameState, s.peers));
session.onEvent((e) => { if (e.type === "SessionEnded") show(e.reason); });
session.submitAction(move); // a Uint8Array
```

- The page must be served over HTTPS (or from `localhost`), or a reload loses the player's seat.
- The package loads a WebAssembly file next to its code (2.8 MB, 1.1 MB compressed). With Vite, set `optimizeDeps: { exclude: ["turnnet-web"] }`.

Everything else, with a complete example: [Game Integration Guide, §17](https://github.com/themane/turnnet/blob/main/docs/Game_Integration_Guide.md#17-browser-players).
