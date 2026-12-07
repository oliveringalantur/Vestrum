#!/usr/bin/env node
// Handoff acceptance smoke gate (see HANDOFF-ACCEPTANCE.md).
//
// Usage:
//   node scripts/handoff-smoke.mjs           # core + gates + build + browser smoke spec
//   node scripts/handoff-smoke.mjs --full    # additionally the whole e2e suite
//
// Properties:
// - Synthetic data only (built-in Clinton transcription sample, fixtures/mail,
//   fixtures/challenge, experiments/...). The public archive is never loaded,
//   fetched or transmitted; every browser check runs under the loopback watch.
// - Never pushes and never runs any device tooling or touches a phone:
//   safe to run while the owner's device tests are in progress.
// - The preview on 127.0.0.1:4173 must serve exactly this checkout's build
//   (service-worker shell id match); a foreign preview on that port aborts the
//   run instead of testing someone else's build. If the port is free, this
//   runner starts `npm run preview` itself and stops it at the end.

import { spawnSync, spawn } from "node:child_process";
import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";

const ROOT = new URL("..", import.meta.url).pathname;
const FULL = process.argv.includes("--full");
const PREVIEW = "http://127.0.0.1:4173";

const steps = [];
let failed = false;

function run(name, cmd, args, opts = {}) {
  const t0 = Date.now();
  const res = spawnSync(cmd, args, {
    cwd: ROOT,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, CI: "", FORCE_COLOR: "0" },
    ...opts,
  });
  const dt = ((Date.now() - t0) / 1000).toFixed(1) + "s";
  const ok = res.status === 0;
  if (!ok) failed = true;
  steps.push({ name, ok, dt, detail: opts.detail?.(res) ?? "" });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}  (${dt})${steps.at(-1).detail ? "  — " + steps.at(-1).detail : ""}`);
  if (!ok && res.stdout) console.log(res.stdout.slice(-2500));
  if (!ok && res.stderr) console.log(res.stderr.slice(-1500));
  return res;
}

function shellId(text) {
  return text.match(/vestrum-shell-[a-f0-9]+/)?.[0] ?? null;
}

async function ensurePreview() {
  let served = null;
  try {
    const r = await fetch(PREVIEW + "/sw.js");
    if (r.ok) served = shellId(await r.text());
  } catch {
    /* nothing listening */
  }
  const local = existsSync(join(ROOT, "dist/sw.js"))
    ? shellId(readFileSync(join(ROOT, "dist/sw.js"), "utf8"))
    : null;
  if (!local) throw new Error("dist/sw.js missing — run `npm run build` first (step 5 does).");
  if (served) {
    if (served !== local)
      throw new Error(
        `port 4173 serves a foreign build (${served} != local ${local}); free the port or wait for the other run`,
      );
    return null; // reuse the existing server
  }
  const child = spawn("npm", ["run", "preview"], {
    cwd: ROOT,
    env: { ...process.env, CI: "1" },
    stdio: "ignore",
  });
  for (let i = 0; i < 60; i++) {
    try {
      const r = await fetch(PREVIEW + "/sw.js");
      if (r.ok && shellId(await r.text()) === local) return child;
    } catch {
      /* not up yet */
    }
    await new Promise((r) => setTimeout(r, 500));
  }
  child.kill();
  throw new Error("preview did not come up on 127.0.0.1:4173");
}

async function main() {
  console.log("Vestrum handoff smoke gate" + (FULL ? " (--full)" : "") + "\n");

  run("rust tests (citation/locator/splash contracts)", "cargo", ["test", "--release"], {
    detail: (r) => {
      const m = r.stdout?.match(/test result: ok\. (\d+) passed; 0 failed/g);
      return m ? m.length + " suites, " + m.reduce((a, s) => a + Number(s.match(/(\d+) passed/)[1]), 0) + " passed, 0 failed" : "";
    },
  });

  run("gold evaluation (npm run eval)", "npm", ["run", "eval"], {
    detail: (r) => {
      const grab = (re) => r.stdout.match(re)?.[1];
      const fails = /"failures":\s*\[\s*\]/.test(r.stdout) ? 0 : 1;
      return `failures=${fails} exact=${grab(/"exact_answers":\s*(\d+)/)}/${grab(/"questions":\s*(\d+)/)} spans=${grab(/"grounded_spans":\s*(\d+)/)} retrieval=${grab(/"retrieval_top1_or_empty":\s*(\d+)/)}/${grab(/"retrieval_cases":\s*(\d+)/)}`;
    },
  });

  run("passage gate (npm run eval:passages)", "npm", ["run", "eval:passages"], {
    detail: (r) => {
      // The evaluator prints case objects; count gate verdicts tolerantly.
      const yes = (r.stdout.match(/"passed_gate":\s*true/g) ?? []).length;
      const no = (r.stdout.match(/"passed_gate":\s*false/g) ?? []).length;
      return `${yes + no} cases, ${no} gate failures`;
    },
  });

  run("node gate incl. Android static + splash policy (node --test scripts/tests)", "node", ["--test", "scripts/tests/*.test.mjs"], {
    detail: (r) => (r.stdout.match(/^# pass (\d+)/m)?.[1] ?? "?") + " passed",
  });

  run("production build (npm run build)", "npm", ["run", "build"]);

  let previewChild = null;
  try {
    previewChild = await ensurePreview();
    steps.push({ name: "preview serves this checkout's build (shell id match)", ok: true, dt: "", detail: shellId(readFileSync(join(ROOT, "dist/sw.js"), "utf8")) });
    console.log("PASS  preview serves this checkout's build (shell id match)");

    const specs = FULL ? [] : ["tests/e2e/handoff-smoke.spec.ts"];
    run(
      FULL ? "full browser e2e (both projects)" : "browser smoke gate (handoff-smoke.spec.ts, both projects)",
      "npx",
      ["playwright", "test", ...specs, "--timeout=60000", "--reporter=line"],
      {
        detail: (r) => (r.stdout.match(/(\d+) passed/g) ?? []).join(", "),
      },
    );
  } finally {
    previewChild?.kill();
  }

  console.log("\n==== summary ====");
  for (const s of steps) console.log(`${s.ok ? "PASS" : "FAIL"}  ${s.name}${s.dt ? "  (" + s.dt + ")" : ""}${s.detail ? "  — " + s.detail : ""}`);
  const bad = steps.filter((s) => !s.ok);
  console.log(bad.length ? `\n${bad.length} step(s) FAILED` : "\nall steps passed");
  process.exit(bad.length ? 1 : 0);
}

await main();
