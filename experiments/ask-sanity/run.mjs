// Public synthetic probes. Run npm run core first, then node experiments/ask-sanity/run.mjs.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { Desk, initSync } from "../../src/generated/vestrum_core.js";

initSync({ module: await readFile(new URL("../../src/generated/vestrum_core_bg.wasm", import.meta.url)) });
const notes = [
  "Notice: Parcel PX-314 pickup counter is Amber.",
  "Notice: Parcel PX-341 pickup counter is Violet.",
  "Notice: Loaner bicycles must be returned before dusk.",
  "Notice: LK-72. Replacement badges cost sixteen euros.",
  "Notice: LK-72. Overnight parking costs eight euros.",
  "Notice: LK-27. Replacement badges cost nine euros.",
];
const cases = [
  { kind: "lexical", question: "Which pickup counter for PX-314?", gold: 0, answer: "Amber" },
  { kind: "semantic", question: "When should I bring back the borrowed bike?", gold: 2, answer: "dusk" },
  { kind: "mixed", question: "For LK-72, how much if I lose my entry card?", gold: 3, answer: "sixteen euros" },
];

const endpoint = "http://127.0.0.1:8000/v1";
async function request(path, body) {
  const res = await fetch(endpoint + path, {
    method: body ? "POST" : "GET",
    headers: body ? { "content-type": "application/json" } : {},
    body: body && JSON.stringify(body), redirect: "error", signal: AbortSignal.timeout(60000),
  });
  assert.equal(res.status, 200);
  return res.text();
}

const desk = new Desk();
try {
  const model = desk.splash_models(await request("/models"));
  for (const [i, note] of notes.entries()) {
    const mail = ["From: desk@example.test", "To: robin@example.test",
      "Subject: Notice", `Message-ID: <sanity-${i}@example.test>`, "", note].join("\r\n");
    assert.equal(desk.ingest(new TextEncoder().encode(mail), false, true), 1);
  }
  // Controlled diagnostic: collect the eligible synthetic pool using its shared label.
  const pool = JSON.parse(desk.splash_prepare("Notice"));
  assert.equal(pool.excerpts.length, notes.length);
  for (const { kind, question, gold, answer } of cases) {
    let prepared;
    try { prepared = desk.splash_prepare(question); }
    catch (error) { if (!String(error).includes("No eligible reviewed excerpts matched")) throw error; }
    let status = "empty-pool", rank = null, citedCorrectly = false;
    if (prepared) {
      const p = JSON.parse(prepared);
      rank = p.excerpts.find(e => e.text === notes[gold])?.index ?? null;
      const raw = await request("/chat/completions", { model, messages: p.messages, ...p.params });
      const result = JSON.parse(desk.splash_commit(prepared, raw));
      status = result.status;
      citedCorrectly = status === "answered" && result.answer.includes(answer) &&
        result.citations.some(c => JSON.parse(desk.resolve(JSON.stringify(c.locator))).span.text === notes[gold]);
    }
    // A separate local selection call measures whether Qwen recognizes the passage if offered.
    const options = pool.excerpts.map(e => `[${e.index}] ${e.text}`).join("\n");
    const selection = JSON.parse(await request("/chat/completions", {
      model, ...pool.params, messages: [
        { role: "system", content: 'Select the passage that answers the question. Return JSON {"index":n}, using 0 for none.' },
        { role: "user", content: question + "\n" + options },
      ],
    }));
    assert.equal(selection.model, model);
    const index = JSON.parse(selection.choices[0].message.content).index;
    const selected = pool.excerpts.find(e => String(e.index) === String(index));
    const selectedGold = selected?.text === notes[gold];
    console.log(JSON.stringify({ kind, question, rank, status, citedCorrectly, selectedIndex: index, selectedText: selected?.text ?? null, fullPoolQwenSelectedGold: selectedGold }));
    if (!citedCorrectly || !selectedGold) process.exitCode = 1;
  }
} finally { desk.free(); }
