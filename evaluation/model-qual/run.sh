#!/bin/sh
# Full pipeline: manifest verify -> unit tests -> live qualification run.
# The live run uses the already-running offline Splash at 127.0.0.1:8000
# read-only; it never stops or reconfigures the shared server.
set -eu
cd "$(dirname "$0")/../.."
node evaluation/model-qual/verify.mjs
node --test evaluation/model-qual/tests/*.test.mjs
node evaluation/model-qual/run.mjs "$@"
