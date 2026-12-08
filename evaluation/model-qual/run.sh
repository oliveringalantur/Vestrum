#!/bin/sh
# Full pipeline: manifest verify -> unit tests (node + python) -> live qualification run.
# The live run uses the already-running offline Splash at 127.0.0.1:8000
# read-only; it never stops or reconfigures the shared server.
set -eu
cd "$(dirname "$0")/../.."
node evaluation/model-qual/verify.mjs
node --test evaluation/model-qual/tests/*.test.mjs
python3 -m unittest discover -s evaluation/model-qual/tests -p "test_*.py"
node evaluation/model-qual/run.mjs "$@"
