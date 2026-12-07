# Working in VestrumApp

Read README.md, docs/HANDOFF.md and the closest code before changing a product boundary. Treat claims as hypotheses. Record measurements, fixtures and failure cases. Keep user-owned archives, credentials, personal mail and external inference out of the development loop. Use the fictional sample or generated challenge data when using a cloud coding agent.

## Daily loop

1. Run npm ci on a fresh checkout, then npm run check. The production preview is a static origin at http://127.0.0.1:4173. Use npm run dev for iteration. Rebuild before measuring or accepting snapshots.
2. Use the desk_browser Chrome DevTools MCP instance from .vibe/config.toml. Open a new page at the preview, inspect the accessibility tree, operate controls, inspect console and requests, and evaluate DOM geometry. The browser has an isolated profile. No sign-in is needed. The config launches scripts/mcp-desk-browser.sh via /bin/sh, so the server also starts from outside a checkout (`vibe --workdir ...`) and with a minimal service PATH; if a fresh worktree reports `mcp_transport_failed`, run `node scripts/mcp-bootstrap.mjs` once per machine to provision the locked chrome-devtools-mcp into the shared cache.
3. For a visual change run npm run inspect with the preview running. Use Vibe read_file on artifacts/inspection/desktop.png and mobile.png and the evidence views. Describe what you saw in the actual pixels. Open a failed Playwright trace with npx playwright show-trace <path>. Inspect the diff before approving a new visual baseline.
4. npm run eval prints exact answers, citation checks and retrieval rank against fixtures/gold.json. Fail the change on a privacy, grounding or scope regression. Runtime numbers are descriptive. A new task family needs examples beyond the demo, including refusal and contradiction cases.
5. Keep Rust in charge of ownership, visibility, normalization, evidence and answer semantics. The React client renders typed results. No model or source message grants an operation permission. Private inference stays local by default. Available model credits are development resources.

The canonical product vault is a sibling resource identified in docs/HANDOFF.md. Accepted decisions outrank research candidates. Do not silently ratify mobile architecture changes from browser experiments. Keep the two legacy projects read-only unless tasked otherwise.

## Workforce policy

For Vestrum engineering sessions use Mistral Large 4 (`mistral-large-4-0`, Mistral provider) with high reasoning effort, including research, implementation, review and remediation. Start fresh sessions with explicit model and thinking settings. Verify persisted model and effort before resuming; those CLI overrides apply to new sessions. Use the same session ID with a fresh full budget after time or turn exhaustion. Inspect the active configuration and runtime rather than inferring the selected model from the list of available models. Delegate substantial objectives with 45 minutes and 160 turns initially and no price or token cap.

## Current release steering
The chat landing UI is being implemented on the chat-landing workforce branch and lands here as reviewed slices; do not recover its interrupted predecessor jobs. The QAT reader work is intentionally paused by the owner and out of scope until the owner resumes it. Use docs/CHAT-INTERACTION.md as the binding product direction for the chat surface. Only one owner-facing Android package (org.vestrum.desk, updated in place); no physical-device work until the owner reconnects the phone.
