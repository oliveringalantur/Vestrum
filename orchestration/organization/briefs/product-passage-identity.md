# Task: Successor product change — source identity badge on passage search results

You are a fresh Large 4 implementer session (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly). Synthetic data only. No remote pushes.

## Context (read first in your worktree)
- `AGENTS.md`, `README.md`, `docs/HANDOFF.md`
- The accepted predecessor change on main: `git show 18e3d9e` / branch `workforce/product-citation-identity` — it added a `.srcId` badge (12-hex source-hash prefix, full hash in `title`) to claim citations in `src/ui.tsx` `Claims`, styling in `src/style.css`, and `tests/e2e/citation-identity.spec.ts`. REUSE the exact same badge markup/class/accessibility pattern for consistency.
- `src/ui.tsx` — the passage result row component (around the `PassageRow`-style button showing `meta.subject · meta.sender · date` and `excerptText`) used by Knowledge → Passages search (`src/useLibrarySearch.ts`, `src/main.tsx`).

## The change (small, presentational, consistent with the accepted citation badge)
1. In the passage search result rows in `src/ui.tsx`, add the same `.srcId` badge showing `passage.source.slice(0, 12)` (full 64-char hash in `title`, included in the accessible name), styled with the existing `.srcId` class — no new styling needed if the class is reused; adjust only if the passage row layout requires it.
2. Add `tests/e2e/passage-identity.spec.ts`: following `passages.spec.ts` conventions, search for a term that returns passages (e.g. a distinctive word from the sample), assert each result row shows a badge matching `/^[0-9a-f]{12}$/` whose `title` starts with the badge text, assert at least one badge equals the citation badge shown for the same source in the Intelligence answer (cross-view consistency), and assert opening a result still opens the source reader with the highlight.
3. Gate (run yourself, report results; independent reviewer reruns): `npm ci`, `npx playwright install chromium` if needed, then `npm run check` must pass fully (cargo fmt/clippy/test, eval, eval:passages, test:gate, build, e2e). If a pre-existing failure appears, prove it pre-exists on clean main and document it.

## Boundaries
- Edit ONLY: `src/ui.tsx`, `src/style.css` (only if needed), `tests/e2e/passage-identity.spec.ts`. No core/, fixtures/, evaluation/, scripts/, orchestration/, policy changes. No answer-semantics changes.
- Commit on branch `workforce/product-passage-identity` (your worktree). Do not merge to main; a separate independent reviewer has acceptance authority.
- Final message: tests + results, branch commit sha, session id, pre-existing failures if any.
