# Workforce handoff · 6 December 2026

Run the status command below for current state. Candidate branches are isolated and require independent integration review. The locator task completed on main at eec6239. The original supervisor session was held open by Vibe Desktop. Its implementation was preserved and handed to an independent reviewer in workforce/supervisor without disturbing the desktop process.

| Objective | Durable Vibe session | Local job directory under artifacts/orchestration |
|---|---|---|
| correspondence | bf8fd30c-ef6c-54d7-f060-de5714d127ff | correspondence-6f46e8bc0790 |
| evaluation | 1dbf5cd0-08cb-22b0-8428-cc0e4e486ae9 | evaluation-bc3c65e4f6d2 |
| index | f4d2946a-c424-e97d-a459-d432cf32b33e | index-308ea7b0b55a |
| ingestion | c7b88dc5-c887-77b7-513d-e7bf2817c83c | ingestion-c5b2df6d5141 |
| locator-finalization | f9ec9113-f14c-9ca9-c475-c26ae33c2d01 | locator-finalization-a80c99344c62 |
| ownership | 5b278cbd-0f86-0049-4f53-05d93c3f04c0 | ownership-2e9d487e75ab |
| runner-finalization | ade93e50-651b-283d-ebef-45d4b11006b6 | runner-finalization-dfb9304c67b8 |
| supervisor-review | 634edeef-bc6a-19bd-0e32-dfcd559decae | supervisor-review-d96e72d7ebc9 |
| browser-isolation | d27fde5b-5a4f-c0f4-9ff3-6636c820722d | browser-isolation-b6e6a1a6b619 |
| claim-citations | 3fb42275-8813-5c39-535b-988dd5c786de | claim-citations-58f07386780c |
| sensitive-evidence | e38a72af-f6df-e416-54cd-b1fdcdb91b02 | sensitive-evidence-b656639e5887 |

All listed session runtime snapshots were inspected for Large 4 and high reasoning effort. Engineering attempts run for 45 minutes or 160 turns with no price or token cap; budget continuations retain the session ID. Private streams and exports are ignored by Git. Detached supervisors survive shell return. Host power, network connectivity and API availability are still required.

Inspect a job with `python3 orchestration/run.py status artifacts/orchestration/JOB --json`. On handoff first review locator and runner finalization, then the ownership branch and blinded evaluation. Compare index measurements against the scan oracle before deciding on promotion. Review ingestion after reconciling its staging model with ownership. Keep correspondence auditing experimental until the independent answerability judgments pass.


## Independent findings

- Replayed the locator candidate through the production WASM build. All 41 Rust tests, both original evaluations, the 25 gate checks and 22 desktop/handset tests passed. The browser result used `CI=1 npm run e2e` with its own Vite server. A concurrent run lost the preview on port 4173. Moving just the server to another port also tripped the tests’ fixed-origin assertions. The browser-isolation branch owns the concurrent-run regression.
- The accepted passage resolver validates source review, projection digest, MIME part, extraction version and UTF-8 byte interval. Structured answer citations still follow a different UI path. The claim-citations branch owns that transition and a delayed-response regression.
- The [independent visibility replay](../evaluation/visibility/README.md) found five sensitive search hits on five reviewed synthetic messages. Operational lookalikes remained searchable. Evaluate sensitive-evidence before allowing a materialized index to become the primary search path. Require evidence that index entries and interned tokens associated only with an excluded or erased source are actually retired, including after sustained churn.
- The original supervisor passed eight fake-CLI cases. Review found its fallback could select a session by directory and timestamp alone. The pending supervisor review must prove exact session identity, model and high effort before continuation. Preserve unrelated active Vibe Desktop leases.
