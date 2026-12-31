import type { ErrorCode } from "./names.js";

/** Every refusal of a TurnNet call. `code` is stable; `message` is safe to log. */
export class TurnNetError extends Error {
  override readonly name = "TurnNetError";
  constructor(
    readonly code: ErrorCode,
    message: string,
  ) {
    super(message);
  }
}
