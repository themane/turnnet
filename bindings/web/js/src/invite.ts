// Invites as text for a link, and what they say. An invite admits whoever
// holds it: treat it as a password. In a link, put the text after the `#`,
// which browsers do not send to the web server.
import { TurnNetError } from "./error.js";
import type { PlayProfile } from "./types.js";
import { call, load } from "./raw.js";

export interface InviteInfo {
  readonly sessionId: string;
  readonly inviteId: string;
  readonly appId: Uint8Array;
  /** A browser can only join `Internet` invites. */
  readonly playProfile: PlayProfile;
  readonly hostDisplayMetadata: Uint8Array;
  readonly protocolMajor: number;
}

/** Base64url without padding (protocol.md §3.6). */
export function inviteToText(invite: Uint8Array): string {
  let s = "";
  for (const b of invite) s += String.fromCharCode(b);
  return btoa(s).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

/** Throws `InvalidInvite` when `text` is not base64url text. */
export function inviteFromText(text: string): Uint8Array {
  if (/^[A-Za-z0-9_-]+$/.test(text) && text.length % 4 !== 1) {
    const s = atob(text.replaceAll("-", "+").replaceAll("_", "/"));
    return Uint8Array.from(s, (c) => c.charCodeAt(0));
  }
  throw new TurnNetError("InvalidInvite", "invalid invite: not invite text");
}

/** What an invite says, without its secret. Throws `InvalidInvite`. */
export function decodeInvite(invite: Uint8Array): Promise<InviteInfo> {
  return call(async () => {
    const [sessionId, inviteId, appId, playProfile, hostDisplayMetadata, protocolMajor] = (await load()).decodeInvite(invite);
    return { sessionId, inviteId, appId, playProfile, hostDisplayMetadata, protocolMajor };
  });
}
