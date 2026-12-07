"""Measure exact intent classification, including abstentions. Standard library only."""
import argparse, hashlib, json, platform, subprocess, time
from pathlib import Path
p = argparse.ArgumentParser()
p.add_argument('binary', type=Path)
p.add_argument('gguf', type=Path)
args = p.parse_args()
cases = json.loads(Path(__file__).with_name('questions.json').read_text())
with args.gguf.open('rb') as f:
    digest = hashlib.file_digest(f, 'sha256').hexdigest()
if digest != '3793e1e6e2266919d6e015287221b41100175a98eddaba92e111aed3b05c93c4':
    raise ValueError('This experiment is registered for the LFM3-1.7B Q4_K_M artifact.')
rows = []
for question, expected in cases:
    start = time.monotonic()
    run = subprocess.run([args.binary, args.gguf], input=question+'\n', text=True, capture_output=True, timeout=90, check=True)
    label = run.stdout.strip()
    rows.append(dict(question=question, expected=expected, predicted=label, correct=label==expected, seconds=round(time.monotonic()-start,3)))
print(json.dumps(dict(system=platform.platform(), model_sha256=digest, backend='CPU', trials=rows, correct=sum(r['correct'] for r in rows), total=len(rows)), indent=2))
