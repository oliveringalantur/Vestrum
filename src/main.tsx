import { useLibrarySearch } from "./useLibrarySearch";
import { useState, useEffect, useRef } from "react";
import { createRoot } from "react-dom/client";
import {
  ArrowLeft,
  ArrowRight,
  ArrowUpRight,
  BookOpen,
  CalendarDays,
  ChevronDown,
  ChevronRight,
  Feather,
  FileStack,
  FolderOpen,
  PanelLeft,
  Search,
  ShieldCheck,
  TrainFront,
  Wallet,
  Bookmark,
} from "lucide-react";
import "@fontsource/spectral/latin-400.css";
import "@fontsource/spectral/latin-400-italic.css";
import "@fontsource/spectral/latin-500.css";
import "@fontsource/spectral/latin-600.css";
import "@fontsource/spectral/latin-700.css";
import "./style.css";
import { call } from "./client";
import { askEngine, engineStatus, syncEnginePin } from "./splash";
import { initVisualViewport } from "./useVisualViewport";
import {
  Claims,
  ExcerptRow,
  Modal,
  NativeModelPicker,
  RequestsPanel,
  SourceRow,
  SplashPanel,
  modelDisplayName,
} from "./ui";
import { SourceReader } from "./SourceReader";
import { Chat } from "./Chat";
import { Drawer, type DrawerPage } from "./Drawer";
import { useChat } from "./chatState";
import { Vault } from "./Vault";
import {
  bundledAccountCount,
  bundledSeedingAvailable,
  clearPersistedVault,
  decodeBase64,
  deletePersistedSource,
  loadPersistedEmls,
  markPersistedActive,
  savePersistedEml,
  seedBundledBatch,
  setPersistedReviewed,
  vaultPersistenceActive,
  type BundledSeedItem,
} from "./vaultPersistence";
import type {
  Answer,
  AuditReport,
  EngineStatus,
  FileRecord,
  Locator,
  Original,
  Overview,
  Passage,
  PassageSpan,
  Span,
  SplashResult,
} from "./types";

type Page = "Chat" | "Intelligence" | "Life" | "Knowledge" | "Vault";
const subtitles: Record<Page, string> = {
  Chat: "",
  Intelligence: "Read the latest changes in your correspondence.",
  Life: "Journeys, reservations and commitments from your sources.",
  Knowledge: "Inspect the correspondence behind your files.",
  Vault: "Manage your sources and carry them with you.",
};
const titles: Record<Page, string> = {
  Chat: "Chat",
  Intelligence: "The intelligence desk",
  Life: "Your open files",
  Knowledge: "Source library",
  Vault: "Your private vault",
};
const prompts: Record<string, string> = {
  Departure: "When do I leave?",
  Platform: "Which platform do I need?",
  Baggage: "What can I bring?",
  "Check-in": "When can I check in?",
  Deadline: "When is it due?",
  Amount: "What amount is on record?",
};
// Default boot loads the bundled Clinton email archive (public archive
// transcriptions); the 6 synthetic Alpine train fixtures load only on the
// explicit `?fixture=sample` query used by the synthetic e2e/gold tests.
//
// On the Android desk, when the native host persists an encrypted vault and
// it already holds user-imported mail (`vaultLoadPersisted` ready with
// items), boot restores THAT vault instead of the bundled demo archive: the
// WASM desk is cleared, every persisted .eml is re-imported (decoding its
// base64 raw bytes through the same Rust import path) and its exact
// persisted `reviewed` flag is re-applied. The vault fingerprint then matches
// the restored (id, reviewed) set, so vault-scoped chat threads in
// `vestrum.chat.v1` rehydrate automatically too. In a plain browser — or
// with an empty persisted vault (fresh install / after Clear session) — the
// boot is exactly the previous behavior.
//
// When the boot loaded the bundled archive instead (`vaultKind ===
// "clinton"`) and the native host can seed the bundled account
// (`vaultSeedBundled` present), the archive sources' exact raw .eml bytes are
// mirrored into the native "bundled-clinton" account of the encrypted vault
// in the background — non-blocking, in bounded batches, and only when
// `vaultStatus` does not already report the account as fully populated — so
// the on-device hybrid vault search covers the bundled archive too. That
// account is never returned by `vaultLoadPersisted` and never wiped by
// Clear session, so user-import semantics stay 100% intact; in a plain
// browser nothing here runs and behavior is unchanged.
const BUNDLED_SEED_BATCH = 24;
async function seedBundledArchiveOnDevice(ov: Overview): Promise<void> {
  if (!bundledSeedingAvailable()) return;
  try {
    const total = ov.sources.length;
    if (total === 0) return;
    // Skip seeding completely when the bundled account already holds every
    // booted source (e.g. every launch after the first).
    const already = bundledAccountCount();
    if (already !== null && already >= total) return;
    for (let start = 0; start < ov.sources.length; start += BUNDLED_SEED_BATCH) {
      const batch: BundledSeedItem[] = [];
      for (const s of ov.sources.slice(start, start + BUNDLED_SEED_BATCH)) {
        try {
          const orig = await call("read", s.id);
          batch.push({
            external_id: s.id,
            raw_eml_base64: orig.eml,
            reviewed: s.reviewed,
          });
        } catch {
          // One unreadable source must not block the rest of the batch.
        }
      }
      if (batch.length > 0) seedBundledBatch(batch);
    }
  } catch {
    // Best-effort mirror; chat retrieval hints simply stay empty without it.
  }
}
const boot: Promise<Overview> = (async () => {
  const mode =
    new URLSearchParams(window.location.search).get("fixture") === "sample"
      ? "sample"
      : "clinton";
  const persisted = loadPersistedEmls();
  if (persisted && persisted.ready && persisted.items.length > 0) {
    await call("clear");
    for (const item of persisted.items) {
      try {
        const before = new Set((await call("overview")).sources.map((s) => s.id));
        await call("ingest", decodeBase64(item.raw_eml_base64), false);
        for (const s of (await call("overview")).sources) {
          if (!before.has(s.id) && item.reviewed) await call("review", s.id, true);
        }
      } catch {
        // A single unreadable persisted message must not block the rest.
      }
    }
    markPersistedActive();
    return call("overview");
  }
  const ov = await call("boot", mode);
  // Bundled archive on the Android host: seed the encrypted bundled account
  // in the background (non-blocking; after the boot has rendered).
  if (ov.vaultKind === "clinton") void seedBundledArchiveOnDevice(ov);
  return ov;
})();
const findSources = (query: string) => call("search", query);
const findPassages = (query: string) => call("passages", query);
function App() {
  const [desk, setDesk] = useState<Overview | null>(null),
    [page, setPage] = useState<Page>("Chat"),
    [key, setKey] = useState(""),
    [tier, setTier] = useState(false),
    [tierNote, setTierNote] = useState(""),
    [drawer, setDrawer] = useState(false);
  // Vault epoch: bumped whenever the owning vault is replaced (clear /
  // restore / fresh boot). Chat history is bound to it — threads from a
  // replaced vault are dropped, never shown against the new vault.
  const [vaultEpoch, setVaultEpoch] = useState(1);
  // Chat history is bound to the owning vault: threads are persisted under a
  // fingerprint of the current source set (id + review flag), so a replaced
  // vault discards them and they never leak across vaults.
  const chat = useChat(vaultEpoch, desk?.sources ?? null);
  const drawerOpenRef = useRef(false);
  drawerOpenRef.current = drawer;
  const restoreFocusRef = useRef<HTMLElement | null>(null);
  const [reader, setReader] = useState<{
      source: Original;
      span?: PassageSpan;
    } | null>(null),
    [q, setQ] = useState(""),
    [answer, setAnswer] = useState<{ q: string; data: Answer } | null>(null),
    [opened, setOpened] = useState(false);
  const [error, setError] = useState(""),
    [search, setSearch] = useState("");
  const [searchMode, setSearchMode] = useState<
    "sources" | "passages" | "requests" | "ask"
  >("sources"),
    [pq, setPq] = useState(""),
    [selectQuery, setSelectQuery] = useState(false);
  const [audit, setAudit] = useState<AuditReport | null>(null);
  const [reviewOnly, setReviewOnly] = useState(false);
  // Instant client-side filter over the displayed source list (Sources and Awaiting
  // review alike): matches subject, sender name or address, never leaves the device.
  const [sourceFilter, setSourceFilter] = useState("");
  const [asking, setAsking] = useState(false);
  // On-device Splash engine state: status plus the last verified ask.
  const [engine, setEngine] = useState<EngineStatus | null>(null);
  const [aq, setAq] = useState("");
  const [splash, setSplash] = useState<{
    q: string;
    phase: "busy" | "done" | "error";
    result?: SplashResult;
    error?: string;
  } | null>(null);
  const splashSeq = useRef(0);
  const resultRef = useRef<HTMLElement>(null),
    inputRef = useRef<HTMLInputElement>(null),
    libRef = useRef<HTMLInputElement>(null),
    readerEpoch = useRef(0);
  useEffect(() => {
    boot.then(setDesk).catch((e) => setError(String(e)));
  }, []);
  // Track the real visual viewport so the composer rides above the actual
  // IME (adjustResize on Android, resizes-content in Chrome) — no fake
  // keyboard, and fold/rotation keep the draft.
  useEffect(() => initVisualViewport(), []);
  const refresh = async () => {
    // A new desk generation invalidates any citation still being resolved.
    readerEpoch.current += 1;
    setDesk(await call("overview"));
    setAnswer(null);
    setSplash(null);
  };
  // Composer attachments: permitted imports (EML/mbox) go through the same
  // ingest path as Vault; anything else is disclosed as unsupported and never
  // claimed as evidence or transmitted. Imported mail still starts UNREVIEWED
  // (it cannot support answers until the user inspects and includes it), so
  // the newly imported, still-unreviewed source ids are returned as `pending`
  // for the composer's one-tap "Review imported source" action.
  const importFiles = async (files: File[]) => {
    const before = new Set((await call("overview")).sources.map((s) => s.id));
    const imported: string[] = [];
    const unsupported: string[] = [];
    for (const f of files) {
      const mail =
        /\.(eml|mbox)$/i.test(f.name) || /rfc822|mbox/i.test(f.type || "");
      if (!mail) {
        unsupported.push(f.name);
        continue;
      }
      if (f.size > 8 * 1024 * 1024) {
        unsupported.push(f.name + " (over the 8 MiB import limit)");
        continue;
      }
      const n = await call(
        "ingest",
        new Uint8Array(await f.arrayBuffer()),
        /\.mbox$/i.test(f.name) || /mbox/i.test(f.type || ""),
      );
      imported.push(n > 0 ? f.name : f.name + " (already present)");
    }
    await refresh();
    const after = await call("overview");
    const pending = after.sources
      .filter((s) => !before.has(s.id) && !s.reviewed)
      .map((s) => s.id);
    // Mirror every newly imported user message into the encrypted on-device
    // vault (Android only; a no-op in a plain browser). The exact
    // Rust-assigned source id is the external id, and each message's exact
    // raw bytes come from the desk's own read() (base64 of the raw .eml),
    // so mbox splits are persisted message-by-message. Bundled demo/sample
    // sources never pass through here and are NOT persisted.
    if (vaultPersistenceActive()) {
      for (const id of pending) {
        try {
          savePersistedEml(id, (await call("read", id)).eml, false);
        } catch {
          // Persistence is best-effort; the in-RAM import already succeeded.
        }
      }
    }
    return { imported, unsupported, pending };
  };
  function openDrawer() {
    if (drawerOpenRef.current) return;
    setDrawer(true);
    history.pushState({ vestrumDrawer: true }, "");
  }
  function closeDrawer() {
    setDrawer(false);
    if (history.state && (history.state as { vestrumDrawer?: boolean }).vestrumDrawer)
      history.back();
    // Back, Escape, backdrop and the return control all land on the same
    // draft/thread; focus returns to whatever had it before the drawer.
    const target = restoreFocusRef.current;
    restoreFocusRef.current = null;
    setTimeout(() => target?.focus(), 0);
  }
  useEffect(() => {
    const onPop = () => {
      if (drawerOpenRef.current) setDrawer(false);
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);
  const libraryActive = page === "Knowledge" && !reviewOnly;
  const askActive = libraryActive && searchMode === "ask";
  // The source list (reviewed or awaiting review) is on screen: the single
  // search bar then also carries the instant local filter field inline,
  // instead of a second stacked search box below the controls.
  const sourceListView = reviewOnly || searchMode === "sources";
  const sourceQuery =
    libraryActive && searchMode === "sources" ? search.trim() : "";
  const passageQuery =
    libraryActive && searchMode === "passages" ? pq.trim() : "";
  const requestsActive = libraryActive && searchMode === "requests";
  const requestFilter = requestsActive ? search.trim() : "";
  const sourceResult = useLibrarySearch(desk, sourceQuery, findSources);
  const passageResult = useLibrarySearch(desk, passageQuery, findPassages);
  // The Requests mode audits reviewed correspondence on every desk
  // generation (import, review, removal) and thread filter. The previous
  // report stays rendered until the new one arrives; its citations still go
  // through the epoch-guarded resolve path, which fails closed.
  useEffect(() => {
    if (!desk || !requestsActive) {
      setAudit(null);
      return;
    }
    let current = true;
    call("audit", requestFilter, "all questions").then(
      (r) => {
        if (current) setAudit(r);
      },
      (e) => {
        if (current) setError(String(e));
      },
    );
    return () => {
      current = false;
    };
  }, [desk, requestsActive, requestFilter]);
  // Engine status is polled when the Ask mode (or the tier sheet) opens and
  // after every ask — never on boot, so offline browsing stays untouched.
  useEffect(() => {
    if (askActive || tier) void engineStatus().then(setEngine);
  }, [askActive, tier]);
  async function askSplash(question: string) {
    const q = question.trim();
    if (!q) return;
    const seq = ++splashSeq.current;
    setSplash({ q, phase: "busy" });
    setAq("");
    const outcome = await askEngine(q, "default");
    if (seq !== splashSeq.current) return; // superseded by a newer ask
    if ("result" in outcome) setSplash({ q, phase: "done", result: outcome.result });
    else setSplash({ q, phase: "error", error: outcome.error });
    void engineStatus().then((s) => {
      if (seq === splashSeq.current) setEngine(s);
    });
  }
  const hits = sourceResult?.rows ?? [];
  const searching = Boolean(passageQuery && !passageResult);
  // An abstention route drops the question into the passage box, selected so
  // the user can edit or replace it immediately.
  useEffect(() => {
    if (selectQuery && page === "Knowledge" && searchMode === "passages") {
      libRef.current?.focus();
      libRef.current?.select();
      setSelectQuery(false);
    }
  }, [selectQuery, page, searchMode, pq]);
  useEffect(() => {
    if (answer)
      resultRef.current?.scrollIntoView({
        block: "nearest",
        behavior: "smooth",
      });
  }, [answer]);
  useEffect(() => {
    function focus(e: KeyboardEvent) {
      if (
        e.key === "/" &&
        (page === "Intelligence" || page === "Knowledge") &&
        !document.querySelector("dialog[open]") &&
        !(e.target instanceof HTMLInputElement)
      ) {
        e.preventDefault();
        if (page === "Intelligence") inputRef.current?.focus();
        else libRef.current?.focus();
      }
    }
    window.addEventListener("keydown", focus);
    return () => window.removeEventListener("keydown", focus);
  }, [page]);
  const file = desk?.files.find((f) => f.key === key) ?? desk?.files[0];
  function navigate(p: Page) {
    // Navigation while a citation resolves makes that response obsolete.
    readerEpoch.current += 1;
    setPage(p);
    setOpened(false);
    setSplash(null);
    setDrawer(false);
    if (history.state && (history.state as { vestrumDrawer?: boolean }).vestrumDrawer)
      history.back();
    window.scrollTo(0, 0);
  }
  function drawerNavigate(p: DrawerPage) {
    navigate(p);
  }
  function select(f: FileRecord) {
    setKey(f.key);
    setAnswer(null);
    setQ("");
    setOpened(false);
    navigate("Intelligence");
  }
  // Reader epoch: every action that opens, closes or replaces the reader
  // bumps it. An in-flight worker response whose captured epoch no longer
  // matches is obsolete and is dropped, so a delayed response can never
  // reopen or replace the current reader after exclusion, removal,
  // navigation or another open.
  async function read(id: string) {
    const epoch = ++readerEpoch.current;
    try {
      const source = await call("read", id);
      if (epoch !== readerEpoch.current) return;
      setReader({ source });
    } catch (e) {
      if (epoch === readerEpoch.current) setError(String(e));
    }
  }
  // Evidence-bearing clicks (claim citations and passage excerpts) resolve
  // their versioned locator against the current reviewed source in the
  // worker: a stale, excluded or removed source fails closed there instead
  // of opening an unvalidated highlight. Deliberate source browsing,
  // including unreviewed mail awaiting review, stays on read() above.
  async function openCitation(locator: Locator) {
    const epoch = ++readerEpoch.current;
    try {
      const r = await call("resolve", JSON.stringify(locator));
      if (epoch !== readerEpoch.current) return;
      setReader({
        source: { meta: r.meta, body: r.body, eml: r.eml },
        span: r.span,
      });
    } catch (e) {
      if (epoch === readerEpoch.current) setError(String(e));
    }
  }
  function openPassage(p: Passage) {
    void openCitation(p.locator);
  }
  function routeToPassages(query: string) {
    setSearchMode("passages");
    setPq(query);
    setSelectQuery(true);
    navigate("Knowledge");
  }
  async function ask(question: string) {
    if (!file || !question.trim() || asking) return;
    setAsking(true);
    try {
      const data = await call("query", file.key, question, "On phone");
      setAnswer({ q: question.trim(), data });
      setQ("");
    } catch (e) {
      setError(String(e));
    } finally {
      setAsking(false);
    }
  }
  const spanOpen = (s: Span) => void openCitation(s.locator);
  const shown = desk?.sources.filter((s) => s.reviewed) ?? [];
  const livePassages = passageResult?.rows ?? [];
  const suggestion = file?.rows.find((r) => r.status === "changed")
    ? "What changed?"
    : "Show all details";
  const samples = file
    ? [
        suggestion,
        ...file.rows
          .filter((r) => r.field !== "Route")
          .map((r) => prompts[r.field] ?? r.field),
      ].slice(0, 3)
    : [];
  const isAlpine =
    file?.key === "reservations@example.test · ALP-204" &&
    file.title === "The Alpine passage";
  const reviewed = desk?.sources.filter((s) => !s.reviewed) ?? [];
  // The source list currently on screen (reviewed view, awaiting-review view, or the
  // server-search hits), before the local filter is applied.
  const sourceListBase = reviewOnly ? reviewed : search.trim() ? hits : shown;
  const sourceFilterQ = sourceFilter.trim().toLowerCase();
  const sourceList = !sourceFilterQ
    ? sourceListBase
    : sourceListBase.filter(
        (s) =>
          s.subject.toLowerCase().includes(sourceFilterQ) ||
          s.sender.toLowerCase().includes(sourceFilterQ) ||
          s.address.toLowerCase().includes(sourceFilterQ),
      );
  return (
    <>
      <div className="app">
      <header className="topbar">
        <button
          className="iconBtn drawerBtn"
          aria-label="Open chat history and workspaces"
          aria-expanded={drawer}
          aria-haspopup="dialog"
          onClick={openDrawer}
        >
          <PanelLeft size={20} aria-hidden="true" />
          <span className="drawerBtnLabel">Chat</span>
          <ChevronDown size={14} className="drawerBtnChevron" aria-hidden="true" />
        </button>
        <button
          className="tier"
          onClick={() => {
            setTierNote("");
            setTier(true);
          }}
          aria-haspopup="dialog"
        >
          <span className="dot" />
          On phone
          <ChevronDown size={14} />
        </button>
      </header>
      <main className={page === "Chat" ? "chatStage" : undefined}>
        {page !== "Chat" && <div className="pageIntro">
          <div>
            <div className="eyebrow imprint">
              <span className="rule" />
              <button className="backToChat" onClick={() => navigate("Chat")}>
                <ArrowLeft size={13} /> Chat
              </button>
              <span aria-hidden="true"> · </span>
              {page === "Intelligence"
                ? desk?.vaultKind === "sample"
                  ? "Sample correspondence"
                  : desk?.vaultKind === "clinton"
                    ? "Clinton email archive"
                    : "Personal correspondence"
                : page}
            </div>
            <h1>{titles[page]}</h1>
            <p>{subtitles[page]}</p>
          </div>
          {desk && (
            <div className="edition">
              <BookOpen size={16} />
              <span>{desk.sources.length} sources in session</span>
            </div>
          )}
        </div>
        }
        {desk && <div className="chatHost" hidden={page !== "Chat"}><Chat desk={desk} chat={chat} open={openCitation} onOpenSource={read} onImportFiles={importFiles} /></div>}
        {error && (
          <p role="alert">
            {error} <button onClick={() => setError("")}>Dismiss</button>
          </p>
        )}
        {!desk && !error && <p>Opening local desk…</p>}
        {desk && page === "Intelligence" && (
          <>
            <div className="deskGrid">
              <div>
                <section
                  className={"feature " + (isAlpine ? "illustrated" : "")}
                  aria-label="Featured file"
                >
                  {isAlpine && (
                    <img src="/art/alpine-rail.webp" alt="" className="plate" />
                  )}
                  <div className="featureCopy">
                    <div className="eyebrow">
                      <Bookmark size={14} /> Featured file
                    </div>
                    <h2>
                      {file?.title ??
                        (desk.sources.length > 0
                          ? "Your vault is ready in Chat"
                          : "An empty desk")}
                    </h2>
                    <p>
                      {file
                        ? (file.rows.find(
                            (r) =>
                              r.field === "Route" && r.status !== "conflict",
                          )?.active[0]?.value ?? file.sender)
                        : desk.sources.length > 0
                          ? `${desk.sources.length} sources in session — no structured booking references detected yet. Ask about them in Chat or browse originals in Knowledge.`
                          : "Import a message in Vault to begin."}
                    </p>
                    {file ? (
                      <button
                        className="openFile"
                        onClick={() => {
                          readerEpoch.current += 1;
                          setOpened(true);
                        }}
                      >
                        Read file <ArrowRight size={15} />
                      </button>
                    ) : (
                      desk.sources.length > 0 && (
                        <div className="featureActions">
                          <button
                            className="openFile"
                            onClick={() => navigate("Chat")}
                          >
                            Ask in Chat <ArrowRight size={15} />
                          </button>
                          <button
                            className="textLink"
                            onClick={() => navigate("Knowledge")}
                          >
                            Browse originals in Knowledge <ArrowRight size={14} />
                          </button>
                        </div>
                      )
                    )}
                  </div>
                  {file && (
                    <div className="featureFoot">
                      <span>
                        <FileStack size={14} />
                        {file.count} {file.count === 1 ? "source" : "sources"}
                      </span>
                      <span>{file.reference}</span>
                    </div>
                  )}
                </section>
                <section className="quill">
                  <div className="sectionTitle">
                    <Feather size={20} />
                    <h2>Ask your file</h2>
                  </div>
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      void ask(q);
                    }}
                  >
                    <input
                      ref={inputRef}
                      value={q}
                      maxLength={500}
                      onChange={(e) => setQ(e.target.value)}
                      aria-label="Question"
                      disabled={!file}
                      placeholder={
                        file
                          ? "Ask about " +
                            file.title.replace(/^The /i, "the ") +
                            "…"
                          : "Choose a file first"
                      }
                    />
                    <button
                      className="send"
                      disabled={asking || !q.trim() || !file}
                      aria-label="Ask question"
                    >
                      <b>V</b>
                    </button>
                  </form>
                  <div className="prompts">
                    {samples.map((s) => (
                      <button disabled={asking} key={s} onClick={() => ask(s)}>
                        {s}
                        <ArrowUpRight size={12} />
                      </button>
                    ))}
                  </div>
                </section>
                {answer && (
                  <section
                    className="answer panel"
                    ref={resultRef}
                    aria-live="polite"
                  >
                    <div className="eyebrow">
                      <span className="dot" />
                      Answered locally · Extractive rules
                    </div>
                    <h2>{answer.q}</h2>
                    {answer.data.status === "insufficient" ? (
                      <>
                        <p>
                          I couldn’t establish that from this file. Ask for a
                          listed field, or look for the exact words in your
                          sources.
                        </p>
                        <button
                          className="textLink"
                          onClick={() => routeToPassages(answer.q)}
                        >
                          Search passages for this question
                          <ArrowRight size={14} />
                        </button>
                      </>
                    ) : (
                      <>
                        {answer.data.status === "conflict" && (
                          <p>
                            The sources disagree. Both passages are available
                            below.
                          </p>
                        )}
                        <Claims rows={answer.data.rows} open={spanOpen} />
                      </>
                    )}
                  </section>
                )}
              </div>
              <aside>
                <div className="sideHead">
                  <div className="eyebrow">From the archive</div>
                  <h2>Recent sources</h2>
                </div>
                {shown.slice(0, 3).map((s) => (
                  <SourceRow key={s.id} meta={s} open={() => read(s.id)} />
                ))}
                {!shown.length && <p>No reviewed sources.</p>}
                <button
                  className="textLink"
                  onClick={() => navigate("Knowledge")}
                >
                  Open source library <ArrowRight size={14} />
                </button>
                <div className="localNote">
                  <ShieldCheck size={20} />
                  <div>
                    <b>On-device processing</b>
                    <p>Your questions and sources stay in this session.</p>
                  </div>
                </div>
              </aside>
            </div>
            {desk.files.length > 1 && (
              <section className="otherFiles">
                <div className="sectionTitle">
                  <h2>Other open files</h2>
                  <button className="textLink" onClick={() => navigate("Life")}>
                    View all <ArrowRight size={14} />
                  </button>
                </div>
                <div className="fileTiles">
                  {desk.files
                    .filter((f) => f.key !== file?.key)
                    .slice(0, 3)
                    .map((f) => (
                      <FileTile key={f.key} f={f} action={() => select(f)} />
                    ))}
                </div>
              </section>
            )}
          </>
        )}
        {desk && page === "Life" && (
          <div className="fileTiles">
            {desk.files.map((f) => (
              <FileTile key={f.key} f={f} action={() => select(f)} />
            ))}
            {!desk.files.length && (
              <p>
                {desk.sources.length > 0
                  ? `No structured journeys or bookings found across your ${desk.sources.length} sources yet.`
                  : "No reviewed correspondence contains a supported reference."}
              </p>
            )}
          </div>
        )}
        {desk && page === "Knowledge" && (
          <section className="library">
            <div className="libraryControls">
              <div className="searchGroup">
                <div
                  className="modeToggle"
                  role="group"
                  aria-label="Search mode"
                >
                  <button
                    aria-pressed={searchMode === "sources"}
                    onClick={() => setSearchMode("sources")}
                  >
                    Sources
                  </button>
                  <button
                    aria-pressed={searchMode === "passages"}
                    onClick={() => setSearchMode("passages")}
                  >
                    Passages
                  </button>
                  <button
                    aria-pressed={searchMode === "requests"}
                    onClick={() => setSearchMode("requests")}
                  >
                    Requests
                  </button>
                  <button
                    aria-pressed={searchMode === "ask"}
                    onClick={() => setSearchMode("ask")}
                  >
                    Ask
                  </button>
                </div>
                {searchMode === "ask" ? (
                  <form
                    className="search"
                    onSubmit={(e) => {
                      e.preventDefault();
                      void askSplash(aq);
                    }}
                  >
                    <Search size={16} />
                    <input
                      aria-label="Ask the on-device engine"
                      value={aq}
                      maxLength={500}
                      disabled={reviewOnly}
                      placeholder="Ask a question about your reviewed mail…"
                      onChange={(e) => setAq(e.target.value)}
                    />
                    <button
                      className="send"
                      aria-label="Ask engine"
                      disabled={!aq.trim() || splash?.phase === "busy"}
                    >
                      <b>V</b>
                    </button>
                  </form>
                ) : (
                  <label className={"search" + (sourceListView ? " withFilter" : "")}>
                    <Search size={16} />
                    <input
                      ref={libRef}
                      aria-label={
                        searchMode === "passages"
                          ? "Search passages"
                          : searchMode === "requests"
                            ? "Filter request threads"
                            : "Search reviewed sources"
                      }
                      value={searchMode === "passages" ? pq : search}
                      disabled={reviewOnly}
                      placeholder={
                        searchMode === "passages"
                          ? "Search words in reviewed correspondence"
                          : searchMode === "requests"
                            ? "Filter threads by word, sender or subject"
                            : "Search reviewed sources"
                      }
                      onChange={(e) =>
                        searchMode === "passages"
                          ? setPq(e.target.value)
                          : setSearch(e.target.value)
                      }
                    />
                    {sourceListView && (
                      <>
                        <span className="searchDivider" aria-hidden="true" />
                        <input
                          className="sourceFilterInput"
                          aria-label="Filter sources"
                          placeholder="Filter by subject or sender…"
                          value={sourceFilter}
                          maxLength={120}
                          onChange={(e) => setSourceFilter(e.target.value)}
                        />
                        {sourceFilter && (
                          <button
                            type="button"
                            className="filterClear"
                            aria-label="Clear filter"
                            onClick={() => setSourceFilter("")}
                          >
                            ×
                          </button>
                        )}
                      </>
                    )}
                  </label>
                )}
              </div>
              <button
                aria-pressed={reviewOnly}
                onClick={() => setReviewOnly(!reviewOnly)}
              >
                {reviewOnly
                  ? "Show reviewed sources"
                  : "Awaiting review (" + reviewed.length + ")"}
              </button>
            </div>
            {searchMode === "ask" && !reviewOnly ? (
              <SplashPanel
                engine={engine}
                splash={splash}
                onRecheck={() => void engineStatus().then(setEngine)}
                onRoute={routeToPassages}
                open={(locator) => void openCitation(locator)}
              />
            ) : searchMode === "requests" && !reviewOnly ? (
              audit ? (
                <RequestsPanel
                  report={audit}
                  open={(locator) => void openCitation(locator)}
                />
              ) : (
                <p role="status" className="searchStatus">
                  Auditing reviewed correspondence…
                </p>
              )
            ) : searchMode === "passages" && !reviewOnly ? (
              <>
                <div className="eyebrow excerptHead">
                  <span className="rule" />
                  Excerpts
                </div>
                <p className="excerptNote">
                  Open an excerpt to read it in the original message.
                </p>
                {passageResult?.error && (
                  <p role="alert">{passageResult.error}</p>
                )}
                {searching && (
                  <p role="status" className="searchStatus">
                    Searching passages…
                  </p>
                )}
                {pq.trim() &&
                  livePassages.map((p) => (
                    <ExcerptRow
                      key={p.source + ":" + p.start}
                      meta={desk.sources.find((s) => s.id === p.source)!}
                      passage={p}
                      open={() => void openPassage(p)}
                    />
                  ))}
                {!pq.trim() && <p>Enter words from a message.</p>}
                {pq.trim() &&
                  !searching &&
                  !passageResult?.error &&
                  !livePassages.length && <p>No matching passages.</p>}
              </>
            ) : (
              <>
                {sourceFilterQ && (
                  <p className="filterCount" role="status">
                    Showing {sourceList.length} of {sourceListBase.length}
                  </p>
                )}
                {sourceList.map((s) => (
                  <SourceRow key={s.id} meta={s} open={() => read(s.id)} />
                ))}
                {sourceResult?.error && (
                  <p role="alert">{sourceResult.error}</p>
                )}
                {sourceQuery && !sourceResult && (
                  <p role="status">Searching sources…</p>
                )}
                {(!sourceQuery || (sourceResult && !sourceResult.error)) &&
                  !sourceList.length && <p>No matching sources.</p>}
              </>
            )}
          </section>
        )}
        {desk && page === "Vault" && (
          <Vault read={read}
            desk={desk}
            refresh={refresh}
            resetContext={() => {
              setKey("");
              setAnswer(null);
              setQ("");
              setSearch("");
              setPq("");
              // The owning vault was replaced: chat history from the old
              // vault is dropped with it (bound to the owning vault).
              setVaultEpoch((v) => v + 1);
            }}
          />
        )}
      </main>
      {tier && (
        <Modal title="Inference settings" close={() => setTier(false)}>
          <h2>Where answers run</h2>
          {[
            ["On phone", "Selected · On-device model"],
            ["Home", "Unavailable · No paired server"],
            ["EU cloud", "Unavailable · No approved destination"],
            ["Other", "Unavailable · No disclosure gateway"],
          ].map(([n, s], i) => (
            <button
              className={"tierRow t" + i}
              key={n}
              aria-current={i === 0 ? "true" : undefined}
              onClick={() => {
                if (i === 0) setTier(false);
                else
                  setTierNote(
                    n +
                      " is unavailable in this build (" +
                      s.replace("Unavailable · ", "") +
                      "). Nothing was sent: the engine stays On phone and your draft and sources stay on this device.",
                  );
              }}
            >
              <span className="dot" />
              <b>{n}</b>
              <small>{s}</small>
            </button>
          ))}
          {tierNote && (
            <p role="status" className="tierNote">
              {tierNote}
            </p>
          )}
          <p>
            <b>Home</b> lets you pair your <b>www.ingalantur.eu</b> machine as a
            personal server. <b>Other</b> lets you bring your own key (BYOK).
          </p>
          <p>
            The tier describes where bytes may go. Only On phone runs in this
            phase; an unavailable tier can never switch the engine or transmit
            a draft.
          </p>
          <p className="splashStatus">
            On-device model ·{" "}
            {engine?.state === "ready"
              ? "Ready · " + modelDisplayName(engine.model ?? "")
              : engine?.state === "disabled"
                ? "Off · the app is not hosted on this device, so no inference runs"
                : engine
                  ? "Unavailable" +
                    (engine.detail ? " · " + engine.detail : "")
                  : "Checking…"}
          </p>
          <NativeModelPicker
            onEngineChanged={() =>
              void syncEnginePin().then(() => engineStatus()).then(setEngine)
            }
          />
        </Modal>
      )}
      {opened && file && !reader && (
        <Modal title="Operational file" close={() => setOpened(false)}>
          <span className="eyebrow">
            {file.reference} · {file.sender}
          </span>
          <h2>{file.title}</h2>
          <Claims rows={file.rows} open={spanOpen} />
        </Modal>
      )}
      {reader && (
        <SourceReader
          source={reader.source}
          span={reader.span}
          close={() => {
            readerEpoch.current += 1;
            setReader(null);
          }}
          review={async () => {
            readerEpoch.current += 1;
            const id = reader.source.meta.id;
            const next = !reader.source.meta.reviewed;
            await call("review", id, next);
            // Mirror the exact review flag into the encrypted vault
            // (no-op in a plain browser).
            setPersistedReviewed(id, next);
            await refresh();
            setReader(null);
          }}
          remove={async () => {
            readerEpoch.current += 1;
            const id = reader.source.meta.id;
            await call("remove", id);
            // Mirror the deletion into the encrypted vault (no-op on web).
            deletePersistedSource(id);
            await refresh();
            setReader(null);
          }}
        />
      )}
      <Drawer
        open={drawer}
        onClose={closeDrawer}
        page={page}
        onNavigate={drawerNavigate}
        chat={chat}
        onSelectThread={(id) => {
          chat.selectThread(id);
          navigate("Chat");
        }}
        onNewChat={() => {
          chat.newChat();
          navigate("Chat");
        }}
        onDeleteThread={(id) => {
          // Deleting the active thread switches cleanly to the next thread (or a
          // fresh empty landing thread) inside the chat state; land back on Chat so the
          // conversation column always shows a live thread, never a blank.
          const wasActive = chat.active.id === id;
          chat.deleteThread(id);
          if (wasActive) navigate("Chat");
        }}
        restoreFocusRef={restoreFocusRef}
      />
      </div>
    </>
  );
}
function FileTile({ f, action }: { f: FileRecord; action: () => void }) {
  const Icon = f.rows.some((r) => r.field === "Check-in")
    ? CalendarDays
    : f.rows.some((r) => r.field === "Amount")
      ? Wallet
      : f.rows.some((r) => r.field === "Route")
        ? TrainFront
        : FolderOpen;
  return (
    <button className="fileTile" onClick={action}>
      <span className="tileIcon">
        <Icon size={20} />
      </span>
      <span>
        <small>{f.sender}</small>
        <b>{f.title}</b>
      </span>
      <ChevronRight size={15} />
    </button>
  );
}
createRoot(document.getElementById("root")!).render(<App />);

if (!("vestrumAndroid" in window) && import.meta.env.PROD && "serviceWorker" in navigator) {
  navigator.serviceWorker.register("/sw.js").catch(() => {
    // The local session remains usable when the browser disallows offline installation.
  });
}
