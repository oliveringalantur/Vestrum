import { Fragment, useEffect, useRef, useState, type RefObject } from "react";
import {
  ArrowUp,
  Camera,
  Check,
  Copy,
  ImagePlus,
  Mic,
  Paperclip,
  Plus,
  RotateCcw,
  Square,
  X,
} from "lucide-react";
import { nativeHost, parseJson, type NativeEngineState, type NativeSpeechState } from "./nativeHost";
import { extractStreamingAnswer } from "./splashStream";
import {
  parseFootnotes,
  parseStreamingFootnotes,
  readableSubject,
  type InlineSegment,
  type OrderedFootnote,
} from "./footnotes";
import { EFFORTS, effortSupport, type EngineCaps, type Effort } from "./effort";
import type { ChatApi, Thread, Turn } from "./chatState";
import type { Locator, Overview, SplashCitation } from "./types";

/** Center dictionary entry, shown until the first send of the active thread:
 * left-aligned headword with a smaller italic language tag and the two
 * definition senses, vertically centered between toolbar and composer. */
export function LandingEntry() {
  return (
    <div className="entry landing">
      <h1 className="headword">
        Vestrum <span className="lang">(Latin)</span>
      </h1>
      <p className="def">
        <span className="sense">1.</span> of you
      </p>
      <p className="def">
        <span className="sense">2.</span> belonging to you
      </p>
    </div>
  );
}

/** Second dictionary entry, shown in the assistant turn while a reply is
 * waiting: the prefill. It is replaced in place by the verified result. */
export function PrefillEntry() {
  return (
    <div className="entry prefill">
      <h2 className="headword">
        Vestrum est … <span className="lang">(Latin)</span>
      </h2>
      <p className="def">
        <span className="sense">1.</span> It is for you to …
      </p>
      <p className="def">
        <span className="sense">2.</span> It is up to you to …
      </p>
    </div>
  );
}

/** Ellipsize a human-readable label to at most `max` chars (with a trailing
 * ellipsis), so long subjects never blow up the citation pill. */
function ellipsize(s: string, max: number): string {
  return s.length > max ? s.slice(0, max - 1).trimEnd() + "…" : s;
}

/** Subtle starter chips on the empty landing thread. Generic on purpose: they work
 * for any vault (public archive, sample pack or the user's own reviewed mail) and
 * are sent through the exact same path as typing + Send. */
const STARTERS = [
  "What's most important in my vault?",
  "Summarize my recent messages",
  "Any open requests?",
] as const;

/** Copy text to the clipboard with a graceful legacy fallback when the async
 * clipboard API is unavailable (non-secure context, denied permission). */
async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.setAttribute("readonly", "");
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      const ok = document.execCommand("copy");
      ta.remove();
      return ok;
    } catch {
      return false;
    }
  }
}

/** A verified or streaming answer rendered as crisp, upright Spectral body
 * text with small clickable superscript footnotes inline right next to the
 * claims they support. Tapping any verified footnote opens the exact original
 * email scrolled to the highlighted passage. */
function AnswerBody({
  text,
  paragraphs,
  desk,
  open,
  streaming = false,
}: {
  text: string;
  paragraphs?: InlineSegment[][][];
  desk?: Overview;
  open?: (l: Locator) => void;
  streaming?: boolean;
}) {
  if (streaming || !paragraphs) {
    const streamParas = parseStreamingFootnotes(text);
    return (
      <div className={streaming ? "verifiedAnswer streamingDraft" : "verifiedAnswer"}>
        {streamParas.map((lines, i) => (
          <p key={i}>
            {lines.map((segs, j) => (
              <Fragment key={j}>
                {j > 0 && <br />}
                {segs.map((seg, k) =>
                  seg.kind === "text" ? (
                    <Fragment key={k}>{seg.text}</Fragment>
                  ) : (
                    <sup key={k} className="fnRef pending" aria-hidden="true">
                      {seg.label}
                    </sup>
                  ),
                )}
              </Fragment>
            ))}
          </p>
        ))}
      </div>
    );
  }
  return (
    <div className="verifiedAnswer">
      {paragraphs.map((lines, i) => (
        <p key={i}>
          {lines.map((segs, j) => (
            <Fragment key={j}>
              {j > 0 && <br />}
              {segs.map((seg, k) => {
                if (seg.kind === "text") return <Fragment key={k}>{seg.text}</Fragment>;
                const subject =
                  desk?.sources.find((s) => s.id === seg.cite.source)?.subject?.trim() ?? "";
                return (
                  <button
                    key={k}
                    type="button"
                    className="fnRef"
                    data-source={seg.cite.source}
                    aria-label={
                      `Open source ${seg.num}` +
                      (subject ? `: ${subject}` : "") +
                      ` (source ${seg.cite.source})`
                    }
                    onClick={() => open?.(seg.cite.locator)}
                  >
                    {seg.num}
                  </button>
                );
              })}
            </Fragment>
          ))}
        </p>
      ))}
    </div>
  );
}

function TurnView({
  turn,
  desk,
  open,
  onRetry,
}: {
  turn: Turn;
  desk: Overview;
  open: (l: Locator) => void;
  onRetry: () => void;
}) {
  const cites: SplashCitation[] = turn.citations ?? [];
  const parsedAnswer =
    turn.phase === "verified" &&
    !turn.fallback &&
    turn.result?.status === "answered" &&
    turn.result.answer
      ? parseFootnotes(turn.result.answer, cites)
      : null;
  const orderedFootnotes: OrderedFootnote[] = parsedAnswer
    ? parsedAnswer.footnotes
    : cites.map((cite, i) => ({ num: i + 1, cite }));
  // "Copied" confirmation for the Copy action (1.5s), per turn.
  const [copied, setCopied] = useState(false);
  const copyTimer = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );
  // Only a verified, answered turn exposes Copy — nothing unverified is ever copied.
  const answerText =
    turn.phase === "verified" && turn.result?.status === "answered"
      ? turn.result.answer
      : undefined;
  async function handleCopy() {
    if (!answerText) return;
    if (await copyText(answerText)) {
      setCopied(true);
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(false), 1500);
    }
  }
  return (
    // Transport/timing telemetry lives ONLY in data-* attributes on the
    // turn (data-transport, data-first-event-ms, data-verified-ms,
    // data-fallback) so automated tests and qualification checks can verify
    // real SSE streaming and exact timings — it is never rendered as text in
    // the user's conversation.
    <article
      className={"turn phase-" + turn.phase}
      data-transport={turn.transport}
      data-first-event-ms={turn.timing?.firstEventMs ?? undefined}
      data-verified-ms={turn.timing?.verifiedMs}
      data-fallback={turn.fallback ? "true" : undefined}
    >
      <p className="userTurn">{turn.question}</p>
      <div className="assistantTurn">
        {turn.phase === "waiting" && <PrefillEntry />}
        {turn.phase === "streaming" &&
          (() => {
            const liveDraft = extractStreamingAnswer(turn.streamed ?? "");
            // Prefill / thinking: keep the "Vestrum est …" dictionary entry on
            // screen until decoded prose tokens begin arriving, then stream the
            // answer text live while Rust waits for the clean stop to verify
            // citations and provenance fail-closed.
            if (!liveDraft) return <PrefillEntry />;
            return (
              <>
                <AnswerBody text={liveDraft} streaming />
                <p className="turnMeta">Verifying sources…</p>
              </>
            );
          })()}
        {turn.phase === "verified" && turn.result && (
          <>
            {turn.fallback ? (
              <>
                <p className="fallbackNote">{turn.result.reason}</p>
                <p className="turnMeta">On-device model unavailable — showing matching excerpts</p>
              </>
            ) : (
              <>
                {parsedAnswer && turn.result.answer && (
                  <AnswerBody
                    text={turn.result.answer}
                    paragraphs={parsedAnswer.paragraphs}
                    desk={desk}
                    open={open}
                  />
                )}
                {turn.result.status !== "answered" && <p>{turn.result.reason}</p>}
              </>
            )}
            {orderedFootnotes.length > 0 && (
              <div className="reqCites footnotes" aria-label="Sources">
                {orderedFootnotes.map(({ num, cite: c }) => {
                  // Quiet editorial footnote: superscript number + softly cased
                  // subject (exact original preserved in aria-label & SourceReader).
                  const subject =
                    desk.sources.find((s) => s.id === c.source)?.subject?.trim() ?? "";
                  const label = subject
                    ? readableSubject(subject, 44) || ellipsize(subject, 38)
                    : `Source ${num}`;
                  return (
                    <button
                      className="reqCite"
                      key={c.source + ":" + c.start + ":" + num}
                      data-source={c.source}
                      aria-label={
                        `Citation ${num} of ${orderedFootnotes.length}` +
                        (subject ? `: ${subject}` : "") +
                        ` (source ${c.source})`
                      }
                      onClick={() => open(c.locator)}
                    >
                      <span className="fnNum" aria-hidden="true">
                        {num}
                      </span>
                      <span className="reqCiteLabel">{label}</span>
                      <span className="sr">
                        Read the cited excerpt in the original message
                        {subject ? ` “${subject}”` : ""} from source {c.source}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}
            <div className="turnActions">
              {answerText && (
                <button
                  type="button"
                  className="turnAction"
                  aria-label="Copy answer"
                  onClick={() => void handleCopy()}
                >
                  {copied ? <Check size={14} /> : <Copy size={14} />}
                  {copied ? "Copied" : "Copy"}
                </button>
              )}
              <button
                type="button"
                className="turnAction"
                aria-label="Retry answer"
                onClick={onRetry}
              >
                <RotateCcw size={14} />
                Retry
              </button>
            </div>
          </>
        )}
        {turn.phase === "error" && <p role="alert">{turn.error}</p>}
        {turn.phase === "cancelled" && (
          <p className="turnMeta">Stopped — the reply was cancelled before verification.</p>
        )}
      </div>
    </article>
  );
}

/** One compact effort control. The button and menu show ONLY the level name
 * (plus a short plain-English hint) — token budgets and timeouts are
 * internal and never rendered. Levels the active on-device adapter cannot
 * honor are disabled with a plain-English reason at the control
 * (docs/CHAT-INTERACTION.md gate 3). */
function useDismiss(open: boolean, setOpen: (v: boolean) => void, ref: RefObject<HTMLElement | null>) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setOpen(false);
      }
    };
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("pointerdown", onDown);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("pointerdown", onDown);
    };
  }, [open, setOpen, ref]);
}

function EffortControl({
  effort,
  caps,
  onChange,
}: {
  effort: Effort;
  caps: EngineCaps | null;
  onChange: (e: Effort) => void;
}) {
  const [openMenu, setOpenMenu] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  useDismiss(openMenu, setOpenMenu, wrapRef);
  const spec = EFFORTS.find((e) => e.id === effort)!;
  return (
    <div className="effort" ref={wrapRef}>
      <button
        type="button"
        className="effortBtn"
        aria-haspopup="menu"
        aria-expanded={openMenu}
        aria-label={"Effort: " + spec.label}
        onClick={() => setOpenMenu((v) => !v)}
      >
        {spec.label}
      </button>
      {openMenu && (
        <div className="effortMenu" role="menu" aria-label="Effort level">
          {EFFORTS.map((e) => {
            const support = effortSupport(e.id, caps);
            return (
              <button
                key={e.id}
                type="button"
                role="menuitemradio"
                aria-checked={e.id === effort}
                disabled={!support.ok}
                title={support.ok ? undefined : support.reason}
                onClick={() => {
                  onChange(e.id);
                  setOpenMenu(false);
                }}
              >
                <b>{e.label}</b>
                <small>{e.hint}</small>
                {!support.ok && <small className="unsupported">{support.reason}</small>}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

export function Chat({
  desk,
  chat,
  open,
  onOpenSource,
  onImportFiles,
}: {
  desk: Overview;
  chat: ChatApi;
  open: (l: Locator) => void;
  /** Open the original of a source directly in the reader over Chat (used
   * by "Review imported source" — deliberate browsing, allowed for mail
   * still awaiting review). */
  onOpenSource: (id: string) => void;
  onImportFiles: (
    files: File[],
  ) => Promise<{ imported: string[]; unsupported: string[]; pending: string[] }>;
}) {
  const { active } = chat;
  const [plusOpen, setPlusOpen] = useState(false);
  const [note, setNote] = useState("");
  // Source ids imported through the composer that are still awaiting review.
  const [pendingReview, setPendingReview] = useState<string[]>([]);
  const [caps, setCaps] = useState<EngineCaps | null>(null);
  const [dictation, setDictation] = useState<"idle" | "listening" | "unsupported" | "error">("idle");
  const [micNote, setMicNote] = useState("");
  const turnsRef = useRef<HTMLDivElement>(null);
  // Stick to the bottom while new messages/tokens arrive, unless the user
  // deliberately scrolled up to read earlier messages.
  const stickBottomRef = useRef(true);
  const prevTurnCountRef = useRef(active.turns.length);
  const composerRef = useRef<HTMLFormElement>(null);
  useDismiss(plusOpen, setPlusOpen, composerRef);
  const areaRef = useRef<HTMLTextAreaElement>(null);
  const camRef = useRef<HTMLInputElement>(null);
  const photoRef = useRef<HTMLInputElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const pollRef = useRef<number | null>(null);

  // Native adapter capabilities (Android on-device engines: output cap,
  // context cap, thinking switch) drive which effort levels are offered.
  useEffect(() => {
    const host = nativeHost();
    if (!host?.engineState) return;
    const read = () => {
      const s = parseJson<NativeEngineState>(host.engineState!());
      if (s)
        setCaps({
          maxOutputCap: s.maxOutputCap,
          maxContextCap: s.maxContextCap,
          thinking: s.thinking,
        });
    };
    read();
    const t = window.setInterval(read, 1500);
    return () => window.clearInterval(t);
  }, []);

  // Keep the reading column clear of the (fixed) composer.
  useEffect(() => {
    const el = composerRef.current;
    if (!el) return;
    const apply = () =>
      document.documentElement.style.setProperty("--composer-h", el.offsetHeight + "px");
    apply();
    const ro = new ResizeObserver(apply);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Auto-grow the draft, then follow the latest turn.
  useEffect(() => {
    const el = areaRef.current;
    if (el) {
      el.style.height = "auto";
      el.style.height = Math.min(el.scrollHeight, window.innerHeight * 0.3) + "px";
    }
  }, [active.draft]);
  useEffect(() => {
    const el = turnsRef.current;
    if (!el) return;
    // Always snap back to bottom when a new turn is sent or thread changes.
    if (active.turns.length > prevTurnCountRef.current) {
      stickBottomRef.current = true;
    }
    prevTurnCountRef.current = active.turns.length;
    if (!stickBottomRef.current) return;
    const raf = window.requestAnimationFrame(() => {
      el.scrollTop = el.scrollHeight;
    });
    return () => window.cancelAnimationFrame(raf);
  }, [active.turns, active.id]);

  function handleTurnsScroll() {
    const el = turnsRef.current;
    if (!el) return;
    const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    stickBottomRef.current = distFromBottom < 96;
  }

  // Prune the "Review imported source" action as the desk changes: once a
  // pending source is included (reviewed) or removed, it no longer waits,
  // and the stale "waiting for review" composer note clears too.
  useEffect(() => {
    setPendingReview((prev) => {
      if (prev.length === 0) return prev;
      const next = prev.filter((id) => {
        const s = desk.sources.find((x) => x.id === id);
        return Boolean(s && !s.reviewed);
      });
      if (next.length === 0) setNote("");
      return next;
    });
  }, [desk]);

  const busy = chat.busyTurn(active.id);

  async function handleFiles(input: HTMLInputElement) {
    const files = Array.from(input.files ?? []);
    input.value = "";
    if (!files.length) return;
    setPlusOpen(false);
    setNote("");
    const r = await onImportFiles(files);
    const parts: string[] = [];
    if (r.imported.length)
      parts.push(
        "Imported " +
          r.imported.join(", ") +
          " — waiting for review in Vault before it can support an answer.",
      );
    for (const u of r.unsupported)
      parts.push(
        u +
          " can’t become evidence in this phase (no eligible projection for that file); it was not sent anywhere.",
      );
    setNote(parts.join(" "));
    // Imported mail still starts unreviewed; keep its ids so the composer
    // can offer a one-tap review straight into the original reader.
    setPendingReview(r.pending);
  }

  // Mic: strictly device-only dictation through the verified native
  // on-device recognizer bridge (Android 13+ on-device SpeechRecognizer via
  // host.startDictation / host.speechState / host.stopDictation). The
  // browser's cloud-backed Web Speech API is NEVER used: in Chromium it
  // ships microphone audio to Google's servers, which violates the hard
  // on-device privacy invariant. Without the native
  // bridge the control reports an explicit unsupported disclosure and
  // nothing is recorded or sent. Recognized words land in the editable
  // draft (appended to the live draft) and are never sent automatically.
  function startMic() {
    setMicNote("");
    const host = nativeHost();
    if (!host?.startDictation || !host.speechState) {
      setDictation("unsupported");
      setMicNote(
        "Device-only speech-to-text is not available on this host; nothing was recorded or sent.",
      );
      return;
    }
    const threadId = active.id;
    const r = parseJson<{ started?: boolean; error?: string }>(
      host.startDictation(navigator.language || "en-US"),
    );
    if (!r?.started) {
      setDictation("error");
      setMicNote(r?.error ?? "Dictation could not start on this device; nothing was recorded.");
      return;
    }
    setDictation("listening");
    pollRef.current = window.setInterval(() => {
      const s = parseJson<NativeSpeechState>(host.speechState!());
      if (!s) return;
      if (s.state === "result" && s.text) {
        // Append to the LIVE draft (functional update) so typing during
        // dictation is never clobbered by this closure.
        chat.appendDraft(threadId, s.text.trim());
        setDictation("idle");
        window.clearInterval(pollRef.current!);
        pollRef.current = null;
      } else if (s.state === "error") {
        setDictation("error");
        setMicNote(s.error ?? "Dictation failed on this device; nothing was sent.");
        window.clearInterval(pollRef.current!);
        pollRef.current = null;
      }
    }, 500);
  }
  function stopMic() {
    if (pollRef.current !== null) {
      window.clearInterval(pollRef.current);
      pollRef.current = null;
    }
    // Stop the on-device recognizer through the native bridge too.
    nativeHost()?.stopDictation?.();
    setDictation("idle");
  }

  return (
    <section className="conversation" aria-label="Conversation">
      <div className="turns" ref={turnsRef} onScroll={handleTurnsScroll}>
        {active.turns.length === 0 ? (
          <div className="landingWrap">
            <div className="entryWrap">
              <LandingEntry />
            </div>
            {desk.sources.some((s) => s.reviewed) && !busy && (
              <div className="starterChips" aria-label="Starter questions">
                {STARTERS.map((s) => (
                  <button
                    key={s}
                    type="button"
                    className="starterChip"
                    onClick={() => chat.send(active.id, s)}
                  >
                    {s}
                  </button>
                ))}
              </div>
            )}
          </div>
        ) : (
          <div className="chatTurns" aria-live="polite">
            {active.turns.map((t) => (
              <TurnView
                key={t.id}
                turn={t}
                desk={desk}
                open={open}
                onRetry={() => chat.retry(active.id, t.id)}
              />
            ))}
          </div>
        )}
        {/* Explicit flow-level bottom clearance so the last line, footnotes,
            and Copy/Retry buttons always scroll cleanly above the fixed
            composer on Android WebView and mobile browsers. */}
        <div className="turnsBottomSpacer" aria-hidden="true" />
      </div>
      <form
        className="composer"
        ref={composerRef}
        onSubmit={(e) => {
          e.preventDefault();
          if (!busy) chat.send(active.id, active.draft);
        }}
      >
        <div className="composerRow">
          <button
            type="button"
            className="iconBtn"
            aria-label="Attach: camera, photos or files"
            aria-expanded={plusOpen}
            onClick={() => setPlusOpen((v) => !v)}
          >
            {plusOpen ? <X size={20} /> : <Plus size={20} />}
          </button>
          <textarea
            ref={areaRef}
            rows={1}
            value={active.draft}
            maxLength={1024}
            aria-label="Message Vestrum"
            placeholder="Ask your vault…"
            onChange={(e) => chat.setDraft(active.id, e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                if (!busy) chat.send(active.id, active.draft);
              }
            }}
          />
          <button
            type="button"
            className="iconBtn"
            aria-label={dictation === "listening" ? "Stop dictation" : "Dictate (device-only speech-to-text)"}
            aria-pressed={dictation === "listening"}
            onClick={dictation === "listening" ? stopMic : startMic}
          >
            <Mic size={20} />
          </button>
          {busy ? (
            <button
              type="button"
              className="send stop"
              aria-label="Stop this reply"
              onClick={() => chat.stop(active.id)}
            >
              <Square size={16} />
            </button>
          ) : (
            <button
              type="submit"
              className="send"
              aria-label="Send message"
              disabled={!active.draft.trim()}
            >
              <ArrowUp size={21} />
            </button>
          )}
        </div>
        <div className="composerMeta">
          <EffortControl
            effort={active.effort}
            caps={caps}
            onChange={(e) => chat.setEffort(active.id, e)}
          />
          {pendingReview.length > 0 && (
            <button
              type="button"
              className="reviewImported"
              onClick={() => onOpenSource(pendingReview[pendingReview.length - 1])}
            >
              Review imported source
              {pendingReview.length > 1 ? ` (${pendingReview.length})` : ""}
            </button>
          )}
          <span className="composerNote" role="status">
            {micNote || note}
          </span>
        </div>
        {plusOpen && (
          <div className="plusMenu" role="menu" aria-label="Attach">
            <button type="button" role="menuitem" onClick={() => camRef.current?.click()}>
              <Camera size={17} /> Take a photo
            </button>
            <button type="button" role="menuitem" onClick={() => photoRef.current?.click()}>
              <ImagePlus size={17} /> Choose photos
            </button>
            <button type="button" role="menuitem" onClick={() => fileRef.current?.click()}>
              <Paperclip size={17} /> Choose mail files
            </button>
          </div>
        )}
        <input
          ref={camRef}
          type="file"
          accept="image/*"
          capture="environment"
          className="sr"
          aria-label="Take a photo"
          tabIndex={-1}
          onChange={(e) => void handleFiles(e.target)}
        />
        <input
          ref={photoRef}
          type="file"
          accept="image/*"
          multiple
          className="sr"
          aria-label="Choose photos"
          tabIndex={-1}
          onChange={(e) => void handleFiles(e.target)}
        />
        <input
          ref={fileRef}
          type="file"
          accept=".eml,.mbox,message/rfc822,application/mbox"
          multiple
          className="sr"
          aria-label="Choose mail files"
          tabIndex={-1}
          onChange={(e) => void handleFiles(e.target)}
        />
      </form>
    </section>
  );
}
