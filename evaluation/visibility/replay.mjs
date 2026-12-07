// Independent black-box replay against the built Rust/WASM adapter.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";

const adapter = path.resolve(process.argv[2] ?? "src/generated");
const { initSync, Desk } = await import(pathToFileURL(path.join(adapter, "vestrum_core.js")));
initSync({ module: await readFile(path.join(adapter, "vestrum_core_bg.wasm")) });
const cases = JSON.parse(await readFile(new URL("cases.json", import.meta.url), "utf8"));
const input = new Desk();
const observations = [];
for (const item of cases) {
  const raw = Buffer.from("From: Synthetic <desk@example.invalid>\r\nSubject: " + item.subject +
    "\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n" + item.body.replaceAll("\n", "\r\n") + "\r\n");
  input.ingest(raw, false, false);
  const meta = JSON.parse(input.overview()).sources.find(s => s.subject === item.subject);
  assert.ok(meta);
  input.review(meta.id, true);
  observations.push({ ...item, id: meta.id, raw });
}
const restored = new Desk();
restored.restore(input.archive());
const observationsByStage = {};
for (const [stage, desk] of [["reviewed", input], ["restored", restored]]) {
  observationsByStage[stage] = observations.map(({case: name, id, raw, probe, defaultVisible}) => {
    const doc = JSON.parse(desk.read(id));
    assert.deepEqual(Buffer.from(doc.eml, "base64"), raw, name + " original");
    const sourceFound = JSON.parse(desk.search(probe)).some(row => row.id === id);
    const passageFound = JSON.parse(desk.passages(probe)).some(row => row.source === id);
    return { name, defaultVisible, sourceFound, passageFound, passed: sourceFound === defaultVisible && passageFound === defaultVisible };
  });
}
console.log(JSON.stringify(observationsByStage, null, 2));
process.exitCode = Object.values(observationsByStage).flat().every(r => r.passed) ? 0 : 1;
