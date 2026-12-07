# Policy for a future genuinely sealed evaluation set

Status: **no sealed set exists today.** The in-repo `challenge` split is
family-disjoint from `dev` and reviewer-authored, but it is readable in this
repository, so it must not be treated as sealed. This document is the
explicit, binding policy for creating a genuinely sealed set later. It
implements the `docs/MODEL-PROGRAM.md` requirement to "separate
development/training families from sealed evaluation by affair and source
family".

## Rules

1. **Independent authorship.** A sealed set is authored by a reviewer who is
   independent of the implementation crew (not the author of the runner,
   scorer, cases or the model adapter under test). The author never runs the
   system under test while labelling.
2. **Commitment before exposure.** Before any run, the sealed cases are
   committed only as a **SHA-256 manifest** (file hashes, no plaintext) in a
   location the implementation/review product crews do not read. The plaintext
   sealed cases live outside this repository (reviewer-owned storage) and are
   injected into a run only by the runner's `--sealed` path, which verifies
   the manifest before use and refuses on any mismatch — the same integrity
   contract as `manifest.json` here, extended to a sealed key.
3. **Family and source-family disjointness.** Sealed affair families and
   source families (sender domains, reference spaces) must not overlap with
   `dev`, `challenge`, or any family used in post-training data, so a
   post-trained checkpoint cannot have seen the sealed families.
4. **No training leakage.** Sealed cases, labels, spans and failure outputs
   are never exported to `results/failures.jsonl`, never included in any
   post-training dataset, and never quoted in reports or packets (the packet
   records only counts, denominators and taxonomy labels for sealed runs).
5. **No product-crew consumption.** The implementation/review product crews
   (including the `workforce/splash-local` browser-suite owners) must not
   consume sealed cases as product fixtures, gold, e2e specs or review sets.
6. **One-time use per claim.** A sealed set is consumed once per promotion
   claim. After a run, it is retired (hash-revoked) and new blinded cases are
   authored for the next generalization claim, per `docs/MODEL-PROGRAM.md`.
7. **Privacy invariants still apply.** Sealed runs use the same loopback-only
   transport and synthetic-only data policy; a sealed set must never contain
   user-owned archives, vault content, personal mail or credentials.
8. **Honest failure handling.** Sealed runs get the same treatment as other
   splits: wrong-model/unavailable/empty/malformed replies fail into the
   denominator; results are reported with denominators by task, never as
   bare averages.

## How a sealed run will work mechanically

- `run.mjs --sealed <dir>` expects `<dir>/manifest.sealed.json` (hashes) and
  an encrypted or reviewer-held `cases.sealed` blob; it verifies hashes,
  runs the same arms and scorer, and writes only aggregate counts into the
  packet under `results.sealed.*` — never case text, questions or replies.
- The sealed split is excluded from `results/failures.jsonl` by construction.

Until such a set exists, the `challenge` split is the strongest available
held-out signal, and all claims made from it are labelled as in-repo challenge
results, not sealed-set results.
