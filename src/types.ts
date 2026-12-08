import type { Effort } from "./effort";

// UTF-8 byte interval into the decoded original body. A claim Span and a
// retrieved Passage both satisfy this shape.
export type PassageSpan = {
  source: string;
  start: number;
  end: number;
};
// Identity of the exact projection a passage span indexes: original source
// id, projection version, MIME part identifier ("none" when the message
// selected no text body) and SHA-256 of the exact selected decoded body.
export type ProjectionId = {
  version: number;
  source: string;
  part: string;
  digest: string;
};
// A versioned passage locator: resolves only against the current reviewed
// source whose projection identity matches, via the "resolve" command.
export type Locator = {
  source: string;
  projection: ProjectionId;
  start: number;
  end: number;
};
export type Passage = PassageSpan & { text: string; locator: Locator };
// The original source for the reader plus the validated highlight.
export type Resolved = Original & { span: PassageSpan & { text: string } };
export type Span = {
  source: string;
  start: number;
  end: number;
  field: string;
  value: string;
  // Versioned locator for this claim line, bounded by the passage window
  // cap. Evidence-bearing clicks resolve it via "resolve" against the
  // current reviewed source; start/end keep the full raw line range.
  locator: Locator;
};
export type Row = {
  field: string;
  status: "conflict" | "changed" | "supported";
  active: Span[];
  prior: Span[];
};
export type Answer = {
  version: 1;
  tier: "Local";
  status: "insufficient" | "answered" | "conflict" | "unavailable";
  rows: Row[];
};
export type FileRecord = {
  key: string;
  title: string;
  reference: string;
  sender: string;
  count: number;
  updated: number | null;
  rows: Row[];
};
export type Meta = {
  id: string;
  subject: string;
  sender: string;
  address: string;
  time: number | null;
  reviewed: boolean;
};
export type Overview = {
  sampleCount: number;
  /** Which vault is actually loaded on boot/last vault action. */
  vaultKind: "clinton" | "sample" | "session";
  sources: Meta[];
  files: FileRecord[];
  version: 1;
};
export type Original = { meta: Meta; body: string; eml: string };
// Correspondence audit: requests asked vs answered over reviewed sources.
// start/end are a UTF-8 byte interval into the decoded body of `source`;
// `locator` is the versioned, resolvable view of the same span (built at
// parse time like claim spans) and opens through the "resolve" command.
export type AuditEvidence = {
  source: string;
  start: number;
  end: number;
  text: string;
  locator: Locator;
};
export type AuditThread = {
  key: string;
  participants: string[];
  subjects: string[];
  messages: number;
};
export type AuditItem = {
  kind: "request";
  thread: string;
  status: "answered" | "unresolved" | "uncertain";
  reason: string;
  request: AuditEvidence;
  answers: AuditEvidence[];
};
export type AuditReport = {
  version: 1;
  filter: string;
  question: string;
  threads: AuditThread[];
  summary: {
    requests: number;
    answered: number;
    unresolved: number;
    uncertain: number;
  };
  items: AuditItem[];
};
// On-device Splash engine (loopback 127.0.0.1:8000, pinned resident model).
// The pin defaults to the Mac model id; a native host (Android) replaces it
// at runtime with the identity of its verified on-device model file.
export type EnginePin = { model: string; sha256?: string };
export type SplashMessage = { role: string; content: string };
export type SplashExcerpt = {
  index: number;
  source: string;
  start: number;
  end: number;
  text: string;
  locator: Locator;
};
// Prepared request built by Rust: validated question, bounded eligible
// excerpts, exact prompt, sampling params and the desk epoch (staleness).
export type SplashPrepared = {
  version: 1;
  epoch: number;
  model: string;
  question: string;
  messages: SplashMessage[];
  params: Record<string, unknown>;
  excerpts: SplashExcerpt[];
  // Present only when the excerpts were retrieved through the single allowed
  // query-only expansion; terms are search vocabulary, never evidence.
  expansion?: { terms: string[] };
  // Bounded prior conversation of the same thread (context only, never
  // evidence); absent for single-turn asks.
  history?: SplashMessage[];
};
// Typed plan for the one allowed query-only vocabulary expansion: the
// original question only (no excerpts, no mail text), epoch-tagged. `effort`
// is the chosen level for the expanded Ask request (Rust re-validates it in
// expand_commit); the expansion request itself is always non-streaming and
// strictly bounded through the plan's own params.
export type SplashExpansionPlan = {
  version: 1;
  kind: "query-expansion";
  epoch: number;
  model: string;
  question: string;
  effort: Effort;
  messages: SplashMessage[];
  params: Record<string, unknown>;
  // Bounded prior conversation shown to the expander for coreference
  // resolution; never evidence, never mail text.
  history?: SplashMessage[];
};
export type SplashCitation = {
  index?: number;
  source: string;
  start: number;
  end: number;
  text: string;
  locator: Locator;
};
// Verified engine result. "rejected"/"stale" never carry an answer.
export type SplashResult = {
  version: 1;
  engine: "splash";
  model: string;
  status: "answered" | "abstain" | "ambiguous" | "stale" | "rejected";
  reason: string;
  answer?: string;
  citations: SplashCitation[];
  // Set when the answer's excerpts came from the query-only expansion.
  expansion?: { terms: string[] };
};
export type EngineStatus = {
  state: "ready" | "unavailable" | "disabled";
  model?: string;
  detail?: string;
};
export type Commands = {
  /** boot(mode): "clinton" (default) loads the bundled Clinton archive;
   *  "sample" loads the synthetic fixture pack (?fixture=sample). */
  boot: [[mode?: string], Overview];
  overview: [[], Overview];
  query: [[string, string, string], Answer];
  read: [[string], Original];
  ingest: [[Uint8Array, boolean], number];
  review: [[string, boolean], void];
  remove: [[string], void];
  archive: [[], string];
  restore: [[string], void];
  clear: [[], void];
  sample: [[], void];
  search: [[string], Meta[]];
  passages: [[string], Passage[]];
  resolve: [[string], Resolved];
  audit: [[string, string], AuditReport];
  // (question, effort) — effort is "instant" | "default" | "think"; Rust
  // refuses unknown levels and bakes the per-request token budget into the
  // prepared request (see src/effort.ts). The *History variants additionally
  // take bounded prior-turn context of the same thread (JSON array of
  // {role, content}; "" = no history) — carried as prompt context marked
  // NOT evidence; EXCERPTS stay the sole evidence pool.
  splashPrepare: [[string, string], string];
  splashPrepareHistory: [[string, string, string], string];
  // (question, effort, history, hint_ids_json) — like splashPrepareHistory,
  // plus retrieval hints: a JSON array of source ids (on Android: the
  // reviewed external ids the on-device hybrid vault search returned for
  // this question; "" = no hints, identical to splashPrepareHistory). Rust
  // only ever merges CURRENT reviewed desk sources named by the hints into
  // the candidate excerpt pool and re-verifies the identical list in
  // splashCommit; unknown/unreviewed ids are ignored (ING-598 / VADR-018).
  splashPrepareWithHints: [[string, string, string, string], string];
  splashCommit: [[string, string], SplashResult];
  splashExpandPrepare: [[string], string];
  splashExpandPrepareHistory: [[string, string], string];
  splashExpandCommit: [[string, string], string];
  splashModels: [[string], string];
  splashSetEnginePin: [[string], void];
};
