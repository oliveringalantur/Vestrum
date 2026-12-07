# Model qualification run (evaluation/model-qual)

Wall seconds: 90. Arms: baseline-retrieved, qwen-retrieved, qwen-oracle. Splits: dev, challenge.

| split/arm | overall | validity | entailment | correctness | top taxonomy |
|---|---|---|---|---|---|
| dev/baseline-retrieved | 10/18 | 18/18 | 18/18 | 10/18 | conflict_missedx2, value_mismatchx2, false_assertionx2, kind_mismatchx2, stale_valuex1 |
| dev/qwen-retrieved | 17/18 | 18/18 | 18/18 | 17/18 | false_assertionx1 |
| dev/qwen-oracle | 17/18 | 18/18 | 18/18 | 17/18 | coverage_missx1 |
| challenge/baseline-retrieved | 9/18 | 18/18 | 18/18 | 9/18 | coverage_missx4, value_mismatchx3, stale_valuex2, conflict_missedx1, forbidden_valuex1 |
| challenge/qwen-retrieved | 15/18 | 18/18 | 18/18 | 15/18 | kind_mismatchx3, forbidden_valuex2, stale_valuex1 |
| challenge/qwen-oracle | 18/18 | 18/18 | 18/18 | 18/18 | — |

Latency (ms, server-reported where available):

- dev/baseline-retrieved: ttft p50=null p95=null | wall p50=0.156 p95=0.435 | n=18
- dev/qwen-retrieved: ttft p50=153.63300000000004 p95=225.812 | wall p50=1313.48 p95=2103.042 | n=18
- dev/qwen-oracle: ttft p50=149.15699999999993 p95=279.606 | wall p50=945.588 p95=1979.79 | n=18
- challenge/baseline-retrieved: ttft p50=null p95=null | wall p50=0.111 p95=0.168 | n=18
- challenge/qwen-retrieved: ttft p50=173.75300000000004 p95=226.02699999999982 | wall p50=1402.815 p95=3000.249 | n=18
- challenge/qwen-oracle: ttft p50=154.80999999999995 p95=218.8030000000001 | wall p50=1088.898 p95=2319.129 | n=18

Failures are listed per arm in results/scores.json; dev-split model failures exported to results/failures.jsonl (synthetic, no challenge/sealed leakage).
