#!/usr/bin/env node
// Model qualification runner.
//
// Reproducible, offline, loopback-only qualification of the pinned local
// model against a deterministic baseline on identical context:
//
//   arms: baseline-retrieved (local, no model), qwen-retrieved, qwen-oracle
//   splits: discovered from cases/ (dev, challenge, v2-retrieval-dev,
//           v3-conversational-dev; default --splits all runs every discovered
//           split)
//
// The shared Splash server at 127.0.0.1:8000 is used READ-ONLY (GET
// /v1/models, POST /v1/chat/completions). It is never stopped, restarted or
// reconfigured. All data is synthetic. Wrong-model / unavailable / empty /
// malformed replies fail honestly into the denominators.
//
// Usage:
//   node evaluation/model-qual/run.mjs [--out <packet.json>]
//       [--splits all|dev,challenge,v2-retrieval-dev]
//       [--arms all|baseline,qwen-retrieved,qwen-oracle]
//       [--model <served-model-id>]   # paired-checkpoint comparison override
//                                     # (default: the pinned PINNED_MODEL);
//                                     # recorded in the packet either way
//       [--limit N] [--retrieved-k 3] [--base-url http://127.0.0.1:8000]
import { execSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { checkManifest, SUITE_VERSION, SUITE_SEED } from "./src/manifest.mjs";
import { loadCorpus, discoverSplits, loadCases, CORPUS_LOADER_VERSION } from "./src/corpus.mjs";
import { LoopbackTransport, DEFAULT_BASE_URL, TRANSPORT_VERSION } from "./src/transport.mjs";
import { SplashAdapter, PINNED_MODEL, DEFAULT_DECODING, ADAPTER_VERSION, parseEnvelope } from "./src/adapter.mjs";
import { retrieve, RETRIEVER_VERSION } from "./src/retriever.mjs";
import { buildMessages, PROMPT_VERSION } from "./src/prompt.mjs";
import { baselineReply, BASELINE_ID, BASELINE_VERSION } from "./src/baseline.mjs";
import { scoreCase, aggregate, latencyStats, SCORER_VERSION } from "./src/scorer.mjs";

const SUITE_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)));
const REPO_ROOT = path.resolve(SUITE_DIR, "..", "..");
const DEFAULT_PACKET = path.join(REPO_ROOT, "artifacts", "splash", "model-eval.json");

// Splits whose failures may be exported to results/failures.jsonl for later
// synthetic post-training: synthetic dev-side splits ONLY. The challenge
// split and any future sealed set are never exported (SEALED-SET-POLICY.md).
const DEV_EXPORT_SPLITS = new Set(["dev", "v2-retrieval-dev", "v3-conversational-dev"]);

function arg(flag, dflt) {
  const i = process.argv.indexOf(flag);
  return i >= 0 ? process.argv[i + 1] : dflt;
}
function has(flag) {
  return process.argv.includes(flag);
}

const outPath = path.resolve(arg("--out", DEFAULT_PACKET));
const ALL_SPLITS = discoverSplits(SUITE_DIR);
const splitsRaw = arg("--splits", "all");
const splitsArg = splitsRaw === "all" ? ALL_SPLITS : splitsRaw.split(",").map((s) => s.trim()).filter(Boolean);
const unknownSplits = splitsArg.filter((s) => !ALL_SPLITS.includes(s));
if (unknownSplits.length > 0) {
  console.error(`unknown splits: ${unknownSplits.join(", ")} (discovered: ${ALL_SPLITS.join(", ")})`);
  process.exit(1);
}
// Paired-checkpoint comparison: --model overrides the pinned id for this run
// only; the override is recorded in the packet. The server must actually serve
// the requested id (wrong_model fails honestly otherwise).
const modelId = arg("--model", PINNED_MODEL);
const armsArg = (arg("--arms", "all")).split(",").map((s) => s.trim()).filter(Boolean);
const limit = arg("--limit", null) ? Number(arg("--limit", "0")) : null;
const retrievedK = Number(arg("--retrieved-k", "3"));
const baseUrl = arg("--base-url", DEFAULT_BASE_URL);
const ALL_ARMS = ["baseline-retrieved", "qwen-retrieved", "qwen-oracle"];
const arms = armsArg.includes("all") ? ALL_ARMS : ALL_ARMS.filter((a) => armsArg.includes(a));

async function main() {
  // 1. manifest integrity — refuse to run on tampered inputs
  const manifestCheck = checkManifest(SUITE_DIR);
  if (!manifestCheck.ok) {
    console.error("manifest mismatch; run build-manifest.mjs only via an explicit, reviewed change. Refusing.");
    for (const m of manifestCheck.mismatches ?? []) console.error(`  tampered ${m.file}`);
    for (const f of manifestCheck.missing ?? []) console.error(`  missing ${f}`);
    for (const f of manifestCheck.extra ?? []) console.error(`  unlisted ${f}`);
    process.exit(1);
  }
  const manifestBytes = readFileSync(path.join(SUITE_DIR, "manifest.json"));
  const manifestHash = execSync(`sha256sum ${JSON.stringify(path.join(SUITE_DIR, "manifest.json"))}`).toString().split(" ")[0];

  // 2. load synthetic data (corpus/*.json + corpus/*/*.eml; splits discovered)
  const allDocs = loadCorpus(SUITE_DIR);
  let cases = loadCases(SUITE_DIR, splitsArg).filter((c) => splitsArg.includes(c.split));
  if (limit) cases = cases.slice(0, limit);
  const docById = new Map(allDocs.map((d) => [d.id, d]));
  const reviewedPool = (pool) => pool.map((id) => docById.get(id)).filter((d) => d && d.reviewed);

  // 3. model identity check (read-only)
  const scoreOnly = has("--score-only");
  const transport = new LoopbackTransport(baseUrl);
  const adapter = new SplashAdapter({ transport, model: modelId });
  const modelCheck = scoreOnly
    ? { status: "ok (rescored from results/predictions.jsonl, no model calls)", models: [modelId] }
    : await adapter.checkModel();
  console.error(`model check: status=${modelCheck.status} requested=${modelId} pinned_suite_default=${PINNED_MODEL} server=[${modelCheck.models.join(", ")}]`);

  // 4. run arms (or re-score stored predictions without any model call)
  const predictions = [];
  const t0 = Date.now();
  let caseCount = 0;
  if (scoreOnly) {
    const prev = readFileSync(path.join(SUITE_DIR, "results", "predictions.jsonl"), "utf8").trim().split("\n").map(JSON.parse);
    for (const p of prev) {
      if (!splitsArg.includes(p.split)) continue;
      const c = cases.find((x) => x.id === p.case_id) ?? p;
      const contextDocs = (p.context_ids ?? []).map((id) => docById.get(id)).filter(Boolean);
      const parsed = p.reply_raw ? parseEnvelope(p.reply_raw) : null;
      p.verdict = scoreCase({
        caseDef: c,
        contextDocs,
        allDocs,
        reply: { error: p.reply_error, raw: p.reply_raw, envelope: parsed?.obj },
        arm: p.arm,
        pinnedModel: p.arm === "baseline-retrieved" ? BASELINE_ID : modelId,
      });
      predictions.push(p);
    }
    console.error(`rescored ${predictions.length} stored predictions (no model calls)`);
  }
  for (const c of scoreOnly ? [] : cases) {
    caseCount++;
    const poolDocs = reviewedPool(c.pool);
    const retrievedIds = retrieve(c.question, poolDocs, retrievedK);
    const contexts = {
      "baseline-retrieved": poolDocs.filter((d) => retrievedIds.includes(d.id)),
      "qwen-retrieved": poolDocs.filter((d) => retrievedIds.includes(d.id)),
      "qwen-oracle": (c.oracle_docs ?? []).map((id) => docById.get(id)).filter(Boolean),
    };
    for (const arm of arms) {
      const contextDocs = contexts[arm] ?? [];
      let reply;
      let latency = null;
      let usage = null;
      if (arm === "baseline-retrieved") {
        const t = performance.now();
        reply = baselineReply(c.question, contextDocs);
        latency = { client_ms: Math.round((performance.now() - t) * 1000) / 1000 };
      } else if (modelCheck.status !== "ok") {
        reply = { error: modelCheck.status, raw: null }; // honest integrity failure
      } else {
        const messages = buildMessages(modelId, contextDocs, c.question, c.history);
        const r = await adapter.complete(messages);
        reply = { error: r.ok ? null : r.error, raw: r.raw, envelope: r.envelope };
        latency = r.latency;
        usage = r.usage;
        if (!r.ok) console.error(`  case ${c.id} arm ${arm}: error=${r.error}`);
      }
      const expectedEcho = arm === "baseline-retrieved" ? BASELINE_ID : modelId;
      const verdict = scoreCase({
        caseDef: c,
        contextDocs,
        allDocs,
        reply,
        arm,
        pinnedModel: expectedEcho,
      });
      predictions.push({
        case_id: c.id,
        split: c.split,
        family: c.family,
        type: c.type,
        lang: c.lang,
        arm,
        context_ids: contextDocs.map((d) => d.id),
        question: c.question,
        expect: c.expect,
        reply_error: reply.error ?? null,
        reply_raw: reply.raw ?? null,
        latency,
        usage,
        verdict,
      });
    }
    if (caseCount % 6 === 0) console.error(`  ... ${caseCount}/${cases.length} cases`);
  }
  const wallS = Math.round((Date.now() - t0) / 1000);

  // 5. aggregate
  const results = {};
  for (const split of splitsArg) {
    for (const arm of arms) {
      const vs = predictions.filter((p) => p.split === split && p.arm === arm).map((p) => p.verdict);
      const lat = predictions.filter((p) => p.split === split && p.arm === arm).map((p) => ({
        client_ms: p.latency?.client_ms ?? null,
        ttft_ms: p.latency?.ttft_ms ?? null,
        wall_ms: p.latency?.wall_ms ?? null,
        prompt_tokens: p.usage?.prompt_tokens ?? null,
        completion_tokens: p.usage?.completion_tokens ?? null,
      }));
      results[`${split}/${arm}`] = { ...aggregate(vs), latency: latencyStats(lat) };
    }
  }

  // 6. write results
  const resultsDir = path.join(SUITE_DIR, "results");
  mkdirSync(resultsDir, { recursive: true });
  writeFileSync(
    path.join(resultsDir, "predictions.jsonl"),
    predictions.map((p) => JSON.stringify(p)).join("\n") + "\n",
  );
  const scores = { suite: SUITE_VERSION, generated_by: "model-qual-run/1.0", results };
  writeFileSync(path.join(resultsDir, "scores.json"), JSON.stringify(scores, null, 1) + "\n");

  // failure taxonomy export for later synthetic post-training: synthetic
  // DEV-SIDE splits only (DEV_EXPORT_SPLITS); challenge/sealed material
  // excluded by construction (no leakage).
  const failures = predictions.filter((p) => DEV_EXPORT_SPLITS.has(p.split) && p.arm.startsWith("qwen") && !p.verdict.pass);
  writeFileSync(
    path.join(resultsDir, "failures.jsonl"),
    failures
      .map((p) =>
        JSON.stringify({
          leakage_control: "dev-side synthetic splits only (dev, v2-retrieval-dev, v3-conversational-dev); challenge and any future sealed set excluded",
          case_id: p.case_id,
          family: p.family,
          type: p.type,
          lang: p.lang,
          arm: p.arm,
          taxonomy: p.verdict.taxonomy,
          question: p.question,
          context_ids: p.context_ids,
          reply_raw: p.reply_raw,
          reply_error: p.reply_error,
        }),
      )
      .join("\n") + "\n",
  );
  writeFileSync(path.join(resultsDir, "report.md"), renderReport(results, splitsArg, arms, wallS));

  // 7. compact packet to primary artifacts/splash/model-eval.json
  const git = (cmd) => {
    try {
      return execSync(cmd, { cwd: REPO_ROOT }).toString().trim();
    } catch {
      return null;
    }
  };
  const packet = {
    packet: "splash-model-eval/1.0",
    created_utc: new Date().toISOString(),
    ...(scoreOnly ? { rescored_from: "evaluation/model-qual/results/predictions.jsonl (no model calls)" } : {}),
    scope_note:
      "Independent model qualification suite (evaluation/model-qual). NOT the product-path browser suite; that is separately owned by workforce/splash-local. Synthetic data only; user archives/vault never enter this loop.",
    git: { branch: git("git rev-parse --abbrev-ref HEAD"), commit: git("git rev-parse HEAD") },
    provenance: {
      suite: SUITE_VERSION,
      seed: SUITE_SEED,
      manifest_sha256: manifestHash,
      manifest_ok: true,
      prompt_version: PROMPT_VERSION,
      scorer_version: SCORER_VERSION,
      adapter_version: ADAPTER_VERSION,
      transport_version: TRANSPORT_VERSION,
      retriever_version: RETRIEVER_VERSION,
      baseline_version: BASELINE_VERSION,
      corpus_loader_version: CORPUS_LOADER_VERSION,
    },
    transport: { base_url: baseUrl, loopback_only: true, read_only_server: true, server_stopped_or_reconfigured: false },
    model: {
      pinned: modelId,
      suite_pinned_default: PINNED_MODEL,
      model_override: modelId !== PINNED_MODEL,
      server_reported_models: modelCheck.models,
      status: modelCheck.status,
      decoding: DEFAULT_DECODING,
    },
    splits: Object.fromEntries(
      splitsArg.map((s) => {
        const fams = [...new Set(cases.filter((c) => c.split === s).map((c) => c.family))];
        const otherFams = new Set(cases.filter((c) => c.split !== s).map((c) => c.family));
        return [
          s,
          {
            cases: predictions.filter((p) => p.split === s).length / arms.length,
            families: fams,
            family_disjoint_from_other_splits: fams.every((f) => !otherFams.has(f)),
          },
        ];
      }),
    ),
    arms,
    results: Object.fromEntries(
      Object.entries(results).map(([k, v]) => [
        k,
        {
          dimensions: v.dimensions,
          taxonomy: v.taxonomy,
          latency: v.latency,
          failures: v.failures,
        },
      ]),
    ),
    comparison: summarizeComparison(results, splitsArg),
    limitations: [
      "Synthetic fictional corpus (example.test); measures this suite's families, not real-mail prevalence.",
      "Lexical entailment check (asserted value must appear verbatim in cited quotes); it cannot judge arbitrary paraphrase quality.",
      "Single pinned quantization UD-Q3_K_XL on one host; not a device-matrix result. Qualification on each target device is a separate milestone (docs/MODEL-PROGRAM.md).",
      "Retrieved context is deterministic lexical top-k, not the product's full pipeline; oracle arm isolates context quality. For zero-overlap v2 semantic_paraphrase cases the lexical retrieved arm is expected to miss the supporting doc (coverage_miss); semantic admission itself is validated in the mm-index packet, not here.",
      "temperature 0 with fixed seed reduces but does not eliminate run-to-run variation of a sampling runtime.",
      "Latency numbers are descriptive for this host only; cold/warm and memory are not gated here.",
      "The challenge split is family-disjoint but still in-repo; it is NOT a sealed set. See SEALED-SET-POLICY.md.",
    ],
    policy: {
      sealed_set: "evaluation/model-qual/SEALED-SET-POLICY.md",
      training_export: "evaluation/model-qual/results/failures.jsonl (dev-side splits dev+v2-retrieval-dev+v3-conversational-dev, synthetic only, challenge/sealed excluded)",
      product_crew_consumption: "implementation/review product crews must not consume these cases; they are model-qualification-only",
      privacy: "loopback-only transport enforced per request; no off-device calls; no user-owned archives or vault content in context",
    },
    run_wall_seconds: wallS,
  };
  mkdirSync(path.dirname(outPath), { recursive: true });
  writeFileSync(outPath, JSON.stringify(packet, null, 1) + "\n");
  console.error(`packet written: ${outPath}`);
  console.error(`run wall: ${wallS}s; cases=${cases.length}; arms=${arms.join(",")}`);
  for (const [k, v] of Object.entries(results)) {
    const d = v.dimensions.overall;
    console.error(`  ${k}: overall ${d.pass}/${d.total}  validity ${v.dimensions.validity.pass}/${v.dimensions.validity.total}  entailment ${v.dimensions.entailment.pass}/${v.dimensions.entailment.total}  correctness ${v.dimensions.correctness.pass}/${v.dimensions.correctness.total}  style ${v.dimensions.style.pass}/${v.dimensions.style.total}`);
  }
}

function summarizeComparison(results, splitsArg) {
  const out = {};
  for (const split of splitsArg) {
    const arms = Object.keys(results).filter((k) => k.startsWith(`${split}/`));
    out[split] = {};
    for (const k of arms) {
      const d = results[k].dimensions.overall;
      out[split][k] = `${d.pass}/${d.total}`;
    }
  }
  return out;
}

function renderReport(results, splitsArg, arms, wallS) {
  const lines = [
    "# Model qualification run (evaluation/model-qual)",
    "",
    `Wall seconds: ${wallS}. Arms: ${arms.join(', ')}. Splits: ${splitsArg.join(', ')}.`,
    "",
    "| split/arm | overall | validity | entailment | correctness | style | top taxonomy |",
    "|---|---|---|---|---|---|---|",
  ];
  for (const [k, v] of Object.entries(results)) {
    const d = v.dimensions;
    const tax = Object.entries(v.taxonomy).sort((a, b) => b[1] - a[1]).slice(0, 5).map(([t, n]) => `${t}x${n}`).join(", ");
    lines.push(
      `| ${k} | ${d.overall.pass}/${d.overall.total} | ${d.validity.pass}/${d.validity.total} | ${d.entailment.pass}/${d.entailment.total} | ${d.correctness.pass}/${d.correctness.total} | ${d.style.pass}/${d.style.total} | ${tax || "—"} |`,
    );
  }
  lines.push("", "Latency (ms, server-reported where available):", "");
  for (const [k, v] of Object.entries(results)) {
    const l = v.latency;
    lines.push(
      `- ${k}: ttft p50=${l.server_ttft_ms.p50} p95=${l.server_ttft_ms.p95} | wall p50=${l.server_wall_ms.p50 ?? l.client_wall_ms.p50} p95=${l.server_wall_ms.p95 ?? l.client_wall_ms.p95} | n=${l.server_wall_ms.n || l.client_wall_ms.n}`,
    );
  }
  lines.push("", "Failures are listed per arm in results/scores.json; dev-side split model failures (dev, v2-retrieval-dev, v3-conversational-dev) exported to results/failures.jsonl (synthetic, no challenge/sealed leakage).", "");
  return lines.join("\n");
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
