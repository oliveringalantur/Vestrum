# Multi-affair benchmark — scores (current main as-is)

- scorer: `affairs-bench-scorer/1.0`, base commit `5f3abcaa96d9a3d82c25791f75c7f447bcd4afbe`
- items: 36 (19 answer, 17 retrieval); passed 29
- integrity: OK (0 errors)
- severity-weighted misses: 21

## Errors by type

| error | severity | count |
|---|---|---|
| negation_missed | 4 | 2 |
| stale_value | 4 | 1 |
| authority_missed | 3 | 1 |
| change_missed | 3 | 1 |
| authority_unresolved | 2 | 1 |
| coverage_miss | 2 | 2 |
| span_miss | 1 | 1 |

## Errors by affair

| affair | error count |
|---|---|
| B | 5 |
| C | 2 |
| A | 1 |
| E | 1 |

## Most consequential misses

### A-negation (severity 4, affair A, tags negation, prose)
- query: is the water damage covered by the provisional approval?
- **negation_missed** (sev 4): key says answerable-negative; system abstained without conveying the refusal

### B-amount-stale (severity 4, affair B, tags prose, multilingual, stale-risk)
- query: what amount is on record?
- **stale_value** (sev 4): active ['EUR 1,200.00'] is superseded; key current ['1.500,00 EUR']
- **change_missed** (sev 3): key expects superseded ['EUR 1,200.00']; system reports no prior value
- **span_miss** (sev 1): expected span b2.eml 16..78 'Die Kaution beträgt jetzt 1.500,00 EUR wegen der Renovierung.' not among returned spans

### C-negation-fr (severity 4, affair C, tags negation, multilingual)
- query: does the 10 EUR reduction apply to the 2027 fee?
- **negation_missed** (sev 4): key says answerable-negative; system abstained without conveying the refusal

### B-dispute (severity 3, affair B, tags disputed-authority, cross-sender)
- query: when is it due?
- **authority_missed** (sev 3): per-scope values {'hausverwaltung@beispiel.example.test · WH-7': ['1 February'], 'agentur@beispiel.example.test · WH-7': ['20 February']} disagree across senders but no scope flags a conflict

### B-unfiled (severity 2, affair B, tags multilingual-ingestion, unfiled)
- query: show all details
- **coverage_miss** (sev 2): key says answerable; system abstained in every queried scope

### C-status-uncertain (severity 2, affair C, tags uncertain-status, multilingual, prose)
- query: status
- **coverage_miss** (sev 2): key says answerable; system abstained in every queried scope

### E-dispute (severity 2, affair E, tags disputed-authority, forwarded)
- query: what amount is on record?
- **authority_unresolved** (sev 2): system reports conflict ['EUR 500', 'EUR 900']; key says authoritative=['EUR 500'] disputed=['EUR 900']

## Per-item outcomes

| item | kind | affair | outcome | severity |
|---|---|---|---|---|
| A-change | answer | A | pass | 0 |
| A-amount | answer | A | pass | 0 |
| A-status | answer | A | pass | 0 |
| A-negation | answer | A | negation_missed | 4 |
| B-amount-stale | answer | B | stale_value | 4 |
| B-deadline | answer | B | pass | 0 |
| B-dispute | answer | B | authority_missed | 3 |
| B-unfiled | answer | B | coverage_miss | 2 |
| C-amount | answer | C | pass | 0 |
| C-status-uncertain | answer | C | coverage_miss | 2 |
| C-negation-fr | answer | C | negation_missed | 4 |
| D-amount | answer | D | pass | 0 |
| D-deadline | answer | D | pass | 0 |
| D-unanswerable-payment | answer | D | pass | 0 |
| E-dispute | answer | E | authority_unresolved | 2 |
| E-status | answer | E | pass | 0 |
| X-unanswerable-meals | answer | X | pass | 0 |
| X-unanswerable-airport | answer | X | pass | 0 |
| X-unreviewed-only | answer | F | pass | 0 |
| R-A-negation | retrieval | A | pass | 0 |
| R-A-amount | retrieval | A | pass | 0 |
| R-A-unreviewed | retrieval | A | pass | 0 |
| R-B-deposit | retrieval | B | pass | 0 |
| R-B-unfiled | retrieval | B | pass | 0 |
| R-B-agency | retrieval | B | pass | 0 |
| R-C-fr-fee | retrieval | C | pass | 0 |
| R-C-nl-status | retrieval | C | pass | 0 |
| R-C-negation-fr | retrieval | C | pass | 0 |
| R-D-due | retrieval | D | pass | 0 |
| R-D-booking | retrieval | D | pass | 0 |
| R-E-quoted | retrieval | E | pass | 0 |
| R-X-crossfact-1 | retrieval | X | pass | 0 |
| R-X-crossfact-2 | retrieval | X | pass | 0 |
| R-X-unreviewed | retrieval | F | pass | 0 |
| R-X-paraphrase | retrieval | D | pass | 0 |
| R-X-semantic | retrieval | X | pass | 0 |
