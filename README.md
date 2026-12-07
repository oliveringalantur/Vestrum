# Vestrum

An on-device personal evidence workspace. Open Chat, ask about the selected vault, and open a cited passage in its original. The default demo contains 96 public Clinton archive transcriptions.

**Start here for engineering work:** [Current handoff, device gates and Linear issues](docs/NEXT-AGENT.md). The older handoff records the foundation and historical train demo.

## Run

Use Node 24, npm, rustup and a Chromium-capable machine. The Rust toolchain file selects the compiler and WASM target. Initial dependency installation and the first WASM build require internet access.

```sh
npm ci
npx playwright install chromium
npm run build
npm run preview
```

Open [the desk](http://127.0.0.1:4173). For hot reload use `npm run dev`. Re-run `npm run core` after Rust edits in development. The production build precaches its static shell for offline reopening.

## Ownership

The browser opens the bundled public archive. Cloud coding and automated model-development sessions use fictional fixtures only. Import EML or mbox from Vault, review the original in Knowledge and explicitly include it in answers. Clear the sample first for an empty session. The working vault lives in RAM. Save an encrypted file before refreshing. Opening an encrypted file replaces the session after authentication and validation. An original EML download is intentionally plaintext.

## Engineering entry points

- [Chat interaction contract](docs/CHAT-INTERACTION.md) is the binding owner-accepted product direction for the chat landing, drawer, composer, tier truthfulness and verification gates (ING-596).
- [Foundation and handoff](docs/HANDOFF.md) covers product decisions, architecture, prior work, measurements and the next experiments.
- [Evidence and research](docs/RESEARCH.md) records sources and how they changed the design.
- [Agent operating instructions](AGENTS.md) cover Vibe, inspection and regression gates.
- [Gold judgments](fixtures/gold.json), [independent challenge mail](fixtures/challenge) and [architectural contracts](core/tests) are executable specifications.
- `npm run eval` runs the headless Rust evaluation. `npm run e2e` exercises the built client. With the preview running, `npm run inspect` captures the desk, evidence reader and runtime observations at desktop and handset sizes. `npm run vibe:vision` exercises live Mistral inference on a fresh synthetic screenshot and consumes API credit.
- [Splash on-device inference](docs/SPLASH.md) runs all product model calls on this Mac through the resident Qwen at `http://127.0.0.1:8000` (Knowledge → Ask); `npm run splash:accept` is the strict live acceptance gate.
- [Android debug shell](android/README.md) packages this desk as an offline APK served on-device at `http://127.0.0.1:4173`; the [mobile inference bridge contract](docs/android/MOBILE-INFERENCE-BRIDGE.md) fixes the seam for an on-device model runtime.

## Unstructured correspondence

In **Knowledge → Passages**, enter distinctive words, an amount or an identifier from a reviewed message. Select an excerpt to highlight it in the decoded original. This also works for correspondence without a recognized booking, reference or file. An unanswered Intelligence question can open this search with its text selected for editing.

The [orchestration record](docs/ORCHESTRATION.md) tracks delegated work and decisions. The [passage challenge](evaluation/README.md) and [independent replay](docs/results/passage-review.md) distinguish lexical retrieval from answer quality. Use the [workforce instructions](orchestration/README.md) for a bounded Vibe session.
