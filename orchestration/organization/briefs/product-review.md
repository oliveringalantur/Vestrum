# Task: Independent acceptance review of the product change "source identity on answer citations"

You are a fresh Large 4 reviewer session with INDEPENDENT ACCEPTANCE AUTHORITY over one candidate branch. Launcher pins `mistral-large-4-0` `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly. Synthetic data only (built-in fictional sample). No remote pushes. Sandbox/tmp for any scratch; do not modify the candidate branch or the primary checkout.

## Read first (inside your worktree)
- `AGENTS.md`, `README.md`, `docs/HANDOFF.md`
- The candidate branch `workforce/product-citation-identity` (visible as a local branch; inspect `git log main..workforce/product-citation-identity` and the diff). The task brief it worked from: `orchestration/organization/briefs/product-citation-identity.md`.
- `src/ui.tsx` (Claims), `src/style.css`, `tests/e2e/desk.spec.ts` + `passages.spec.ts` (spec conventions), `playwright.config.ts`, `package.json` (gate = `npm run check`).

## The change under review
The Intelligence answer panel's claim citations (`.citation` / `.prior` buttons rendered by `Claims`) should show a badge with the first 12 hex chars of the SHA-256 source hash (`span.source.slice(0, 12)`), the full 64-char hash in the badge's `title`, inclusion in the accessible name, and a new e2e spec `tests/e2e/citation-identity.spec.ts` asserting badge format, title-prefix consistency, multiple distinct badges across the sample answer, and that opening a citation still works.

## Your checks (run everything; record commands, outputs, sha256)
1. **Contract conformance**: diff vs main touches ONLY `src/ui.tsx`, `src/style.css`, `tests/e2e/citation-identity.spec.ts`. No core/, fixtures/, evaluation/, scripts/, orchestration/ changes. No answer-semantics changes (wording, Rust engine, tier behavior unchanged).
2. **Independent gate rerun** (do not trust the candidate's logs): `npm ci`, `npx playwright install chromium` if needed, then `npm run check` (cargo fmt/clippy/test, eval, eval:passages, test:gate, build, e2e). All must pass. If something pre-existing fails, prove it fails on clean main too (scratch worktree) and say so explicitly.
3. **New-spec quality**: read `citation-identity.spec.ts`; verify it asserts against the LIVE desk (click "What changed?", read badges from the DOM), not against hardcoded hashes it invented; verify it would fail if the badge were missing or if title/prefix mismatched. Run just that spec: `npx playwright test tests/e2e/citation-identity.spec.ts`.
4. **Adversarial probes** (write 1-2 small probes in a tmp dir or on YOUR branch only, e.g. `tests/e2e/review-probe.spec.ts` on your branch — do not commit to the candidate branch): (a) remove the badge in a scratch copy and confirm the candidate's new spec FAILS (the test has teeth); (b) confirm the badge value equals the real source hash prefix by reading a source via the app (open citation → SourceReader shows the source) or via `desk` state if accessible in the test — at minimum cross-check the badge prefix against the `title` full hash and against the hash shown anywhere else in the UI for the same source.
5. **Visual**: the badge must not break the existing layout — run the preview and capture a screenshot at desktop and 390px handset (`npm run preview` + playwright screenshot, or `npm run inspect` if quick) and describe what you actually see in pixels. Pixel baselines are manager-approved; note any visual change for the manager.
6. **Accessibility**: the badge is included in the accessible name of the citation button (check via `page.getByRole('button', { name: ... })` or the accessibility tree) — add a probe asserting the accessible name contains the 12-hex id or that title is exposed.

## Deliverables (commit on your branch `workforce/product-review`)
- `docs/organization/review-product-citation-identity.md` — compact signed packet: scope, reviewed commit sha, checks with commands + verdicts + output sha256, probe results, verdict: `accept` | `accept-with-conditions` | `reject`, required changes if any, residual risks.
- `orchestration/organization/review-product-citation-identity.receipt.json` — {schema_version:1, verdict, reviewer_session_id, reviewed:{branch: sha}, tests:[{name, command, result, output_sha256}], probes:[...], signed_at}.
- Do not merge to main; the manager adjudicates and integrates. Final message: verdict, sha, receipt path, session id, test summary.
