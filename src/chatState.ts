// In-memory chat history and the race-safe send flow for the landing chat.
//
// Persistence: completed, verified threads survive a reload (or an Android
// WebView restart) in localStorage under `vestrum.chat.v1`, bound to a
// deterministic fingerprint of the owning vault (sorted `id:reviewed` source
// pairs, hashed). A vault change or `Clear session` changes the fingerprint,
// so the stored entry is discarded immediately and threads NEVER leak across
// vaults. Only verified turns are stored — never in-flight waiting/streaming
// turns, never raw email bodies — capped at 20 threads and 40 turns per
// thread. Deleting a thread or clearing the session updates storage at once.
//
// Race rules (docs/CHAT-INTERACTION.md review gates): every turn update is
// keyed by (threadId, turnId) and applied only while that exact thread and
// turn still exist in the current vault epoch and the turn was not cancelled.
// A late completion therefore cannot repaint a cancelled or different
// thread. Desk mutations (review / remove / import) are caught by the Rust
// core's own desk epoch: splashCommit returns "stale" and every citation
// still resolves through the epoch-guarded Desk::resolve path in the app.
import { useCallback, useEffect, useRef, useState } from "react";
import { call } from "./client";
import { DEFAULT_EFFORT, type Effort } from "./effort";
import { askEngineStream, engineStatus } from "./splash";
import type { SplashCitation, SplashResult } from "./types";

export type TurnPhase = "waiting" | "streaming" | "verified" | "error" | "cancelled";

export type Turn = {
  id: number;
  question: string;
  phase: TurnPhase;
  /** Text accumulated from real transport streaming. Buffered only: a
   * partial structured reply cannot yet support a claim, so it is never
   * rendered — the prefill stays until Rust verifies (docs/CHAT-INTERACTION.md). */
  streamed?: string;
  /** Which transport produced the reply: SSE stream or one buffered request. */
  transport?: "stream" | "buffered";
  /** Deterministic local fallback when the on-device engine is unavailable. */
  fallback?: boolean;
  result?: SplashResult;
  citations?: SplashCitation[];
  error?: string;
  timing?: { firstEventMs: number | null; verifiedMs: number };
};

export type Thread = {
  id: number;
  title: string;
  vaultEpoch: number;
  createdAt: number;
  draft: string;
  effort: Effort;
  turns: Turn[];
};

export type ChatApi = {
  threads: Thread[];
  active: Thread;
  newChat: () => void;
  selectThread: (id: number) => void;
  setDraft: (id: number, text: string) => void;
  /** Append dictated text to the thread's live draft (functional update, so
   * typing during dictation is never clobbered by a stale closure). */
  appendDraft: (id: number, text: string) => void;
  setEffort: (id: number, effort: Effort) => void;
  send: (id: number, text: string) => void;
  stop: (id: number) => void;
  /** Re-run a completed turn's question at the thread's CURRENT effort setting,
   * appending a fresh turn (same path as typing + Send). Vault state is never
   * touched — only this thread's in-RAM transcript gains a turn. */
  retry: (threadId: number, turnId: number) => void;
  /** Delete one conversation thread. Any in-flight turn of it is cancelled so a
   * late completion cannot repaint a deleted thread; when the active thread is
   * deleted the chat switches to the next thread of this vault or creates a fresh
   * empty landing thread — the UI is never left blank. */
  deleteThread: (id: number) => void;
  busyTurn: (id: number) => Turn | undefined;
};

const titleOf = (q: string) => (q.length > 48 ? q.slice(0, 47).trimEnd() + "…" : q);

// ---- vault-scoped persistent history --------------------------------------
//
// Completed verified threads are mirrored into localStorage under a single
// dedicated key, tagged with the fingerprint of the vault they belong to.
// The fingerprint is derived from the sorted `id:reviewed` pairs of the
// current source set, so replacing the vault (clear / restore / a different
// archive) makes the stored tag stale and the old threads are discarded —
// they can never surface against another vault.
export const CHAT_STORAGE_KEY = "vestrum.chat.v1";
const MAX_STORED_THREADS = 20;
const MAX_STORED_TURNS = 40;

type StoredTurn = {
  id: number;
  question: string;
  phase: "verified";
  transport?: "stream" | "buffered";
  fallback?: boolean;
  result?: SplashResult;
  citations?: SplashCitation[];
  timing?: { firstEventMs: number | null; verifiedMs: number };
};
type StoredThread = {
  id: number;
  title: string;
  createdAt: number;
  effort: Effort;
  turns: StoredTurn[];
};
type StoredChat = {
  v: 1;
  fingerprint: string;
  activeId: number;
  threads: StoredThread[];
};

/** Deterministic vault fingerprint: sorted `id:reviewed` source pairs joined
 * and hashed (cyrb53, hex). Any change to the source set or to any review
 * flag changes the fingerprint. */
export function vaultFingerprint(
  sources: readonly { id: string; reviewed: boolean }[],
): string {
  const material = sources
    .map((s) => s.id + ":" + (s.reviewed ? 1 : 0))
    .sort()
    .join("|");
  let h1 = 0xdeadbeef;
  let h2 = 0x41c6ce57;
  for (let i = 0; i < material.length; i++) {
    const ch = material.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 2654435761);
    h2 = Math.imul(h2 ^ ch, 1597334677);
  }
  h1 = Math.imul(h1 ^ (h1 >>> 16), 2246822507) ^ Math.imul(h2 ^ (h2 >>> 13), 3266489909);
  h2 = Math.imul(h2 ^ (h2 >>> 16), 2246822507) ^ Math.imul(h1 ^ (h1 >>> 13), 3266489909);
  return (h2 >>> 0).toString(16).padStart(8, "0") + (h1 >>> 0).toString(16).padStart(8, "0");
}

/** Only a completed verified turn is persistable: waiting/streaming/error/
 * cancelled turns and the raw streaming buffer are never stored. Turns never
 * carry raw email bodies, so nothing stored is a raw message. */
function storedTurn(t: Turn): StoredTurn | null {
  if (t.phase !== "verified") return null;
  return {
    id: t.id,
    question: t.question,
    phase: "verified",
    transport: t.transport,
    fallback: t.fallback,
    result: t.result,
    citations: t.citations,
    timing: t.timing,
  };
}

/** Threads with at least one verified turn, most recent first-capped at
 * MAX_STORED_THREADS; each keeps its last MAX_STORED_TURNS verified turns. */
function storedThreads(threads: readonly Thread[]): StoredThread[] {
  return threads
    .map((t) => {
      const turns = t.turns
        .map(storedTurn)
        .filter((x): x is StoredTurn => x !== null)
        .slice(-MAX_STORED_TURNS);
      return turns.length > 0
        ? { id: t.id, title: t.title, createdAt: t.createdAt, effort: t.effort, turns }
        : null;
    })
    .filter((t): t is StoredThread => t !== null)
    .slice(-MAX_STORED_THREADS);
}

function buildPayload(
  fingerprint: string,
  threads: readonly Thread[],
  activeId: number,
): StoredChat {
  return { v: 1, fingerprint, activeId, threads: storedThreads(threads) };
}

function readStore(fingerprint: string): StoredChat | null {
  try {
    const raw = localStorage.getItem(CHAT_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<StoredChat> | null;
    // A stored entry belonging to a DIFFERENT vault is discarded, never adopted.
    if (parsed?.v === 1 && parsed.fingerprint === fingerprint && Array.isArray(parsed.threads))
      return parsed as StoredChat;
    return null;
  } catch {
    return null;
  }
}

function writeStore(payload: StoredChat): void {
  try {
    localStorage.setItem(CHAT_STORAGE_KEY, JSON.stringify(payload));
  } catch {
    // Storage blocked or full: the chat keeps working from RAM alone.
  }
}

export function useChat(
  vaultEpoch: number,
  sources: readonly { id: string; reviewed: boolean }[] | null,
): ChatApi {
  const [threads, setThreads] = useState<Thread[]>([]);
  const [activeId, setActiveId] = useState(0);
  const nextId = useRef(1);
  const turnSeq = useRef(0);
  const cancelled = useRef(new Set<number>());
  const controllers = useRef(new Map<number, AbortController>());
  const threadsRef = useRef(threads);
  const epochRef = useRef(vaultEpoch);
  threadsRef.current = threads;
  epochRef.current = vaultEpoch;
  // Vault fingerprint of the current source set (null until the desk boots).
  const fingerprint = sources ? vaultFingerprint(sources) : null;
  const hydratedFor = useRef<string | null>(null);
  const skipNextPersist = useRef(false);
  const lastWrite = useRef<string | null>(null);

  // Bound history to the owning vault: a replaced vault drops its threads,
  // and whenever no thread exists for the current vault epoch — on the
  // initial mount AND on every vault replacement (clear session / restore) —
  // a fresh thread is created and activated immediately, so the composer
  // always has a live thread to type into (never a dead id-0 placeholder
  // whose setDraft would be a no-op).
  useEffect(() => {
    const prev = threadsRef.current;
    const kept = prev.filter((t) => t.vaultEpoch === vaultEpoch);
    if (kept.length > 0) {
      if (kept.length !== prev.length) setThreads(kept);
      setActiveId((cur) => (kept.some((t) => t.id === cur) ? cur : kept[0].id));
      return;
    }
    const t: Thread = {
      id: nextId.current++,
      title: "",
      vaultEpoch,
      createdAt: Date.now(),
      draft: "",
      effort: DEFAULT_EFFORT,
      turns: [],
    };
    setThreads([t]);
    setActiveId(t.id);
  }, [vaultEpoch]);

  // Hydrate once per vault fingerprint: when the desk first reports its
  // sources (and after any fingerprint change), adopt the stored threads of
  // THIS vault only. A stored entry tagged with any other fingerprint (a
  // replaced vault, Clear session, a different archive) is discarded — it is
  // never shown against the current vault. Declared before the persist
  // effect so the stored entry is read before it is overwritten.
  useEffect(() => {
    if (fingerprint === null || hydratedFor.current === fingerprint) return;
    hydratedFor.current = fingerprint;
    const stored = readStore(fingerprint);
    if (!stored || stored.threads.length === 0) return;
    const restored: Thread[] = stored.threads.map((t) => ({
      id: t.id,
      title: t.title,
      vaultEpoch,
      createdAt: t.createdAt,
      draft: "",
      effort: t.effort,
      turns: t.turns.map((x) => ({ ...x }) as Turn),
    }));
    // Keep the id sequences collision-free with the restored threads/turns.
    nextId.current = Math.max(nextId.current, ...restored.map((t) => t.id)) + 1;
    turnSeq.current = Math.max(
      turnSeq.current,
      ...restored.flatMap((t) => t.turns.map((x) => x.id)),
    );
    setThreads(restored);
    const wanted = stored.activeId;
    setActiveId(restored.some((t) => t.id === wanted) ? wanted : restored[restored.length - 1].id);
    // Avoid overwriting localStorage with the pre-hydration empty thread
    // during this same commit before `restored` renders.
    skipNextPersist.current = true;
  }, [fingerprint, vaultEpoch]);

  // Persist the sanitized, vault-bound snapshot on every change (send,
  // verify, deleteThread, selectThread, Clear session's epoch bump). Only
  // verified turns are written; a signature guard skips no-op writes such as
  // draft typing.
  useEffect(() => {
    if (fingerprint === null || hydratedFor.current !== fingerprint) return;
    if (skipNextPersist.current) {
      skipNextPersist.current = false;
      return;
    }
    const payload = buildPayload(
      fingerprint,
      threadsRef.current.filter((t) => t.vaultEpoch === vaultEpoch),
      activeId,
    );
    const sig = JSON.stringify(payload);
    if (sig === lastWrite.current) return;
    lastWrite.current = sig;
    writeStore(payload);
  }, [threads, activeId, vaultEpoch, fingerprint]);

  const newChat = useCallback(() => {
    const t: Thread = {
      id: nextId.current++,
      title: "",
      vaultEpoch: epochRef.current,
      createdAt: Date.now(),
      draft: "",
      effort: DEFAULT_EFFORT,
      turns: [],
    };
    setThreads((prev) => [...prev, t]);
    setActiveId(t.id);
  }, []);

  const selectThread = useCallback((id: number) => setActiveId(id), []);

  const patch = useCallback(
    (threadId: number, fn: (t: Thread) => Thread) =>
      setThreads((prev) => prev.map((t) => (t.id === threadId ? fn(t) : t))),
    [],
  );

  const setDraft = useCallback(
    (id: number, text: string) => patch(id, (t) => ({ ...t, draft: text })),
    [patch],
  );
  const appendDraft = useCallback(
    (id: number, text: string) =>
      patch(id, (t) => ({ ...t, draft: (t.draft + " " + text).trimStart() })),
    [patch],
  );
  const setEffort = useCallback(
    (id: number, effort: Effort) => patch(id, (t) => ({ ...t, effort })),
    [patch],
  );

  const alive = useCallback(
    (threadId: number, turnId: number, epoch: number) =>
      !cancelled.current.has(turnId) &&
      epochRef.current === epoch &&
      threadsRef.current.some(
        (t) => t.id === threadId && t.vaultEpoch === epoch && t.turns.some((x) => x.id === turnId),
      ),
    [],
  );

  const updateTurn = useCallback(
    (threadId: number, turnId: number, epoch: number, patchTurn: Partial<Turn>) => {
      if (!alive(threadId, turnId, epoch)) return;
      patch(threadId, (t) => ({
        ...t,
        turns: t.turns.map((x) => (x.id === turnId ? { ...x, ...patchTurn } : x)),
      }));
    },
    [alive, patch],
  );

  const send = useCallback(
    (threadId: number, raw: string) => {
      const q = raw.trim();
      const thread = threadsRef.current.find((t) => t.id === threadId);
      if (!q || !thread || thread.vaultEpoch !== epochRef.current) return;
      const turnId = ++turnSeq.current;
      const epoch = epochRef.current;
      const effort = thread.effort;
      // Bounded multi-turn memory: the last 3 completed verified (non-fallback)
      // turns of THIS thread (which is already bound to the current vault
      // epoch — threads from a replaced vault are dropped) are passed as
      // prior conversation context. Rust caps them (1,500 bytes total,
      // dropped first under the prompt cap) and marks them NOT evidence;
      // EXCERPTS stay the sole evidence pool.
      const history = JSON.stringify(
        thread.turns
          .filter((t) => t.phase === "verified" && t.result && !t.fallback)
          .slice(-3)
          .flatMap((t) => [
            { role: "user", content: t.question.slice(0, 600) },
            {
              role: "assistant",
              content: (t.result!.answer ?? t.result!.reason).slice(0, 600),
            },
          ]),
      );
      const ctrl = new AbortController();
      controllers.current.set(turnId, ctrl);
      cancelled.current.delete(turnId);
      patch(threadId, (t) => ({
        ...t,
        title: t.title || titleOf(q),
        draft: "",
        turns: [...t.turns, { id: turnId, question: q, phase: "waiting" }],
      }));
      void (async () => {
        try {
          const st = await engineStatus();
          if (st.state === "ready") {
            const outcome = await askEngineStream(q, effort, {
              signal: ctrl.signal,
              history,
              onChunk: (acc) =>
                updateTurn(threadId, turnId, epoch, { phase: "streaming", streamed: acc }),
            });
            if (!alive(threadId, turnId, epoch)) return;
            if ("result" in outcome) {
              const r = outcome.result;
              if (r.status === "rejected" || r.status === "stale")
                // Fail closed with an explicit notice: a rejected or stale
                // reply is never presented as a verified answer.
                updateTurn(threadId, turnId, epoch, {
                  phase: "error",
                  streamed: undefined,
                  error:
                    (r.status === "rejected" ? "Engine reply rejected: " : "") + r.reason,
                });
              else
                updateTurn(threadId, turnId, epoch, {
                  phase: "verified",
                  streamed: undefined,
                  transport: outcome.transport,
                  result: r,
                  citations: r.citations,
                  timing: { firstEventMs: outcome.firstEventMs, verifiedMs: outcome.verifiedMs },
                });
            } else
              updateTurn(threadId, turnId, epoch, {
                phase: outcome.kind === "cancelled" ? "cancelled" : "error",
                streamed: undefined,
                error: outcome.error,
              });
          } else {
            // Engine unavailable: deterministic reviewed-passage fallback,
            // labelled as such — never presented as a model answer.
            const passages = await call("passages", q);
            if (!alive(threadId, turnId, epoch)) return;
            updateTurn(threadId, turnId, epoch, {
              phase: "verified",
              transport: "buffered",
              fallback: true,
              citations: passages.slice(0, 3),
              result: {
                version: 1,
                engine: "splash",
                model: st.model ?? "",
                status: "abstain",
                reason:
                  "The on-device engine is unavailable (" +
                  (st.detail ?? st.state) +
                  "). These reviewed passages matched the words of your question.",
                citations: [],
              },
              timing: { firstEventMs: null, verifiedMs: Math.round(performance.now()) },
            });
          }
        } catch (e) {
          if (!alive(threadId, turnId, epoch)) return;
          updateTurn(threadId, turnId, epoch, {
            phase: "error",
            streamed: undefined,
            error: e instanceof Error ? e.message : String(e),
          });
        } finally {
          controllers.current.delete(turnId);
        }
      })();
    },
    [alive, patch, updateTurn],
  );

  const stop = useCallback(
    (threadId: number) => {
      const thread = threadsRef.current.find((t) => t.id === threadId);
      const turn = thread?.turns.find((t) => t.phase === "waiting" || t.phase === "streaming");
      if (!turn) return;
      cancelled.current.add(turn.id);
      controllers.current.get(turn.id)?.abort();
      patch(threadId, (t) => ({
        ...t,
        turns: t.turns.map((x) =>
          x.id === turn.id ? { ...x, phase: "cancelled", streamed: undefined } : x,
        ),
      }));
    },
    [patch],
  );

  const retry = useCallback(
    (threadId: number, turnId: number) => {
      const thread = threadsRef.current.find((t) => t.id === threadId);
      const turn = thread?.turns.find((t) => t.id === turnId);
      // Only a completed turn of the live vault's thread can be re-run, and it
      // goes through the exact same send() path (current effort, bounded
      // history, race-safe turn bookkeeping).
      if (!thread || !turn || thread.vaultEpoch !== epochRef.current) return;
      if (turn.phase !== "verified") return;
      send(threadId, turn.question);
    },
    [send],
  );

  const deleteThread = useCallback((id: number) => {
    const prev = threadsRef.current;
    const victim = prev.find((t) => t.id === id);
    if (!victim || victim.vaultEpoch !== epochRef.current) return;
    // Cancel any in-flight turn of the deleted thread first, so a late engine
    // completion can never repaint a thread that no longer exists.
    for (const turn of victim.turns) {
      cancelled.current.add(turn.id);
      controllers.current.get(turn.id)?.abort();
      controllers.current.delete(turn.id);
    }
    const remaining = prev.filter((t) => t.id !== id);
    const kept = remaining.filter((t) => t.vaultEpoch === epochRef.current);
    if (kept.length > 0) {
      setThreads(remaining);
      setActiveId((cur) => (cur === id ? kept[0].id : cur));
    } else {
      // No thread left for this vault: fresh empty landing thread, activated.
      const t: Thread = {
        id: nextId.current++,
        title: "",
        vaultEpoch: epochRef.current,
        createdAt: Date.now(),
        draft: "",
        effort: DEFAULT_EFFORT,
        turns: [],
      };
      setThreads([...remaining, t]);
      setActiveId(t.id);
    }
  }, []);

  const busyTurn = useCallback(
    (threadId: number) =>
      threadsRef.current
        .find((t) => t.id === threadId)
        ?.turns.find((t) => t.phase === "waiting" || t.phase === "streaming"),
    [],
  );

  const active =
    threads.find((t) => t.id === activeId && t.vaultEpoch === vaultEpoch) ??
    threads.find((t) => t.vaultEpoch === vaultEpoch) ??
    ({ id: 0, title: "", vaultEpoch, createdAt: 0, draft: "", effort: DEFAULT_EFFORT, turns: [] } as Thread);

  return { threads: threads.filter((t) => t.vaultEpoch === vaultEpoch), active, newChat, selectThread, setDraft, appendDraft, setEffort, send, stop, retry, deleteThread, busyTurn };
}
