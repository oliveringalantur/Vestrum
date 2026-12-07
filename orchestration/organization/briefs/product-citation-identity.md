# Task: Small product change — show source identity on answer citations

You are a fresh Large 4 implementer session (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically with a fresh budget — continue seamlessly). Synthetic data only (the built-in fictional sample); never touch private mail, credentials, the vault, or raw agent journals. No remote pushes.

## Read first (inside your worktree)
- `AGENTS.md`, `README.md`, `docs/HANDOFF.md` (product invariants: the desk shows what a message *says* and lets the user inspect the original; answers are local and extractive)
- `src/types.ts` (Span.source is the SHA-256 source hash), `src/ui.tsx` (`Claims` component renders `.citation` and `.prior` buttons), `src/main.tsx` (answer panel usage), `src/style.css`
- `tests/e2e/desk.spec.ts` and `passages.spec.ts` for the Playwright patterns used here; `playwright.config.ts`

## The change (small, real, presentational — no Rust/core changes)
In the Intelligence answer panel, each claim citation currently shows only the value. Add the source identity to every citation and prior button rendered by `Claims` in `src/ui.tsx`:
1. A visible badge with the first 12 hex chars of `span.source` (e.g. `a1b2c3d4e5f6`), full 64-char hash in the `title` attribute of the badge, and include it in the button's accessible name (extend the `.sr` span or aria-label) so assistive tech gets it.
2. Minimal styling in `src/style.css` (a `.srcId` class, monospace, muted color, consistent with the existing paper palette — inspect existing classes like `.excerptText`/`.sr` first; do not restyle anything else).
3. The same badge must appear on `.prior` (earlier value) buttons.
4. Add `tests/e2e/citation-identity.spec.ts`: with the preview/e2e server, click "What changed?", then assert (a) each `.citation` button contains a badge matching `/^[0-9a-f]{12}$/`, (b) the badge equals the first 12 chars of the button badge's `title` (full hash), (c) across all citations+prior in the answer, at least two distinct badges exist (the sample file has several sources), and (d) opening a citation still works (the source reader opens and shows the highlighted sentence — reuse the pattern from desk.spec.ts). Follow the existing spec's server/baseURL conventions exactly.

## Gate (you must run these yourself and report results; the independent reviewer will rerun them)
- `npm ci` (worktree has no node_modules), `npx playwright install chromium` if needed
- `npm run check` — the full gate: cargo fmt/clippy/test, `npm run eval`, `npm run eval:passages`, `npm run test:gate`, `npm run build`, `npm run e2e`. Everything must pass. If a pre-existing failure unrelated to your change appears, document it precisely and rerun to confirm it pre-exists on main (run the same command on a clean main worktree or `git stash`).
- Do NOT run `npm run inspect` visual baselines unless your change alters layout beyond the badge; if you do run it, note that pixel baselines are manager-approved, not worker-approved.

## Boundaries
- Edit ONLY: `src/ui.tsx`, `src/style.css`, `tests/e2e/citation-identity.spec.ts`. Do not touch core/, fixtures/, evaluation/, scripts/, orchestration/, or any protected path. Do not change answer semantics, wording of answers, or the Rust engine.
- Commit on your branch `workforce/product-citation-identity` (your worktree). Do not merge to main; do not self-approve — a separate independent reviewer session has acceptance authority.
- Keep the primary checkout untouched (you work only in your worktree).
- Final message: tests run + results, branch commit sha, session id, any pre-existing failures observed.
