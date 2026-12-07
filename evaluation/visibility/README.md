# Sensitive evidence replay

Run `npm run core && node evaluation/visibility/replay.mjs` from the repository root. To evaluate another compiled candidate without copying the cases into its worktree, pass its absolute `src/generated` directory as the sole argument. Exit 1 means at least one expected observation failed.

This reviewer set was written after the independent implementation brief was dispatched. All nine messages are fictional. Three pairs deliberately reuse a value across a sensitive message and a legitimate operational message. The oracle checks membership by source identity for both search surfaces, then repeats the observations after archive restore. Intentional inspection must reproduce every source byte. A match in a sensitive subject counts even when the passage search omits headers.

At eec6239, default source search returned all five sensitive messages. Passage search returned the four with the sentinel in the body. All four operational controls were retrievable on both surfaces. Restore reproduced these results. The cases expose an open product gap. They measure neither prevalence in a mailbox nor general secret-detector recall. This set becomes public regression data upon integration.
