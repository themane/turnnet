/** Every refusal of a TurnNet call. `code` is stable; `message` is safe to log. */
export class TurnNetError extends Error {
    code;
    name = "TurnNetError";
    constructor(code, message) {
        super(message);
        this.code = code;
    }
}
