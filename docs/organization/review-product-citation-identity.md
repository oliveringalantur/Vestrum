# Independent acceptance review — product change "source identity on answer citations"

- **Reviewer session (independent acceptance authority):** `01a24820-8624-7ab0-9f7b-b20ade0f8ce3` (CODEX_SESSION_ID; Large 4 `mistral-large-4-0`, thinking high per workforce policy), working on branch `workforce/product-review`
- **Signed at:** 2026-12-06T11:17:03Z
- **Verdict: `accept`** — in-contract, full gate passes on independent rerun, the new spec has teeth (both mutations fail it), badge values are proven equal to the real SHA-256 source hashes, accessible names carry the id, layout intact at desktop and 390px.
- **Machine-readable receipt:** `orchestration/organization/review-product-citation-identity.receipt.json`
- **Reviewed revision:** branch `workforce/product-citation-identity` @ `1dbd166c91e6a413d1ad293e6c345c1178300330` ("Show source identity badge on answer citations and priors"). Merge-base with `main` at review time: `d46d0922b8fed986edb015cd874790dfadcafa20`; `main` tip: `5d63a528cde731755e0e7932272fe4eb32328263`. The candidate branch and the primary checkout were not modified; all runs happened in a scratch worktree `/tmp/vestrum-review-cand` detached at `1dbd166` (removed after the review).

## Method

`git worktree add --detach /tmp/vestrum-review-cand 1dbd166…` → `npm ci` → `npx playwright install chromium` (already provisioned at `/Users/oliver/Library/Caches/ms-playwright/chromium-1255`) → `npm run check` (full gate, output logged) → standalone new spec → reviewer-authored probes in `probes/review-probe.spec.ts` run via a reviewer-only `playwright.probe.config.ts` (never picked up by `npm run e2e`) → two UI mutations applied only in the scratch copy, rebuilt, and the candidate spec rerun → preview screenshots at 1280×800 and 390×844. Synthetic built-in sample only; no remote pushes.

## Checks

### 1. Contract conformance — PASS
- `git log d46d092..workforce/product-citation-identity` = exactly one commit (`1dbd166`).
- `git diff --name-only d46d092 workforce/product-citation-identity` = `src/ui.tsx`, `src/style.css`, `tests/e2e/citation-identity.spec.ts` — nothing else. No `core/`, `fixtures/`, `evaluation/`, `scripts/`, `orchestration/` changes.
- `git merge-tree --write-tree main workforce/product-citation-identity` then `git diff --name-only main <merge-tree>` = the same 3 files: a merge into current main would touch only the allowed paths (main's newer `orchestration/` commits are unrelated and stay intact).
- Full diff read: presentational only — a `SourceBadge` span (`source.slice(0,12)`, `title={source}`, `aria-hidden`), extended `.sr` text with the 12-hex id, a new `.srcId` CSS class, and the new spec. No Rust engine, answer-wording, or tier-behavior changes.

### 2. Independent gate rerun — PASS (not trusting candidate logs)
| Command (in scratch @ `1dbd166`) | Result | Output sha256 |
|---|---|---|
| `npm ci` | PASS rc=0, "found 0 vulnerabilities" | `6ca493eabfde36a53617ac1d017aeed16be14a3515d00ef7b02125aa6d64b4bf` |
| `npx playwright install chromium` | PASS rc=0 (chromium-1255 present) | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` (empty output) |
| `npm run check` | **PASS, `GATE_EXIT=0`**: `cargo fmt --check` ok; `clippy --all-targets -- -D warnings` ok; `cargo test` 45 passed / 0 failed; `npm run eval` all cases `"passed_gate": true` (13/13); `npm run eval:passages` ok; `npm run test:gate` 25/25 pass (`node --test`); `npm run build` ok (offline shell, 17 static assets, `vestrum-shell-c4e65c55c244d85b7cfa`); `npm run e2e` **34 passed (13.4s)**, 0 failed — includes the new spec on both projects and the `desk.png`/`source.png` pixel baselines | `8de39d8548dc0ed1632007a8c68bcc85db1febf9b4ff04a1e3f30b47e20eaab4` (`/tmp/gate-check.log`) |
| `npx playwright test tests/e2e/citation-identity.spec.ts` | PASS — 2 passed (desktop + handset) | `f71b9ab27e41e456b598d9a98ba3d1c6062ae19cce80027279789f17436e2c73` |

No pre-existing failures encountered; nothing needed to be proven on clean main.

### 3. New-spec quality — PASS
`tests/e2e/citation-identity.spec.ts` follows the house pattern (same `observed` fixture as `desk.spec.ts`, same baseURL/webServer conventions). It clicks **"What changed?"** on the live desk and reads `.answer .citation/.prior` buttons from the DOM: (a) each badge matches `/^[0-9a-f]{12}$/` and there is exactly one badge per button; (b) each badge `title` matches `/^[0-9a-f]{64}$/` and `title.slice(0,12) === badge text`; the owning button's accessible name matches the id; (c) ≥2 distinct badges across the sample answer; (d) opening the 09:40 citation still opens the dialog and `mark` shows "Your revised departure is 12 December at 09:40.". No hardcoded hashes anywhere — all expectations are format/consistency/live-DOM assertions.

### 4. Adversarial probes — PASS (spec has teeth; badge = real hash)
Reviewer probes (`probes/review-probe.spec.ts`, run with `npx playwright test --config=playwright.probe.config.ts`, **3 passed**, log sha256 `49b20066e6bb51a9e7877943d399e184c5442946b2d2f21fd41504699b0fc6a9`):
- **P1 (live vs fixture bytes):** every badge `title` is exactly `sha256` of one of the six `fixtures/mail/*.eml` files (computed independently with `node:crypto` from the bytes on disk — e.g. badge `fb72830e0680` ↔ title `fb72830e06802d1d…adbc2025` = `sha256sum fixtures/mail/rail-update.eml`); badge text = title prefix; ≥2 distinct badges. The spec does not invent hashes; the UI shows the real ones.
- **P2 (badge ↔ reader, same source):** for every citation/prior button, clicking it opens the SourceReader whose own footer reads `First plain-text body · SHA-256 <12hex>…` with the **same** 12-hex as that button's badge; the highlighted `mark` sentence and the dialog subject are contained in the fixture file whose sha256 equals the badge title (quoted-printable soft breaks undone). So badge → source identity → exact bytes is tied end-to-end in the live UI.
- **P3 (accessibility):** `page.getByRole("button", { name: /<12hex>/ })` resolves each citation button; `toHaveAccessibleName(/<12hex>/)` passes per button; the badge itself is `aria-hidden="true"` (id announced exactly once, via the `.sr` span); `.answer`'s aria snapshot contains every badge id.

Mutation probes (scratch copy only, reverted afterwards):
- **MUT-A** — `SourceBadge` renders `null`, rebuild, `npx playwright test tests/e2e/citation-identity.spec.ts --project=desktop` → **FAILED rc=1** at `expect(await badges.count()).toBe(count)` (spec line 47). Log sha256 `95e044e0398994f8f1937020ef5c25a398b2b564dcae8a73aee1402a6768168c`.
- **MUT-B** — badge `title` set to the reversed 64-hex hash (still hex, wrong prefix), rebuild, same spec → **FAILED rc=1** at `expect(title!.slice(0, 12)).toBe(short)` (spec line 57). Log sha256 `27b23cdcea8a1b21413b276cbf8d71f30edbf2016adafd2838e1ff82da5ed59c`.

### 5. Visual — PASS, one cosmetic note for the manager
Preview (`npm run preview`) + Playwright screenshots (deviceScaleFactor 2), saved under `/tmp/review-scratch/shots/`: `desktop-answer.png` `f1f0515283cb52a0486dc40810a9603d6ab20c373461d566d1ad21aa69413d5c`, `handset-answer.png` `ea107ab1820966c7e5df94bbcf4886f32ee229bee87e53b6a12ef782cf7202a7`, plus desk/reader views (full set hashed in the receipt).
- **Desktop 1280×800:** answer panel "What changed?" shows each citation as `12 December at 09:40 [fb72830e0680] ↗` — the badge is a small monospace chip (paper `#f3eee4` background, `--line` border, 4px radius) inline after the value, muted prior rows likewise (`Earlier · 12 December at 08:15 [4189fcdaefa3]`). Badge measured 110×25px, single line, `scrollWidth == clientWidth`, document horizontal overflow **0px**. Reader dialog unchanged, footer `SHA-256 fb72830e0680…` matches the badge.
- **Handset 390×844:** no horizontal overflow (**0px**), panel intact; the departure value wraps to two lines and the badge token wraps to a second line *inside* the chip (badge height 48px vs 25px desktop) because `overflow-wrap: anywhere` is inherited — the full 12 chars remain visible, nothing is clipped. Prior/platform rows fit on one line.
- Pixel baselines `desk.png`/`source.png` (manager-approved) still pass inside the gate e2e; they cover the initial desk and the reader dialog, not the answer panel. **Visual change to note for the manager:** citation/prior buttons in the answer panel (and file tiles, which share `Claims` at `src/main.tsx:623`) now render the source-id chip.

### 6. Accessibility — PASS
Covered by P3 above: the 12-hex id is in each citation/prior button's accessible name (`getByRole` name matching and `toHaveAccessibleName` both work), the visible badge is `aria-hidden` so the id is announced once, and the aria snapshot exposes it. The full 64-char hash is on the badge's `title` (hover); since the badge is aria-hidden, AT gets the 12-hex prefix in the name — matching the brief's "inclusion in the accessible name" requirement.

## Verdict

**`accept`** — no required changes.

## Residual risks
- **R1 (cosmetic):** at ≤390px the badge token can wrap mid-hash inside the chip (inherited `overflow-wrap: anywhere`). No overflow or clipping occurs. Optional polish (not required): `white-space: nowrap` on `.srcId` so the chip wraps as a unit. Any such change would alter answer-panel pixels, which are outside the approved baselines — manager's call.
- **R2:** the badge also appears on file-tile claim rows because `Claims` is shared (`src/main.tsx:623`). This matches the brief ("every citation and prior button rendered by `Claims`"); noted so the manager is not surprised by it in file tiles.
- **R3:** AT users receive the 12-hex prefix in the accessible name, not the full 64-char hash (the `title` on an `aria-hidden` element is not exposed). The reader footer repeats the same 12-hex prefix. Consistent with the brief; flagging only so the semantics are explicit.
