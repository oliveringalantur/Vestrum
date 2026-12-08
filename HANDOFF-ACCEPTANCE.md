# HANDOFF-ACCEPTANCE · independent smoke gate for the chat-landing / qat-reader candidates

This document is the self-contained acceptance package for the upcoming
`workforce/chat-landing` (chat-first landing, drawer, keyboard, mic) and
`workforce/qat-reader` (reader) candidate changes. It defines a concise
Android/browser smoke gate, records exactly what was verified at the base
commit and what remains outstanding, and gives the exact procedure to rerun
everything when the candidates land. Owner acceptance criteria for the chat
UI live in [docs/CHAT-INTERACTION.md](docs/CHAT-INTERACTION.md).

## Hard rules (always)

1. **Synthetic sources only.** The gate uses the built-in Clinton
   *transcription* sample (`public/demo/clinton.json`, reserved `.invalid`
   domains) plus `fixtures/mail`, `fixtures/challenge` and
   `experiments/correspondence-delivery/e2e`. The public archive (Kaggle or
   any real mailbox) is never loaded, fetched, read into a coding context or
   transmitted. `scripts/tests/handoff-android-static.test.mjs` fails if any
   test/script references it or any non-loopback host.
2. **No push, no device state.** Nothing here pushes a branch or runs any
   device tooling; the gate is safe to run while the owner's phone tests are
   in progress. On-device checks are listed as outstanding and belong to the
   owner (docs/FOLD-QUICKSTART.md).
3. **Loopback only.** Every browser check runs under `tests/e2e/loopback.ts`:
   any non-loopback request, any non-GET app request, any HTTP >= 400 and any
   redirect fails the test.
4. **Gold is read-only.** `fixtures/`, `core/tests/`, `core/src/bin/`,
   `evaluation/` are protected by `scripts/review-gate.mjs`. This branch
   touches only `tests/` and adds files under `scripts/tests/` +
   `scripts/handoff-smoke.mjs` (see "Migration log").

## Branch hashes (recorded 7 Dec 2026, ~21:45 CET)

| Ref | SHA | Note |
|---|---|---|
| `main` (at gate design time) | `2b8531a76e815547268b94eb3ed1b3f368c32906` | chat landing + named Clinton vault + LiteRT adapter already on main |
| `main` (current tip, moved during session) | `7375dfe36698f92b8da54339a7002e2a00c64ef7` | adds docs only (CHAT-INTERACTION.md, NEXT-AGENT.md); no code |
| `workforce/chat-landing` | `2b8531a76e815547268b94eb3ed1b3f368c32906` | candidate not yet landed (== base) |
| `workforce/qat-reader` | `2b8531a76e815547268b94eb3ed1b3f368c32906` | candidate not yet landed (== base) |
| `workforce/handoff-acceptance` (this branch) | see `git rev-parse workforce/handoff-acceptance` after commit | gate + migrated suites |
| `remotes/primary/main` | `13260e346a3da4878e1c51e6a1cb2ab9ef712760` | stale remote snapshot; do not push |

When the candidates land, append their new SHAs to this table and to the
rerun record below.

## How to run the gate

Prereqs: Node 24, `npm ci`, `npx playwright install chromium`, rustup (once,
needs internet).

```sh
node scripts/handoff-smoke.mjs          # core + gates + build + browser smoke spec (both viewports)
node scripts/handoff-smoke.mjs --full   # additionally the whole e2e suite
```

Steps (each prints PASS/FAIL with metrics; exit 1 on any failure):

1. `cargo test --release` — citation/locator/splash contracts (81 tests).
2. `npm run eval` — gold: exact answers, grounded spans, retrieval rank.
3. `npm run eval:passages` — passage challenge gate.
4. `node --test scripts/tests/*.test.mjs` — review-gate unit tests, Splash
   transport policy, and the Android static gate
   (`handoff-android-static.test.mjs`: manifest permission surface incl.
   conditional RECORD_AUDIO for a mic, network-security-config loopback-only,
   LoopbackServer/MainActivity/EngineServer lockdown, keyboard configChanges,
   single owner app `org.vestrum.desk`, CSP, engine request shape
   (`stream:false`, temperature 0, seed 42, max_tokens 256,
   `enable_thinking:false`), transport bounds, workforce effort config,
   synthetic-only scan, no-device rule).
5. `npm run build`.
6. Preview check: the server on `127.0.0.1:4173` must serve exactly this
   checkout's build (service-worker shell id match); a foreign preview aborts
   the run with `port 4173 serves a foreign build (…)`. If the port is free
   the runner starts `npm run preview` itself and stops it afterwards.
7. `npx playwright test tests/e2e/handoff-smoke.spec.ts` (desktop + handset),
   or the full suite with `--full`.

Concurrent-run note (observed 7 Dec 2026 evening): sibling worktrees keep a
`vite preview` on 4173 (changing shell ids — active candidate work) and the
owner's device-test tooling holds 5173 with an emulator + adb running. The
shell-id guard refused to test those foreign builds (three aborts recorded);
the gate simply reruns when 4173 is free. The gate never touches 5173, adb,
the emulator or the phone. This is the known concurrent-preview regression
owned by `workforce/browser-isolation`.

The browser smoke spec covers, in six tests:

| Required check | Where | At base |
|---|---|---|
| citation | `handoff-smoke.spec.ts` "citation from chat…" — chat citation → `Desk::resolve` → reader `mark` with the exact revised-departure sentence; reader keeps Original EML / Include-Exclude / Remove actions; Escape closes | verified |
| privacy | `observed` fixture + `watchLoopback` on every test; CSP meta asserted `connect-src 'self' http://127.0.0.1:8000`, `object-src 'none'`, `form-action 'none'` | verified |
| chat/drawer keyboard + mic permission | "landing, CSP privacy boundary and composer keyboard" (Enter sends, Shift+Enter newline) + "mic and drawer controls…" — at base the mic/drawer probes skip (no such controls yet); on the candidate they must be keyboard-operable, focus-returning, and fail closed on mic denial with the composer still sending | keyboard verified at base; mic/drawer outstanding until candidate |
| streaming boundary | "streaming boundary and effort…" — request is bounded (<= 64 KiB) and `stream:true` over real SSE with a verified-only reveal (raw streamed JSON is never rendered; the commit envelope carries the server-reported model/finish_reason and real first-event vs verified timing); a > 256 KiB engine response is refused and surfaced as an error turn, never rendered; plus "draft survives navigation and a late engine reply never repaints a changed thread" | verified |
| effort | same test: posted params pinned `temperature 0, seed 42, max_tokens 256, enable_thinking:false` (adapter cap; a candidate effort control must not claim Think support the adapter rejects — docs/CHAT-INTERACTION.md gate 3); workforce side: `.vibe/config.toml` pins `mistral-large-4-0` + `thinking="high"` (checked in the node gate) | verified |
| eligibility | "eligibility…" — engine naming a non-pinned model is rejected, chat degrades to local passages, zero completion POSTs; non-loopback app origins are rejected in `splash-policy.test.mjs`; Android origin `127.0.0.1:5173` is in `APP_ORIGINS` (static gate) | verified |
| no regression deleting source | "delete-source regression…" — import synthetic invoice, include, passage search finds it, open mark `EUR 37,50`, remove, confirm: row gone, passages and source search empty, desk files intact; race-level fail-closed stays covered by `citation-race.spec.ts` / `search-binding.spec.ts` | verified |

## Verified at base (this session, `workforce/handoff-acceptance` @ 2b8531a)

Executed 7 Dec 2026 ~22:05 CET via `node scripts/handoff-smoke.mjs --full`
(exit 0, all steps PASS):

- `cargo test --release`: **81 passed, 0 failed** (14 suites).
- `npm run eval`: **failures=0, exact 15/15, grounded spans 12, retrieval 7/7**.
- `npm run eval:passages`: **13 cases, 0 gate failures**.
- `node --test scripts/tests/*.test.mjs`: **44 passed, 0 failed** (incl. 14 Android static checks).
- `npm run build`: ok, offline shell `vestrum-shell-2d5ae6791eb9e9dd2698`.
- Preview guard: served shell id matched the local build before any test ran.
- Full browser e2e, desktop + handset: **74 passed, 2 skipped, 0 failed**
  (76 total; the 2 skips are the candidate-only mic/drawer probes in
  `handoff-smoke.spec.ts`, which activate when `workforce/chat-landing`
  lands).
- Review gate vs `main` (`node scripts/review-gate.mjs <main-sha>`): only
  `tests/e2e/*` modified + `tests/e2e/landing.ts`,
  `tests/e2e/handoff-smoke.spec.ts` added + one rebaselined handset PNG +
  `scripts/tests/handoff-android-static.test.mjs` (allowed expansion dir).
  **No `fixtures/`, `core/`, `evaluation/` change — gold not weakened.**
- Three earlier gate attempts correctly aborted on foreign previews on 4173
  (`vestrum-shell-fb95…`, `bd68…`, `ec43…` ≠ local `2d5ae679…`) — the guard
  works; see concurrent-run note.

## Outstanding (need the candidates or the owner's device)

- Drawer open/close via Back, Escape, backdrop, return control; focus trap +
  return; half-width overlay; draft preserved across IME close, fold/rotation
  and drawer navigation — `workforce/chat-landing`.
- Mic: RECORD_AUDIO declared only if web code uses it, runtime permission
  origin-checked in `onPermissionRequest`, denial handled, dictation lands
  editable in the draft and never auto-sends — `workforce/chat-landing`.
- Effort control in the composer must match the adapter cap (max_tokens 256,
  thinking disabled) or explicitly disable the unsupported setting —
  docs/CHAT-INTERACTION.md gate 3.
- Streaming of verified answer units with first-event vs first-verified-text
  timing; partial structured replies stay buffered until Rust validates —
  candidate-dependent; base pins `stream:false` + whole-response commit.
- qat-reader surface changes — `workforce/qat-reader`; the smoke spec already
  pins the reader contract (mark text, three actions, Escape).
- On-device (Fold) smoke: owner-only per docs/FOLD-QUICKSTART.md — install,
  offline radios-off run, cited answer, fold/rotation. **Not run here; no
  device state touched.**
- Live Splash acceptance (`npm run splash:accept`) needs the resident engine;
  mocked-engine coverage is what this gate runs.

## Migration log — stale train-home assumptions

Commit `2b8531a` made Chat the landing page and replaced the boot sample
(`fixtures/mail/*.eml`) with the named Clinton transcription vault, but the
routine e2e specs still assumed the old train-home boot (heading
"The Alpine passage" at `/`, nav button "Intelligence", "6 sources in
memory"). Confirmed empirically: all 4 `desk.spec.ts` tests failed at base.

Migration (no assertion weakened; gold files untouched):

- New `tests/e2e/landing.ts`: `expectChatLanding` (chat welcome heading),
  `seedSyntheticFiles` (import + review the six synthetic `fixtures/mail`
  EMLs through the Vault UI), `openIntelligence` (Life → file tile), `bootDesk`.
- All nine specs now boot through the chat landing; specs needing the desk
  seed the synthetic fixtures first. `nav(page, "Intelligence")` replaced by
  `openIntelligence` (file re-select clears the answer, so citation-race
  re-asks "What changed?" after returning). `requests.spec.ts` clears the
  session itself and needs no seeding. The restore test now expects
  "102 sources in memory" (96-record sample + 6 seeded fixtures, exported).
- One pixel baseline rebaselined: `desk-handset-darwin.png`. Inspected before
  approving: the only diffs are the nav tab "Intelligence"→"Chat" and the
  eyebrow "SAMPLE CORRESPONDENCE"→"PERSONAL CORRESPONDENCE" (seeded fixtures
  sit beside the 96-record sample); featured file, prompts and recent sources
  are pixel-identical. Desktop baseline unchanged (within tolerance);
  `source-*.png` unchanged.

## Candidate rerun procedure (no push)

When `workforce/chat-landing` and/or `workforce/qat-reader` receive commits:

```sh
# 1. integrate locally only — never push from this gate
git worktree add /tmp/vestrum-accept /path/to/this/branch
git -C /tmp/vestrum-accept merge --no-ff workforce/chat-landing   # resolve, run gate
git -C /tmp/vestrum-accept merge --no-ff workforce/qat-reader     # resolve, run gate

# 2. run the full gate in the integration worktree
cd /tmp/vestrum-accept
npm ci && npx playwright install chromium
node scripts/handoff-smoke.mjs --full

# 3. record results: append candidate SHAs to the table above and a rerun
#    record below: date, base SHA, candidate SHAs, per-step PASS/FAIL metrics,
#    e2e counts, screenshot diffs inspected, outstanding items closed.
# 4. review-gate proof: node scripts/review-gate.mjs <base SHA> — expect only
#    tests/ + allowed scripts/tests/ + documented snapshot changes.
```

Acceptance: every smoke-spec check passes on both viewports, the full e2e
suite passes, gold eval numbers are unchanged (15/15, 12 spans, 7/7, 13/13),
and the review gate shows no protected-surface change. Any failure stays
visible (do not delete traces or baselines to force green); rebaseline pixels
only after inspecting the diff.

## Rerun record

| Date | Base | Candidates | cargo | eval | passages | node gate | build | full e2e (desk+handset) | Verdict |
|---|---|---|---|---|---|---|---|---|---|
| 2026-12-07 ~22:05 CET | 2b8531a (main 7375dfe is docs-only on top) | none landed (chat-landing/qat-reader == base) | 81/0 | 15/15 exact, 12 spans, 7/7 retrieval, 0 failures | 13/0 | 44/0 | ok, shell 2d5ae679… | 74 passed / 2 skipped (mic+drawer probes) / 0 failed, exit 0 | GREEN at base; candidate-dependent checks outstanding |

Append one row per candidate rerun (see procedure above).
