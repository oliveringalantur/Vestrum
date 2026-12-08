import { useEffect, useRef, useState, type RefObject } from "react";
import {
  ArrowUp,
  Camera,
  ImagePlus,
  Mic,
  Paperclip,
  Plus,
  Square,
  X,
} from "lucide-react";
import { nativeHost, parseJson, type NativeEngineState, type NativeSpeechState } from "./nativeHost";
import { EFFORTS, effortSupport, type EngineCaps, type Effort } from "./effort";
import type { ChatApi, Thread, Turn } from "./chatState";
import type { Locator, Overview } from "./types";
import { SourceBadge } from "./ui";

// Minimal Web Speech API typing (absent in most WebViews → explicit
// unsupported state below).
type SpeechRecognitionLike = {
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((ev: { results: { 0: { transcript: string }; isFinal: boolean }[] }) => void) | null;
  onerror: ((ev: { error: string }) => void) | null;
  onend: (() => void) | null;
  start: () => void;
  stop: () => void;
};
type SpeechRecognitionCtor = new () => SpeechRecognitionLike;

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

function TurnView({
  turn,
  desk,
  open,
}: {
  turn: Turn;
  desk: Overview;
  open: (l: Locator) => void;
}) {
  const cites = turn.citations ?? [];
  return (
    <article className={"turn phase-" + turn.phase}>
      <p className="userTurn">{turn.question}</p>
      <div className="assistantTurn">
        {turn.phase === "waiting" && <PrefillEntry />}
        {turn.phase === "streaming" && (
          <>
            <p className="streamed">{turn.streamed}</p>
            <p className="turnMeta">Receiving from the on-device engine · not yet verified</p>
          </>
        )}
        {turn.phase === "verified" && turn.result && (
          <>
            {turn.fallback ? (
              <p className="fallbackNote">{turn.result.reason}</p>
            ) : (
              <>
                {turn.result.status === "answered" && turn.result.answer && (
                  <p className="verifiedAnswer">“{turn.result.answer}”</p>
                )}
                {turn.result.status !== "answered" && <p>{turn.result.reason}</p>}
              </>
            )}
            <p className="turnMeta">
              {turn.fallback
                ? "deterministic local search · engine unavailable"
                : turn.transport === "stream"
                  ? "transport stream · verified reveal"
                  : "single request · verified reveal"}
              {turn.timing &&
                (turn.timing.firstEventMs !== null
                  ? ` · first event ${Math.round(turn.timing.firstEventMs)} ms · verified ${Math.round(turn.timing.verifiedMs)} ms`
                  : ` · verified ${Math.round(turn.timing.verifiedMs)} ms`)}
            </p>
            {cites.length > 0 && (
              <div className="reqCites">
                {cites.map((c, j) => (
                  <button
                    className="reqCite"
                    key={c.source + ":" + c.start}
                    onClick={() => open(c.locator)}
                  >
                    Excerpt {j + 1}
                    <SourceBadge source={c.source} />
                    <span className="sr">
                      Read the cited excerpt in the original message from source{" "}
                      {c.source.slice(0, 12)}
                    </span>
                  </button>
                ))}
              </div>
            )}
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

/** One compact effort control. Each level shows its real per-request budgets;
 * levels the active on-device adapter cannot honor are disabled with the
 * reason at the control (docs/CHAT-INTERACTION.md gate 3). */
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
        aria-label={"Effort: " + spec.label + ", " + spec.maxTokens + " tokens, " + Math.round(spec.timeoutMs / 1000) + " seconds"}
        onClick={() => setOpenMenu((v) => !v)}
      >
        {spec.label} · {spec.maxTokens} tok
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
                <small>
                  {e.maxTokens} tokens · {Math.round(e.timeoutMs / 1000)} s{e.thinking ? " · thinking" : ""}
                </small>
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
  onImportFiles,
}: {
  desk: Overview;
  chat: ChatApi;
  open: (l: Locator) => void;
  onImportFiles: (files: File[]) => Promise<{ imported: string[]; unsupported: string[] }>;
}) {
  const { active } = chat;
  const [plusOpen, setPlusOpen] = useState(false);
  const [note, setNote] = useState("");
  const [caps, setCaps] = useState<EngineCaps | null>(null);
  const [dictation, setDictation] = useState<"idle" | "listening" | "unsupported" | "error">("idle");
  const [micNote, setMicNote] = useState("");
  const turnsRef = useRef<HTMLDivElement>(null);
  const composerRef = useRef<HTMLFormElement>(null);
  useDismiss(plusOpen, setPlusOpen, composerRef);
  const areaRef = useRef<HTMLTextAreaElement>(null);
  const camRef = useRef<HTMLInputElement>(null);
  const photoRef = useRef<HTMLInputElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const recRef = useRef<SpeechRecognitionLike | null>(null);
  const pollRef = useRef<number | null>(null);

  // Native adapter capabilities (Android LiteRT-LM: output cap, thinking
  // switch) drive which effort levels are offered.
  useEffect(() => {
    const host = nativeHost();
    if (!host?.engineState) return;
    const read = () => {
      const s = parseJson<NativeEngineState>(host.engineState!());
      if (s) setCaps({ maxOutputCap: s.maxOutputCap, thinking: s.thinking });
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
    if (el) el.scrollTop = el.scrollHeight;
  }, [active.turns, active.id]);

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
  }

  // Mic: explicit device-only dictation. Prefers the native on-device
  // recognizer bridge (Android SpeechRecognizer); otherwise the Web Speech
  // API where the host provides it; otherwise an explicit unsupported state.
  // Recognized words land in the editable draft and are never sent
  // automatically.
  function startMic() {
    setMicNote("");
    const host = nativeHost();
    if (host?.startDictation && host.speechState) {
      const r = parseJson<{ started?: boolean; error?: string }>(
        host.startDictation(navigator.language || "en-US"),
      );
      if (!r?.started) {
        setDictation("error");
        setMicNote(r?.error ?? "Dictation could not start on this device.");
        return;
      }
      setDictation("listening");
      pollRef.current = window.setInterval(() => {
        const s = parseJson<NativeSpeechState>(host.speechState!());
        if (!s) return;
        if (s.state === "result" && s.text) {
          chat.setDraft(active.id, (active.draft + " " + s.text).trimStart());
          setDictation("idle");
          window.clearInterval(pollRef.current!);
          pollRef.current = null;
        } else if (s.state === "error") {
          setDictation("error");
          setMicNote(s.error ?? "Dictation failed on this device.");
          window.clearInterval(pollRef.current!);
          pollRef.current = null;
        }
      }, 500);
      return;
    }
    const Ctor = (window as unknown as { SpeechRecognition?: SpeechRecognitionCtor; webkitSpeechRecognition?: SpeechRecognitionCtor })
      .SpeechRecognition ??
      (window as unknown as { webkitSpeechRecognition?: SpeechRecognitionCtor }).webkitSpeechRecognition;
    if (!Ctor) {
      setDictation("unsupported");
      setMicNote(
        "Speech-to-text is not available on this host, so nothing was recorded or sent. Type the message instead.",
      );
      return;
    }
    const rec = new Ctor();
    rec.lang = navigator.language || "en-US";
    rec.interimResults = true;
    rec.continuous = false;
    let final = "";
    rec.onresult = (ev) => {
      let interim = "";
      for (const res of ev.results) {
        const t = res[0]?.transcript ?? "";
        if (res.isFinal) final += t;
        else interim += t;
      }
      if (final) chat.setDraft(active.id, (active.draft + " " + final.trim()).trimStart());
      else if (interim)
        chat.setDraft(active.id, (active.draft + " " + interim.trim()).trimStart());
    };
    rec.onerror = (ev) => {
      setDictation("error");
      setMicNote("Dictation error: " + ev.error + ". Nothing was sent.");
    };
    rec.onend = () => {
      recRef.current = null;
      setDictation("idle");
    };
    recRef.current = rec;
    setDictation("listening");
    try {
      rec.start();
    } catch {
      setDictation("error");
      setMicNote("Dictation could not start. Nothing was sent.");
    }
  }
  function stopMic() {
    if (pollRef.current !== null) {
      window.clearInterval(pollRef.current);
      pollRef.current = null;
    }
    recRef.current?.stop();
    recRef.current = null;
    setDictation("idle");
  }

  return (
    <section className="conversation" aria-label="Conversation">
      <div className="turns" ref={turnsRef}>
        {active.turns.length === 0 ? (
          <div className="entryWrap">
            <LandingEntry />
          </div>
        ) : (
          <div className="chatTurns" aria-live="polite">
            {active.turns.map((t) => (
              <TurnView key={t.id} turn={t} desk={desk} open={open} />
            ))}
          </div>
        )}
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
