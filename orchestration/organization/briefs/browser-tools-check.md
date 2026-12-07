# Task: Confirm desk_browser tools work from a manager-launched worker

You are a fresh Large 4 worker session launched by the standing manager via the org service (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns per attempt; same-session resume on budget exhaustion). Synthetic data only. Work only in your worktree; commit any note on `workforce/browser-tools-check`.

## Goal
Prove the project's `desk_browser` Chrome DevTools MCP instance is usable from a service/manager-launched worker (not only from an interactive desktop session), per the principal's acceptance item and the `19f0ed0` MCP-startup fix.

## Steps
1. Read `AGENTS.md` (section on the desk_browser MCP) and `.vibe/config.toml`.
2. Build/preview the app: `npm ci` if needed, `npm run build`, then start `npm run preview` in the background (or use the already-running preview at http://127.0.0.1:4173 if healthy; if the port is taken by a healthy server, reuse it).
3. Using the `mcp_desk_browser` tools available to you in this session: open a new page at the preview URL, read the accessibility tree, click the "What changed?" button, open the 09:40 citation, and read the live mark element text ("Your revised departure is 12 December at 09:40."). Also capture one screenshot and note the file path.
4. Record evidence: exact tool calls, the mark text read, screenshot path, and any `mcp_transport_failed`/startup issues (if the fix at 19f0ed0 was needed, say so).
5. Commit a short note `docs/results/browser-tools-check.md` on your branch with the evidence (no screenshots committed; paths under artifacts/ are fine and ignored).

## Boundaries
- Do not modify product code, core, fixtures, evaluation, or orchestration/org. The only committed file is the evidence note. No remote pushes. Final message: success/failure, mark text, session id, commit sha.
