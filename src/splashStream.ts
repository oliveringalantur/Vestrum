// Pure SSE stream handling for the Splash transport — no DOM, no worker,
// unit-testable from Node (scripts/tests/splash-stream.test.mjs).
//
// Two invariants live here:
// 1. Bytes are decoded exactly once: every chunk goes through the streaming
//    TextDecoder a single time, and the decoded piece feeds both the raw
//    body text and the SSE line splitter. The decoder tail is flushed once
//    after the last chunk, so a multi-byte UTF-8 sequence split across
//    chunk boundaries survives intact.
// 2. The completion envelope handed to Rust `splashCommit` carries ONLY
//    what the server stream actually reported: the model id seen in the SSE
//    chunks (null when no chunk named one, "" when the chunks disagreed)
//    and the actual finish_reason (null when the stream never reported one).
//    Nothing is fabricated from the request, so Rust fails closed on a
//    wrong model identity or a truncated/incomplete stream.

export type SseParser = {
  /** Raw response body text accumulated so far (decoded once). */
  readonly text: string;
  /** Feed one raw body chunk; fires onEvent for each complete `data:` line. */
  push: (chunk: Uint8Array) => void;
  /** Flush the decoder tail after the last chunk and emit a trailing
   * `data:` line that was not newline-terminated. */
  flush: () => void;
};

/** Incremental SSE parser: SSE events are `data:` lines separated by blank
 * lines; each complete line's payload is delivered as it arrives. */
export function createSseParser(onEvent: (payload: string) => void): SseParser {
  const decoder = new TextDecoder();
  let text = "";
  let pending = "";
  const emitLine = (line: string) => {
    if (line.startsWith("data:")) onEvent(line.slice(5).trim());
  };
  return {
    get text() {
      return text;
    },
    push(chunk) {
      // Decode each chunk exactly once; the piece is appended to both the
      // raw text and the line splitter (never decode the same bytes twice).
      const piece = decoder.decode(chunk, { stream: true });
      text += piece;
      pending += piece;
      let idx: number;
      while ((idx = pending.indexOf("\n")) !== -1) {
        const line = pending.slice(0, idx).replace(/\r$/, "");
        pending = pending.slice(idx + 1);
        emitLine(line);
      }
    },
    flush() {
      // Flush the streaming decoder once and append the tail to both.
      const tail = decoder.decode();
      text += tail;
      pending += tail;
      if (pending.length > 0) {
        const line = pending.replace(/\r$/, "");
        pending = "";
        emitLine(line);
      }
    },
  };
}

export type StreamAccumulator = {
  /** Accumulated delta content reported by the stream. */
  readonly content: string;
  /** The model the stream reported: the first model id seen, "" when the
   * chunks disagreed, null when no chunk named a model. */
  readonly reportedModel: string | null;
  /** True when different chunks named different model ids. */
  readonly modelConflict: boolean;
  /** The last non-null finish_reason the stream reported, null if none. */
  readonly finishReason: string | null;
  /** Feed one parsed SSE `data:` JSON payload. */
  note: (ev: unknown) => void;
  /** Assemble the canonical completion envelope for Rust `splashCommit`.
   * `model` and `finish_reason` are strictly the server-reported values —
   * never the request's model, never a defaulted "stop". */
  envelope: (created: number) => string;
};

/** Accumulates one SSE chat-completion stream into the envelope that is
 * committed to Rust for verification. */
export function createStreamAccumulator(): StreamAccumulator {
  let content = "";
  let model: string | null = null;
  let conflict = false;
  let finish: string | null = null;
  return {
    get content() {
      return content;
    },
    get reportedModel() {
      return conflict ? "" : model;
    },
    get modelConflict() {
      return conflict;
    },
    get finishReason() {
      return finish;
    },
    note(ev) {
      if (!ev || typeof ev !== "object") return;
      const m = (ev as { model?: unknown }).model;
      if (typeof m === "string" && m) {
        if (model === null) model = m;
        else if (model !== m) conflict = true;
      }
      const choice = (
        ev as {
          choices?: { delta?: { content?: unknown }; finish_reason?: unknown }[];
        }
      )?.choices?.[0];
      const delta = choice?.delta?.content;
      if (typeof delta === "string" && delta) content += delta;
      const fr = choice?.finish_reason;
      if (typeof fr === "string" && fr) finish = fr;
    },
    envelope(created) {
      return JSON.stringify({
        id: "chatcmpl-stream",
        object: "chat.completion",
        created,
        // Invalid/empty when the stream named no model or conflicting ones,
        // null when absent — either way Rust `splashCommit` fails closed.
        model: conflict ? "" : model,
        choices: [
          {
            index: 0,
            message: { role: "assistant", content },
            // The actual finish_reason, or null when the stream ended
            // without one (truncated): Rust rejects anything but "stop".
            finish_reason: finish,
          },
        ],
        usage: { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 },
      });
    },
  };
}
