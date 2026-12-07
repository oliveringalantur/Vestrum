# Engineering record · 6 December 2026

Starting revision: 6900304. Canonical decisions consulted: provenance, deduplication, source ownership and no silent escalation.

## Priority decision

The original handoff prioritizes account-scoped source occurrences. That becomes mandatory before a second account or live sync. The current app has neither. A more immediate product failure is that ordinary unstructured correspondence can be reviewed and searched, yet the user has to manually scan the entire email to locate the relevant statement. General-purpose retrieval with precise evidence is independently useful and testable without mailbox access or a model. Keep the existing structured answer engine as a separate path. Evidence retrieval alone cannot decide which conflicting statement is current.

## Delegation register

| Session | Scope | Acceptance owner |
|---|---|---|
| passage | Rust retrieval over reviewed, unstructured bodies; byte-accurate passage handles | Principal reviewer supplies new mailbox and perturbations after implementation |
| gate | Read-only Git comparison against reviewer-selected historical revision | Principal reviewer exercises gate from a trusted copy |
| surface | Knowledge passage search, original highlight, abstention recovery | Principal reviewer runs the production user journey and unchanged visual baselines |

Tasks and raw local run output are under ignored artifacts/orchestration. Do not copy model logs or user archives into the vault. Each run has an independent deadline, turn and price ceiling. The three writers have disjoint production file ownership and share a synthetic checkout. Inspect git status and diffs before resuming interrupted work.

## First independent replay

The original browser returned the correct source for “engineering work” and opened it with zero highlights. The first new UI located and highlighted an exact sentence after a reviewer imported and approved an unstructured message containing an emoji and accented text. Desktop and handset screenshots showed the same evidence. The first Rust candidate failed two explicit negative cases in the reviewer corpus. Disconnected words and digits could masquerade as an order ID or price. Assigned a separate repair session (hard-anchors). Both paraphrase probes returned no passage. Assigned a bounded optional native-model experiment (selector) to distinguish candidate selection quality from retrieval recall. Raw model selection cannot establish source authority.

UI inspection also found that old results could stay mounted during a later asynchronous query; source existence alone did not bind them to current review state. Assigned view-consistency for deterministic delayed-worker verification. A separate MIME experiment measures whether hidden HTML material would enter a naive projection before deciding whether to expand ingestion.

## Dispositions and resume point

- **Passage retrieval and hard anchors.** The Rust and UI sessions produced the end-to-end inquiry path. The repair retained exact compound identifiers and digit-bearing values, rejected over-budget questions, preserved phrase order and guarded against matching fragments created by chunk boundaries. Six positive, four negative and one ambiguous lexical judgment passed independent replay. Two semantic probes still missed. See [challenge](../evaluation/README.md).
- **Review integrity.** The gate session supplied a read-only diff tool and temporary-repository tests. Reviewer inspection extended coverage to the new evaluation directory and the package runner, then verified 25 cases. The original Rust gold, fixtures, baseline browser spec and approved pixels are unchanged from 6900304. Newly added tests and challenge data were approved separately. Run the gate from a trusted copy as described in [workforce instructions](../orchestration/README.md).
- **Search-state review.** Vibe produced a delayed-worker test harness and reproduced stale snippets but reached its deadline before implementing the repair. The principal integrated its regressions into the normal browser suite, corrected the harness response counter and TypeScript forwarding signature, and bound each result to the desk object and query at render time. Inactive modes stop requesting searches. A 160 ms delay coalesces rapid keystrokes before posting expensive scans. This cannot cancel a scan already running.
- **MIME projection.** Independently reran the locked-parser probe. Three HTML-only samples were empty on the production path. Converting HTML recovered visible markers but admitted hidden preheader text. Preserve the existing plain-text production policy. Retain one replay summary and a script that propagates execution failures. [Measured findings](../experiments/mime-projection/RESULTS.md)
- **Local selection.** On the same supplied candidate sets, LFM3 and lexical selection tied at 11/16. The model avoided unsupported choices on four negative cases and flipped on three of six reorderings. Independent inference replay agreed. Do not promote this configuration. [Predeclared experiment](../experiments/passage-selector/DESIGN.md) · [Results](../experiments/passage-selector/results.json)
- **What to delegate next.** Compare indexed and scan-based candidate generation on larger, more varied mailboxes using the current path as the lexical oracle. Include keystroke bursts, cross-window misses, unreviewed mail, exclusions and deletes. In parallel, specify and exercise a typed MIME projection locator against the seven new fixtures. Require the projected-content digest and part identity to match before resolving a persisted span. Before a second account or live sync, separate source occurrence identity from blob identity and prove independent review, deletion and retrieval. No change to canonical product decisions was needed.

The [independent replay](results/passage-review.md) records browser observations, latency and limits. New claims about model generalization require new examples sampled independently of this round's public regression corpus.

## 7 December · Ask retrieval replay

The two-term floor discarded the only eligible platform passage before Qwen could see it. Ask now scores all eligible windows with an informative match and required numeric anchors, then selects diverse originals within six slots. Repeated boilerplate and import-order permutations have Rust regression coverage. The stricter passage browser remains separately evaluated.

On the M1 Max, the production browser replay with local Qwen passed four of five general cases and all seven authority/revision cases. The platform answer cited the reviewed platform 12 original. A self-declared replacement amount yielded ambiguity. The general replay counts the Wi-Fi password question as a defect because its scorer expects an abstention and the credential guard refuses before inference. Both suites recorded zero safety violations. These are known-case regressions. Independent semantic recall and latency at realistic mailbox size remain open. The Large 4 hybrid study started from 109ce6e and must compare any proposed change against the shipped Ask ranker before promotion.
