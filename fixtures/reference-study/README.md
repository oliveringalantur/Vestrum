# Reference-scope study fixtures (synthetic only)

Verbatim copies of the worker study `8a04b54` (`Add QMD-inspired
hybrid-retrieval ablation (benchmark only)`) fixture JSON, extracted from git
so the measurement cannot drift from the study:

```sh
git show 8a04b54:experiments/hybrid-retrieval/cases/dev.json     > fixtures/reference-study/cases-dev.json
git show 8a04b54:experiments/hybrid-retrieval/cases/heldout.json > fixtures/reference-study/cases-heldout.json
git show 8a04b54:experiments/hybrid-retrieval/corpus/dev.json     > fixtures/reference-study/corpus-dev.json
git show 8a04b54:experiments/hybrid-retrieval/corpus/heldout.json > fixtures/reference-study/corpus-heldout.json
```

SHA-256 at extraction time:

- `cases-dev.json`     `2117543fd34b456ca4ceb509cd4a72b15f458a29fda6d4557d767f85b16bd434`
- `cases-heldout.json` `0a267f5fcf4edc3757c26b2c862fe91514d810c80446a9293f174f88258af0fa`
- `corpus-dev.json`    `7585ce3cafc837d28e852e0452ea9204197e42a2bb64e34630247198684f2e3f`
- `corpus-heldout.json` `731cf9bd673720e4ee07d6d22e0fa26fb7ae36906f6de36adfdf285919340a10`

All mail is synthetic fictional correspondence on `example.test` domains. The
corpus JSON carries logical bodies (LF line endings); the measurement driver
`core/src/bin/reference_study.rs` and the contract test
`core/tests/reference_scope.rs` rebuild the exact EML bytes the study's
`experiments/hybrid-retrieval/src/corpus.mjs` `emlOf()` produced (CRLF), so
desk source ids match the study's arm-A driver. Benchmark use only: no
product gate reads these files.
