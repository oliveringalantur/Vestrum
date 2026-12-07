# Task: Independent acceptance review of the product change "source identity badge on passage search results"

You are a fresh Large 4 reviewer session with INDEPENDENT ACCEPTANCE AUTHORITY over one candidate branch. Launcher pins `mistral-large-4-0` `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly. Synthetic data only (built-in fictional sample). No remote pushes. Do not modify the candidate branch or the primary checkout; commit only on your own branch.

## Read first (inside your worktree)
- `AGENTS.md`, `README.md`, `docs/HANDOFF.md`
- The candidate branch `workforce/product-passage-identity`, tip `71a0eeed41e4ee48d0bad816037d33156e2583e3`, base `ac45b0350db8d1992ee3e11063233fd56364bae9`. Inspect `git log <base>..workforce/product-passage-identity` and the full diff. The candidate's task brief: `orchestration/organization/briefs/product-passage-identity.md`.
- `src/ui.tsx` (`ExcerptRow` and the `SourceBadge` used on passage search results), `src/style.css`, `tests/e2e/passage-identity.spec.ts` (new spec), `tests/e2e/passages.spec.ts` (existing conventions), `playwright.config.ts`, `package.json`.

## The change under review
Passage search results (`ExcerptRow` in `src/ui.tsx`) now render a `SourceBadge` with the passage's source identity (first 12 hex chars of the SHA-256 source hash, full hash in `title`, included in the accessible name via the `.sr` span), plus a new e2e spec `tests/e2e/passage-identity.spec.ts`. Diff vs base must touch ONLY `src/ui.tsx` and `tests/e2e/passage-identity.spec.ts`.

## Your checks (run everything; record commands, outputs, sha256)
1. **Contract conformance**: diff vs base touches ONLY `src/ui.tsx`, `tests/e2e/passage-identity.spec.ts`. No core/, fixtures/, evaluation/, scripts/, orchestration/ changes. No answer-semantics changes (Rust engine, wording, tier behavior unchanged). The badge is presentational only.
2. **Independent gate rerun** (do not trust the candidate's logs): `npm ci`, `npx playwright install chromium` if needed, then `npm run check` (cargo fmt/clippy/test, eval, eval:passages, test:gate, build, e2e). All must pass. If something pre-existing fails, prove it fails on clean main too (scratch worktree) and say so explicitly. The queue gate receipt for the candidate recorded `npm run check` exit 0, output_sha256 `1ce9822819c0f0e7160767f1b19c2e6dd6c33f8c3c11d06fb871bf506ea49bc2` — rerun independently.
3. **New-spec quality**: read `tests/e2e/passage-identity.spec.ts`; verify it asserts against the LIVE app (search passages, read badges from the DOM), not hardcoded invented hashes; verify it would fail if the badge were missing or if title/prefix mismatched. Run just that spec: `npx playwright test tests/e2e/passage-identity.spec.ts`.
4. **Adversarial probe** (on YOUR branch only, e.g. `tests/e2e/review-probe.spec.ts` — do not commit to the candidate branch): in a scratch copy remove/hide the badge and confirm the candidate's new spec FAILS (the test has teeth); cross-check the badge prefix against the full hash in `title` and against the source hash shown when opening the excerpt in the original (SourceReader).
5. **Visual**: run the preview and capture a screenshot at desktop and 390px handset for a passage-search result and describe what you actually see in pixels. Pixel baselines are manager-approved; note any visual change for the manager.
6. **Accessibility**: the badge source id is included in the excerpt button's accessible name (check via `page.getByRole('button', { name: ... })` or the accessibility tree).

## Deliverables (commit on your branch `workforce/product-passage-identity-review`)
- `docs/organization/review-product-passage-identity.md` — compact signed packet: scope, reviewed commit sha, checks with commands + verdicts + output sha256, probe results, verdict: `accept` | `accept-with-conditions` | `reject`, required changes if any, residual risks.
- `orchestration/organization/review-product-passage-identity.receipt.json` — {schema_version:1, verdict, reviewer_session_id, reviewed:{branch, sha}, tests:[{name, command, result, output_sha256}], probes:[...], signed_at}.
- Do not merge to main; the manager adjudicates and integrates. Final message: verdict, reviewed sha, receipt path, your session id, test summary.
