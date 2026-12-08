import init, { Desk } from "./generated/vestrum_core";
import type { Commands } from "./types";
const ready = init().then(() => new Desk());
// The boot sample is the synthetic fixture pack only (fixtures/mail) —
// development never reads real mail. The named public-archive vault stays
// loadable on demand through the Vault page ("Load Clinton archive").
import archive from "../public/demo/clinton.json";
const fixtureMail = import.meta.glob("../fixtures/mail/*.eml", {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;
const line = (value: string) => value.replace(/[\r\n]+/g, " ").trim();
function fixtures(d: Desk) {
  for (const mail of Object.values(fixtureMail))
    d.ingest(new TextEncoder().encode(mail), false, true);
}
function clinton(d: Desk) {
  for (const row of archive.records) {
    const message = [
      "From: Public archive transcription <transcription@archive.invalid>",
      "Message-ID: <kaggle-clinton-" + row.id + "@archive.invalid>",
      "Subject: " + (line(row.subject) || "Public archive transcription"),
      "X-Archive-Document: " + line(row.document),
      "X-Source-Date: " + line(row.date),
      "Content-Type: text/plain; charset=UTF-8", "", row.text,
    ].join("\r\n");
    d.ingest(new TextEncoder().encode(message), false, true);
  }
}
const sampleIds = new Set<string>();
function overview(d: Desk) {
  const result = JSON.parse(d.overview());
  result.sampleCount = result.sources.filter((s: { id: string }) =>
    sampleIds.has(s.id),
  ).length;
  return result;
}
const methods = {
  boot: (d: Desk) => {
    fixtures(d);
    for (const s of JSON.parse(d.overview()).sources) sampleIds.add(s.id);
    return overview(d);
  },
  overview,
  query: (d: Desk, key: string, q: string, tier: string) =>
    JSON.parse(d.query(key, q, tier)),
  read: (d: Desk, id: string) => JSON.parse(d.read(id)),
  ingest: (d: Desk, data: Uint8Array, mbox: boolean) =>
    d.ingest(data, mbox, false),
  review: (d: Desk, id: string, on: boolean) => d.review(id, on),
  remove: (d: Desk, id: string) => d.remove(id),
  archive: (d: Desk) => d.archive(),
  restore: (d: Desk, s: string) => d.restore(s),
  clear: (d: Desk) => d.restore('{"version":1,"sources":[]}'),
  sample: clinton,
  search: (d: Desk, q: string) => JSON.parse(d.search(q)),
  passages: (d: Desk, q: string) => JSON.parse(d.passages(q)),
  resolve: (d: Desk, locator: string) => JSON.parse(d.resolve(locator)),
  audit: (d: Desk, filter: string, q: string) => JSON.parse(d.audit(filter, q)),
  // On-device Splash engine: Rust prepares and verifies; the worker itself
  // never performs network I/O. `effort` is instant|default|think; Rust
  // bakes the per-request token budget into the prepared request.
  splashPrepare: (d: Desk, q: string, effort: string) => d.splash_prepare(q, effort),
  splashCommit: (d: Desk, prepared: string, raw: string) =>
    JSON.parse(d.splash_commit(prepared, raw)),
  splashExpandPrepare: (d: Desk, q: string) => d.splash_expand_prepare(q),
  splashExpandCommit: (d: Desk, plan: string, raw: string) =>
    d.splash_expand_commit(plan, raw),
  splashModels: (d: Desk, models: string) => d.splash_models(models),
  splashSetEnginePin: (d: Desk, pin: string) => {
    d.splash_set_engine_pin(pin);
  },
} satisfies Record<keyof Commands, unknown>;
self.onmessage = async ({ data }) => {
  try {
    const d = await ready;
    const fn = methods[data.op as keyof Commands] as (
      d: Desk,
      ...args: never[]
    ) => unknown;
    self.postMessage({ id: data.id, value: fn(d, ...(data.args as never[])) });
  } catch (err) {
    self.postMessage({ id: data.id, error: String(err) });
  }
};
