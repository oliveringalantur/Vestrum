# Chat landing · owner acceptance

The first interaction should be typing a thought. A source, tier or model selection is optional. Preserve Vestrum's cream paper, ink, plum accent and Spectral typography. The two dictionary entries are the visual identity. Use the existing splash's headword/italic language/definition hierarchy. Keep the idle entry static and readable. Avoid a logo animation, onboarding cards, suggested prompts or a fake keyboard.

## Surface and transitions

| State | Visible and actionable |
|---|---|
| Empty conversation | Top left a sidebar glyph with “Chat” and a chevron (modern chatbot menu switcher) opens the drawer. Top right displays the active tier. Within the reading column, left-align “Vestrum” with a smaller italic “(Latin)” and the definition “of you” / “belonging to you”. Vertically center the entry between toolbar and composer. |
| Composing | Keep the composer at the bottom of the visible viewport with safe-area inset. The real IME pushes it up. Preserve the draft during IME close, fold/rotation and drawer navigation. Plus opens camera/photo/file actions. Mic starts explicit device-only dictation, places editable words in the draft and never sends automatically. Effort is one compact control. Send is the primary action when text is present. |
| Waiting | Keep the sent message visible. Show the second small dictionary entry in the assistant turn: “Vestrum est …” and “It is for you to …” / “It is up to you to …”. Stop cancels the turn; late completions cannot repaint a cancelled or different thread. No full-screen interstitial. |
| Answering | Replace the waiting entry in place. Keep the original question visible. Prefer native streaming of independently verified answer units with their original locators. A partial structured reply cannot yet support a claim. Keep it buffered until Rust can validate it. Report actual first-event and first-verified-text timing separately; a timer animating a completed answer does not qualify as transport streaming. |
| History & workspaces | Drawer overlays the conversation from the left: half-width on the unfolded screen, wide enough for readable titles on a narrow phone. Put workspace tabs at its top, then new chat and thread titles. Put return-to-chat at its bottom right. Back, Escape, backdrop and the return control all lead to the same draft/thread and restore focus. Returning from a workspace is one action. |
| Unavailable | Preserve the draft and sources. Explain an unavailable tier or local capability at the control that invoked it. Never claim a camera file or recording became model evidence until it has an eligible, inspectable projection. |

## Principal review gates

1. Show an empty chat, keyboard-open chat, drawer, prefill and cited answer at 390×844 and unfolded width. No clipped controls; 44 CSS-pixel minimum touch targets where feasible. Focus stays inside the open drawer and screen readers get meaningful names. Reduced motion preserves the same information.
2. Run two threads with different drafts. Start a request in A, switch to B, then cancel, revoke a source, or return to A. Assert no answer/citation appears in B, and removed evidence cannot reappear in either. Bound history to the owning vault. Treat transcripts as private data; do not silently persist plaintext history.
3. Prove what changes with effort on the actual backend. The draft candidate requests 1,024 completion tokens for Think while the Android adapter caps at 256 and disables thinking. Resolve this mismatch or disable the unsupported setting explicitly. The 4,096-token context includes system instructions, evidence, current question, any permitted history and output reserve.
4. Tier describes where bytes may go. An unavailable Home, EU or BYOK choice cannot switch the current engine or transmit a draft. Default stays Local.
5. The only owner-facing Android package is org.vestrum.desk. Stable application ID, launcher label and signing identity; update in place. Alternative backends live behind the same app. Run test-package launchers on emulators only. Do not remove prior packages without explicit owner approval.
