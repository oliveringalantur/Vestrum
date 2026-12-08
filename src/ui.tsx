import { useEffect, useRef, useState, type ReactNode } from "react";
import { ArrowRight, ArrowUpRight, Mail, MessageSquare, Quote, X } from "lucide-react";
import { nativeHost, parseJson, type NativeEngineState, type NativeModelEntry } from "./nativeHost";
import type {
  AuditItem,
  AuditReport,
  EngineStatus,
  Locator,
  Meta,
  Passage,
  Row,
  Span,
  SplashResult,
} from "./types";
export function date(time: number | null, long = false) {
  return time === null
    ? "Undated"
    : new Intl.DateTimeFormat("en-GB", {
        day: "numeric",
        month: long ? "long" : "short",
        ...(long ? { year: "numeric" as const } : {}),
        timeZone: "Europe/Amsterdam",
      }).format(time * 1000);
}
export function Modal({
  title,
  close,
  children,
}: {
  title: string;
  close: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const d = ref.current!;
    d.showModal();
    return () => d.close();
  }, []);
  return (
    <dialog
      ref={ref}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
      aria-label={title}
    >
      <div className="dialogHead">
        <span className="eyebrow">{title}</span>
        <button aria-label="Close dialog" onClick={close}>
          <X size={19} />
        </button>
      </div>
      {children}
    </dialog>
  );
}
export function SourceRow({ meta, open }: { meta: Meta; open: () => void }) {
  return (
    <button className="sourceRow" onClick={open}>
      <span className="sourceIcon">
        <Mail size={18} />
      </span>
      <span className="sourceWords">
        <small>
          {meta.sender} · {date(meta.time)}
        </small>
        <b>{meta.subject}</b>
      </span>
      <ArrowUpRight size={15} />
    </button>
  );
}
export function ExcerptRow({
  meta,
  passage,
  open,
}: {
  meta: Meta;
  passage: Passage;
  open: () => void;
}) {
  return (
    <button className="sourceRow excerpt" onClick={open}>
      <span className="sourceIcon">
        <Quote size={18} />
      </span>
      <span className="sourceWords">
        <small>
          {meta.subject} · {meta.sender} · {date(meta.time)}
        </small>
        <b className="excerptText">“{passage.text}”</b>
      </span>
      <SourceBadge source={passage.source} />
      <ArrowUpRight size={15} />
      <span className="sr">
        Read excerpt in original from source {passage.source.slice(0, 12)}
      </span>
    </button>
  );
}
// Visible source-identity badge for a claim span: first 12 hex chars of the
// SHA-256 source hash, full hash on hover via title. Hidden from the
// accessibility tree because the button's .sr span already carries it.
export function SourceBadge({ source }: { source: string }) {
  return (
    <span className="srcId" title={source} aria-hidden="true">
      {source.slice(0, 12)}
    </span>
  );
}
export function Claims({
  rows,
  open,
}: {
  rows: Row[];
  open: (span: Span) => void;
}) {
  return (
    <div className="claims">
      {rows.map((row) => (
        <section key={row.field}>
          <div className="claimLabel">
            {row.field}
            <small>
              {row.status === "changed"
                ? "Revised"
                : row.status === "conflict"
                  ? "Unresolved"
                  : "On record"}
            </small>
          </div>
          {row.active.map((s) => (
            <button
              key={s.source + s.start}
              className="citation"
              onClick={() => open(s)}
            >
              {s.value}
              <SourceBadge source={s.source} />
              <ArrowUpRight size={14} />
              <span className="sr">
                Read supporting passage from source {s.source.slice(0, 12)}
              </span>
            </button>
          ))}
          {row.prior.map((s) => (
            <button
              key={s.source + s.start}
              className="prior"
              onClick={() => open(s)}
            >
              Earlier · {s.value}
              <SourceBadge source={s.source} />
              <ArrowUpRight size={13} />
              <span className="sr">
                Read earlier passage from source {s.source.slice(0, 12)}
              </span>
            </button>
          ))}
        </section>
      ))}
    </div>
  );
}
// "Which of my requests still need a reply?" — the audit items grouped
// Open / Uncertain / Answered. Every decision carries an exact citation that
// opens the original with a validated highlight through the existing
// epoch-guarded openCitation -> "resolve" path.
export function RequestsPanel({
  report,
  open,
}: {
  report: AuditReport;
  open: (locator: Locator) => void;
}) {
  const groups: [label: string, status: AuditItem["status"], chip: string][] = [
    ["Open", "unresolved", "chip-open"],
    ["Uncertain", "uncertain", "chip-uncertain"],
    ["Answered", "answered", "chip-answered"],
  ];
  return (
    <>
      <div className="eyebrow excerptHead">
        <span className="rule" />
        Requests
      </div>
      <p className="excerptNote">
        Which of my requests still need a reply? Open a citation to read the
        exact sentence in the original message. Only reviewed correspondence
        is audited.
      </p>
      {!report.items.length && <p>No requests among reviewed sources.</p>}
      {groups.map(([label, status, chip]) => {
        const items = report.items.filter((i) => i.status === status);
        if (!items.length) return null;
        return (
          <section className="reqGroup" key={status} aria-label={label}>
            <div className="reqGroupHead">
              {label} · {items.length}
            </div>
            {items.map((item) => {
              const t = report.threads.find((x) => x.key === item.thread);
              const subject = t?.subjects[0] ?? item.thread;
              const who = t ? t.participants.join(", ") : "";
              return (
                <div
                  className="sourceRow requestRow"
                  key={item.thread + ":" + item.request.source + ":" + item.request.start}
                >
                  <span className="sourceIcon">
                    <MessageSquare size={18} />
                  </span>
                  <span className="sourceWords">
                    <small>
                      {subject} · {who}
                    </small>
                    <b className="excerptText">“{item.request.text}”</b>
                    <span className="reqMeta">
                      <span className={"chip " + chip}>{label}</span>
                      <small>{item.reason}</small>
                    </span>
                    <span className="reqCites">
                      <button
                        className="reqCite"
                        onClick={() => open(item.request.locator)}
                      >
                        Request
                        <ArrowUpRight size={13} />
                        <span className="sr">
                          Read the request in the original message
                        </span>
                      </button>
                      {item.answers.map((a, i) => (
                        <button
                          className="reqCite"
                          key={a.source + ":" + a.start}
                          onClick={() => open(a.locator)}
                        >
                          {item.answers.length > 1 ? "Reply " + (i + 1) : "Reply"}
                          <ArrowUpRight size={13} />
                          <span className="sr">
                            Read the reply in the original message
                          </span>
                        </button>
                      ))}
                    </span>
                  </span>
                </div>
              );
            })}
          </section>
        );
      })}
    </>
  );
}

// Clean, human-facing model name for any pinned engine id. End users never
// see raw runtime identifiers: the `litertlm/`/`llamacpp/` prefix, the file
// name and the `@sha256:<64 hex>` provenance digest are stripped (the exact
// SHA-256 verification still runs silently under the hood in Rust and the
// native manifest). Known checkpoints get their product names.
export function modelDisplayName(model: string): string {
  if (!model) return "";
  let name = model;
  const at = name.indexOf("@sha256:");
  if (at >= 0) name = name.slice(0, at);
  const slash = name.lastIndexOf("/");
  if (slash >= 0) name = name.slice(slash + 1);
  if (/LFM3-1\.7B-QAD-Q4_0/i.test(name)) return "LFM-3-1.7B-QAT";
  if (/LFM3-1\.7B_int8_ekv4096/i.test(name)) return "LFM3-1.7B-q8";
  if (/LFM3-1\.7B_mixed_int4/i.test(name)) return "LFM3-1.7B-int4";
  if (name.endsWith(".gguf")) name = name.slice(0, -".gguf".length);
  else if (name.endsWith(".litertlm")) name = name.slice(0, -".litertlm".length);
  const colon = name.indexOf(":");
  if (colon >= 0) name = name.slice(0, colon);
  return name;
}

// On-device engine panel: engine status plus the verified result of
// the last question. Citations open through the epoch-guarded resolve path,
// exactly like every other evidence-bearing action in the app. The status
// line shows calm copy only — never the runtime name, its address, or any
// raw hash.
export function SplashPanel({
  engine,
  splash,
  onRecheck,
  onRoute,
  open,
}: {
  engine: EngineStatus | null;
  splash: {
    q: string;
    phase: "busy" | "done" | "error";
    result?: SplashResult;
    error?: string;
  } | null;
  onRecheck: () => void;
  onRoute: (q: string) => void;
  open: (locator: Locator) => void;
}) {
  const statusText =
    engine?.state === "ready"
      ? "Ready · " + modelDisplayName(engine.model ?? "")
      : engine?.state === "disabled"
        ? "Off · the app is not hosted on this device, so no inference runs"
        : engine
          ? "Unavailable" + (engine.detail ? " · " + engine.detail : "")
          : "Checking…";
  const result = splash?.result;
  return (
    <>
      {/* Visible text stays clean and human-readable (never the runtime
          name, address or hash); the exact pinned model identity is exposed
          only through data-model for strict automated verification. */}
      <p className="splashStatus" role="status" data-model={engine?.model ?? ""}>
        <span className="rule" />
        On-device model · {statusText}
        <button className="textLink" onClick={onRecheck}>
          Recheck
        </button>
      </p>
      {splash?.phase === "busy" && (
        <p role="status" className="searchStatus">
          Asking the on-device engine…
        </p>
      )}
      {splash && splash.phase !== "busy" && (
        <section
          className={
            "answer panel splashResult" + (result ? " " + result.status : "")
          }
          aria-live="polite"
          data-model={result?.model ?? ""}
        >
          <div className="eyebrow">
            <span className="dot" />
            {result
              ? "On-device model · " +
                modelDisplayName(result.model) +
                " · " +
                result.status
              : "On-device model · no result"}
          </div>
          <h2>{splash.q}</h2>
          {splash.phase === "error" ? (
            <p role="alert">
              {splash.error} Deterministic search and original inspection below
              still work offline.
            </p>
          ) : (
            result && (
              <>
                {result.status === "answered" && (
                  <p className="splashAnswer">“{result.answer}”</p>
                )}
                {result.status === "abstain" && (
                  <p>
                    The on-device model could not establish that from the
                    reviewed excerpts. {result.reason}
                  </p>
                )}
                {result.status === "ambiguous" && (
                  <p>
                    The reviewed excerpts disagree, so no single value is
                    asserted. {result.reason}
                  </p>
                )}
                {result.status === "stale" && <p>{result.reason}</p>}
                {result.status === "rejected" && (
                  <p role="alert">Engine reply rejected: {result.reason}</p>
                )}
                {result.citations.length > 0 && (
                  <div className="reqCites">
                    {result.citations.map((c, i) => (
                      <button
                        key={c.source + ":" + c.start}
                        className="reqCite"
                        onClick={() => open(c.locator)}
                      >
                        Excerpt {i + 1}
                        <SourceBadge source={c.source} />
                        <ArrowUpRight size={13} />
                        <span className="sr">
                          Read the cited excerpt in the original message from
                          source {c.source.slice(0, 12)}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
                {result.status === "answered" && result.reason && (
                  <small>{result.reason}</small>
                )}
              </>
            )
          )}
          {splash && (
            <button className="textLink" onClick={() => onRoute(splash.q)}>
              Search passages for this question <ArrowRight size={14} />
            </button>
          )}
        </section>
      )}
    </>
  );
}

// Native on-device model picker (Android host only). Renders only when the
// host exposes the on-device engine bridge; in a browser this is inert and
// nothing below appears. The host lists staged model files (.litertlm and
// .gguf), verifies each against its provenance manifest (SHA-256) before
// loading, and reports the pinned identity the Rust core then trusts. The
// picker shows clean model names only (raw file names and hashes stay off
// the UI); "Choose model folder" stays as the secondary action.
export function NativeModelPicker({
  onEngineChanged,
}: {
  onEngineChanged: () => void;
}) {
  const host = nativeHost();
  const supported = Boolean(
    host?.listModels && host?.engineState && host?.selectModel,
  );
  const [models, setModels] = useState<NativeModelEntry[] | null>(null);
  const [state, setState] = useState<NativeEngineState | null>(null);
  const [note, setNote] = useState("");
  const lastState = useRef<string | null>(null);
  useEffect(() => {
    if (!supported) return;
    let alive = true;
    const read = () => {
      if (!alive || !host) return;
      setModels(parseJson<NativeModelEntry[]>(host.listModels!()) ?? []);
      setState(parseJson<NativeEngineState>(host.engineState!()));
    };
    read();
    const t = setInterval(read, 1500);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [supported, host]);
  useEffect(() => {
    const s = state?.state ?? null;
    if (s && s !== lastState.current && (s === "ready" || s === "error")) {
      lastState.current = s;
      onEngineChanged();
    }
  }, [state, onEngineChanged]);
  if (!supported || !host) return null;
  const loading = state?.state === "loading";
  return (
    <div className="modelPicker">
      <h2>On-device model</h2>
      <p className="splashStatus">
        {state?.state === "ready"
          ? "Ready · " + modelDisplayName(state.model ?? "")
          : state?.state === "loading"
            ? "Loading " + modelDisplayName(state.file ?? "model") + "…"
            : state?.state === "error"
              ? "Error · " + (state.error ?? "the on-device model failed to load")
              : "No model loaded"}
      </p>
      <button
        className="textLink"
        onClick={() => {
          setNote("");
          host.pickModelFolder?.();
        }}
      >
        Choose model folder (e.g. Download/Vestrum)
      </button>
      {models && models.length === 0 && (
        <p>No model files in the granted folder yet.</p>
      )}
      {models && models.length > 0 && (
        <div role="radiogroup" aria-label="On-device model">
          {models.map((m) => {
            const label = m.display ?? modelDisplayName(m.name);
            const active = m.active && state?.state === "ready";
            return (
              <button
                key={m.name}
                type="button"
                role="radio"
                aria-checked={active}
                className="tierRow modelRow"
                disabled={loading || active}
                onClick={() => {
                  setNote("");
                  const r = parseJson<{ started?: boolean; error?: string }>(
                    host.selectModel!(m.name),
                  );
                  if (r?.error) setNote(r.error);
                  else if (!r?.started) setNote("The host did not start the load.");
                }}
              >
                <span className="dot" />
                <b>{label}</b>
                <small>
                  {(m.size / 1048576).toFixed(0)} MB
                  {m.pinned ? " · verified" : " · not in the pinned manifest"}
                  {active ? " · active" : ""}
                </small>
              </button>
            );
          })}
        </div>
      )}
      {note && <p role="alert">{note}</p>}
    </div>
  );
}
