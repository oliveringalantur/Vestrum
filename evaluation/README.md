# Passage challenge

The reviewer supplied ten synthetic message bodies, including one excluded message, and thirteen queries. No structured file or extracted field is needed. The Rust executable resolves every returned span against the reviewed original body with UTF-8 byte coordinates, then scores rank or absence by class.

- Six literal positives require the expected passage at rank one.
- One ambiguous phrase allows either matching source first and requires the labeled passage to be present.
- Four negative probes require no passage. Two mix plausible words and digits across unrelated facts.
- Two exploratory paraphrases report rank and document-search behavior without failing the release gate. After these examples became visible to implementers, they became regression data. New generalization claims require new blinded judgments.

Run `npm run eval:passages`. The output includes the existing source-only BM25 baseline. A relevant document and a passage containing a token are different targets. Neither label verifies arbitrary model-generated language or establishes that a statement is current.

For a separate native scale probe, run `cargo run --release --example bench_passages`. Its 128 repetitive sources test scan cost, not realistic retrieval quality. Measure on mobile hardware before setting a performance gate.
