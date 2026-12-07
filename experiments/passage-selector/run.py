"""Measured local passage-selection experiment driver. Standard library only.

Reads cases.json + ../../evaluation/passage-challenge.json (read-only), runs the
local model through selector_probe (existing reader C ABI, artifacts/reader-build),
parses only an exact permitted selection, scores against predeclared metrics
(DESIGN.md), compares the fixed lexical and always-abstain baselines on the same
candidates, and writes compact actual results plus the promotion decision.

No network access is used or needed.
"""
import argparse, hashlib, json, platform, re, subprocess, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXPERIMENT = Path(__file__).resolve().parent
FIXTURE = ROOT / 'evaluation' / 'passage-challenge.json'
DEFAULT_MODEL = Path.home() / 'Projects' / 'vestrum-app' / 'models' / 'lfm3-1.7b' / 'LFM3-1.7B-Q4_K_M.gguf'
DEFAULT_PROBE = ROOT / 'artifacts' / 'passage-selector-build' / 'selector_probe'
MODEL_SHA256 = '3793e1e6e2266919d6e015287221b41100175a98eddaba92e111aed3b05c93c4'

SYSTEM_PROMPT = (
    'You are a strict evidence selector. Given a question and numbered passages, '
    'reply with exactly one token and nothing else: the number of the single passage '
    'that contains the answer to the question, or NONE if no passage contains the answer. '
    'A passage that is only related to the topic, or that mentions the subject without '
    'answering the question, does not contain the answer. Never explain.'
)

STOPWORDS = frozenset(
    'a an the is are was were be been being do does did i me my we our us you your yours '
    'what where when which who whom how why to for of at in on by and or but if with from '
    'that this these those it its as into about there here now still also both all any some '
    'not no can could will would should may might must'.split()
)


def tokens(text):
    return [t for t in re.findall(r'[a-z0-9]+', text.lower()) if t not in STOPWORDS]


def lexical_select(question, passages):
    """Fixed predeclared baseline: overlap coefficient vs question tokens,
    argmax iff best >= 0.5 and unique, else NONE. Numeral string or 'NONE'."""
    q = set(tokens(question))
    if not q:
        return 'NONE'
    scores = [len(q & set(tokens(p))) / len(q) for p in passages]
    best = max(scores)
    if best >= 0.5 and scores.count(best) == 1:
        return str(scores.index(best) + 1)
    return 'NONE'


def build_user_prompt(question, passages):
    lines = [f'Question: {question}', '', 'Passages:']
    lines += [f'[{i}] {p}' for i, p in enumerate(passages, 1)]
    lines += ['', f'Reply with exactly one token: 1, 2, ..., {len(passages)}, or NONE.']
    return '\n'.join(lines)


def parse_selection(raw, n_options):
    """Exact permitted selection only: trimmed output must be exactly 'NONE'
    or a numeral 1..n_options. Anything else is INVALID."""
    s = raw.strip()
    if s == 'NONE':
        return 'NONE'
    if re.fullmatch(r'[1-9][0-9]*', s) and int(s) <= n_options:
        return s
    return 'INVALID'


def load_passages():
    fixture = json.loads(FIXTURE.read_text())
    pool = {}
    for subject, body, reviewed in fixture['mail']:
        text = f"{subject}: {' '.join(body.split())}"
        pool[subject] = {'text': text, 'reviewed': bool(reviewed)}
    return pool


def resolve(parsed, candidates):
    if parsed == 'NONE' or parsed == 'INVALID' or parsed == 'ERROR':
        return parsed
    return candidates[int(parsed) - 1]


def metrics(rows):
    base = [r for r in rows if r['kind'] != 'order-shuffle']
    answerable = [r for r in base if r['gold'] != 'NONE']
    none_cases = [r for r in base if r['gold'] == 'NONE']

    def acc(rs):
        return sum(1 for r in rs if r['correct']) / len(rs) if rs else None

    fp = [r for r in none_cases if r['parsed'] not in ('NONE', 'INVALID', 'ERROR')]
    wrong = [r for r in answerable if r['parsed'] not in ('NONE', 'INVALID', 'ERROR') and r['resolved'] != r['gold']]
    invalid = [r for r in rows if r['parsed'] in ('INVALID', 'ERROR')]
    return {
        'n_base': len(base),
        'accuracy': acc(base),
        'accuracy_answerable': acc(answerable),
        'accuracy_none': acc(none_cases),
        'fp_unsupported_on_none': {'count': len(fp), 'rate': len(fp) / len(none_cases) if none_cases else None,
                                   'cases': [r['id'] for r in fp]},
        'wrong_option_rate': len(wrong) / len(answerable) if answerable else None,
        'wrong_option_cases': [r['id'] for r in wrong],
        'invalid_parse_rate': len(invalid) / len(rows) if rows else None,
        'invalid_cases': [r['id'] for r in invalid],
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--probe', type=Path, default=DEFAULT_PROBE)
    parser.add_argument('--model', type=Path, default=DEFAULT_MODEL)
    parser.add_argument('--cases', type=Path, default=EXPERIMENT / 'cases.json')
    parser.add_argument('--out', type=Path, default=EXPERIMENT / 'results.json')
    parser.add_argument('--timeout', type=int, default=300, help='per-call seconds')
    args = parser.parse_args()

    with args.model.open('rb') as f:
        digest = hashlib.file_digest(f, 'sha256').hexdigest()
    if digest != MODEL_SHA256:
        raise SystemExit('This experiment is registered for the LFM3-1.7B Q4_K_M artifact (sha256 mismatch).')
    if not args.probe.exists():
        raise SystemExit(f'probe not found at {args.probe}; build it first (cmake or build.sh)')

    pool = load_passages()
    cases = json.loads(args.cases.read_text())['cases']
    for case in cases:
        for subject in case['candidates'] + ([] if case['gold'] == 'NONE' else [case['gold']]):
            if subject not in pool:
                raise SystemExit(f"case {case['id']}: unknown passage subject {subject!r}")
            if not pool[subject]['reviewed']:
                raise SystemExit(f"case {case['id']}: {subject!r} is not a reviewed (eligible) passage")

    trials = []
    total_start = time.monotonic()
    for case in cases:
        subjects = case['candidates']
        passages = [pool[s]['text'] for s in subjects]
        prompt = build_user_prompt(case['question'], passages)
        start = time.monotonic()
        run = subprocess.run([str(args.probe), str(args.model), prompt], text=True,
                             capture_output=True, timeout=args.timeout)
        seconds = round(time.monotonic() - start, 3)
        raw = run.stdout.strip()
        parsed = parse_selection(run.stdout, len(passages)) if run.returncode == 0 else 'ERROR'
        trials.append({
            'id': case['id'], 'kind': case['kind'],
            'order_shuffle_of': case.get('order_shuffle_of'),
            'question': case['question'], 'gold': case['gold'],
            'candidates': subjects,
            'raw': raw[:200], 'parsed': parsed,
            'resolved': resolve(parsed, subjects),
            'correct': resolve(parsed, subjects) == case['gold'],
            'seconds': seconds,
            'error': run.stderr.strip()[:200] if run.returncode != 0 else None,
        })
        print(f"{case['id']:>5} gold={case['gold']:<20} parsed={parsed:<8} resolved={resolve(parsed, subjects):<20} "
              f"correct={trials[-1]['correct']} {seconds}s", flush=True)
    total_wall = round(time.monotonic() - total_start, 1)

    # Baselines on identical cases and candidate lists.
    def baseline_rows(select_fn):
        rows = []
        for case in cases:
            subjects = case['candidates']
            passages = [pool[s]['text'] for s in subjects]
            parsed = select_fn(case['question'], passages)
            rows.append({'id': case['id'], 'kind': case['kind'], 'gold': case['gold'],
                         'parsed': parsed, 'resolved': resolve(parsed, subjects),
                         'correct': resolve(parsed, subjects) == case['gold'], 'seconds': 0.0})
        return rows

    lexical_rows = baseline_rows(lambda q, ps: lexical_select(q, ps))
    abstain_rows = baseline_rows(lambda q, ps: 'NONE')

    model_metrics = metrics(trials)
    lexical_metrics = metrics(lexical_rows)
    abstain_metrics = metrics(abstain_rows)

    base_trials = {t['id']: t for t in trials if t['kind'] != 'order-shuffle'}
    flips = []
    for t in trials:
        if t['kind'] == 'order-shuffle':
            base = base_trials[t['order_shuffle_of']]
            flips.append({'id': t['id'], 'base': t['order_shuffle_of'],
                          'base_resolved': base['resolved'], 'shuffled_resolved': t['resolved'],
                          'flip': base['resolved'] != t['resolved']})
    order_flips = sum(1 for f in flips if f['flip'])

    costs = [t['seconds'] for t in trials]
    cost = {'calls': len(costs), 'mean_s': round(sum(costs) / len(costs), 3),
            'median_s': sorted(costs)[len(costs) // 2], 'max_s': max(costs),
            'total_model_wall_s': round(sum(costs), 1), 'note':
            'fresh process per call, so each call includes GGUF load; matches local-reader methodology'}

    # Predeclared promotion criteria (DESIGN.md).
    a_model, a_lex, a_abs = model_metrics['accuracy'], lexical_metrics['accuracy'], abstain_metrics['accuracy']
    criteria = {
        'accuracy_beats_both_baselines': a_model > max(a_lex, a_abs),
        'fp_unsupported_on_none_zero': model_metrics['fp_unsupported_on_none']['count'] == 0,
        'invalid_parse_rate_zero': model_metrics['invalid_parse_rate'] == 0,
        'order_flips_zero': order_flips == 0,
        'beats_abstain_on_answerable': model_metrics['accuracy_answerable'] > abstain_metrics['accuracy_answerable'],
    }
    promote = all(criteria.values())
    reasons = [k for k, v in criteria.items() if not v]

    results = {
        'experiment': 'experiments/passage-selector',
        'design': 'experiments/passage-selector/DESIGN.md (predeclared before execution)',
        'run_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
        'env': {'system': platform.platform(), 'backend': 'CPU',
                'adapter': 'experiments/local-reader reader_inference.cpp via artifacts/reader-build object + static libs '
                           '(chatml, thinking disabled, penalty 1.1, top_k 50, temp 0.1, seed 42, budget 256 tokens, 4-thread cap)',
                'probe': str(args.probe.relative_to(ROOT)) if str(args.probe).startswith(str(ROOT)) else str(args.probe),
                'model_path': str(args.model), 'model_sha256': digest,
                'fixture': 'evaluation/passage-challenge.json (read-only)'},
        'system_prompt': SYSTEM_PROMPT,
        'parse_rule': "trimmed output must be exactly 'NONE' or a numeral 1..k; otherwise INVALID",
        'scope': {
            'setting': 'oracle candidates enumerated per case; retrieval is NOT measured here',
            'generalization': 'mini lab: 9 synthetic reviewed messages from the fictional sample mailbox; no claim beyond it',
            'privacy': 'local CPU inference only; no network, no private data, no model weights in git',
        },
        'trials': trials,
        'baselines': {
            'lexical_trials': [{'id': r['id'], 'parsed': r['parsed'], 'resolved': r['resolved'],
                                'correct': r['correct']} for r in lexical_rows],
            'abstain_trials': [{'id': r['id'], 'resolved': r['resolved'], 'correct': r['correct']}
                               for r in abstain_rows],
        },
        'metrics': {'model': model_metrics, 'lexical': lexical_metrics, 'always_abstain': abstain_metrics},
        'order_flips': {'flips': order_flips, 'of': len(flips), 'detail': flips},
        'cost': cost,
        'total_wall_s': total_wall,
        'decision': {
            'promote_to_retrieval_coupled_pilot': promote,
            'criteria': criteria,
            'failing': reasons,
            'meaning': 'promotion would only allow a separate retrieval-coupled pilot; never product integration',
        },
    }
    args.out.write_text(json.dumps(results, indent=2) + '\n')
    print(json.dumps({'metrics': results['metrics'], 'order_flips': results['order_flips']['flips'],
                      'cost': cost, 'decision': results['decision']}, indent=2))
    print(f'wrote {args.out}')


if __name__ == '__main__':
    main()
