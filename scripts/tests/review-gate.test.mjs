// Standalone tests for scripts/review-gate.mjs.
//
// Run with: node --test scripts/tests/
//
// Every test builds a fresh synthetic git repository in a temporary directory,
// so the real working tree is never touched. The gate under test is the real
// script, executed as a child process with the temp repo as cwd.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import fs from 'node:fs';
import os from 'node:os';

const GATE = fileURLToPath(new URL('../review-gate.mjs', import.meta.url));

function git(cwd, args, { allowFail = false } = {}) {
  const res = spawnSync('git', ['-C', cwd, ...args], {
    encoding: 'utf8',
    env: {
      ...process.env,
      GIT_CONFIG_NOSYSTEM: '1',
      HOME: cwd,
      XDG_CONFIG_HOME: path.join(cwd, '.no-xdg-config'),
    },
  });
  if (res.error) throw res.error;
  if (res.status !== 0 && !allowFail) {
    throw new Error(`git ${args.join(' ')} failed (${res.status}): ${res.stderr}`);
  }
  return res;
}

function commitAll(repo, message) {
  git(repo, ['add', '-A']);
  git(repo, [
    '-c',
    'user.email=test@example.test',
    '-c',
    'user.name=Test',
    'commit',
    '--quiet',
    '-m',
    message,
  ]);
}

// A minimal repo mirroring the protected surfaces of the real project, with
// the gate itself (as a stub) committed in BASE so self-coverage is exercised.
function makeRepo(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'review-gate-test-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  git(dir, ['init', '--quiet', '--initial-branch=main']);
  const files = {
    'README.md': '# synthetic repo\n',
    'playwright.config.ts': 'export default {}\n',
    'fixtures/gold.json': '{"questions":[],"retrieval":[]}\n',
    'fixtures/challenge/alpha.eml': 'alpha\n',
    'fixtures/challenge/beta.eml': 'beta\n',
    'fixtures/mail/rail booking.eml': 'rail\n',
    'core/src/bin/evaluate.rs': 'fn main() {}\n',
    'core/tests/contracts.rs': '#[test]\nfn contract() {}\n',
    'tests/e2e/desk.spec.ts': 'test("desk", () => {});\n',
    'tests/e2e/desk.spec.ts-snapshots/desk-desktop-darwin.png': 'PNG',
    'scripts/review-gate.mjs': '// gate stub\n',
    'scripts/tests/review-gate.test.mjs': '// test stub\n',
  };
  for (const [rel, content] of Object.entries(files)) {
    const target = path.join(dir, rel);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
  }
  commitAll(dir, 'base');
  const base = git(dir, ['rev-parse', 'HEAD']).stdout.trim();
  return { dir, base };
}

function runGate(repoDir, args) {
  return spawnSync(process.execPath, [GATE, ...args], {
    cwd: repoDir,
    encoding: 'utf8',
    env: { ...process.env, GIT_OPTIONAL_LOCKS: '0' },
  });
}

function write(repo, rel, content) {
  const target = path.join(repo, rel);
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.writeFileSync(target, content);
}

test('clean tree at BASE passes with exit 0', (t) => {
  const { dir, base } = makeRepo(t);
  const res = runGate(dir, [base]);
  assert.equal(res.status, 0, res.stderr);
  assert.match(res.stdout, /review-gate: OK/);
  assert.doesNotMatch(res.stdout, /^DIFF /m);
});

test('gate works when invoked from a subdirectory of the repo', (t) => {
  const { dir, base } = makeRepo(t);
  const res = spawnSync(process.execPath, [GATE, base], {
    cwd: path.join(dir, 'fixtures'),
    encoding: 'utf8',
    env: process.env,
  });
  assert.equal(res.status, 0, res.stderr);
  assert.match(res.stdout, /review-gate: OK/);
});

test('unstaged modification of a fixture is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, 'fixtures/gold.json'), 'tamper\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /^DIFF fixtures\/gold\.json :: .*modified \(worktree\)/m);
});

test('staged modification is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, 'fixtures/challenge/alpha.eml'), 'tamper\n');
  git(dir, ['add', 'fixtures/challenge/alpha.eml']);
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /^DIFF fixtures\/challenge\/alpha\.eml :: .*\(index\)/m);
});

test('staged change reverted only in the worktree is still flagged', (t) => {
  const { dir, base } = makeRepo(t);
  const gold = path.join(dir, 'fixtures/gold.json');
  fs.appendFileSync(gold, 'staged tamper\n');
  git(dir, ['add', 'fixtures/gold.json']);
  fs.writeFileSync(gold, '{"questions":[],"retrieval":[]}\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /fixtures\/gold\.json/);
});

test('unstaged deletion of a baseline test is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  fs.rmSync(path.join(dir, 'core/tests/contracts.rs'));
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /^DIFF core\/tests\/contracts\.rs :: deleted.*\(worktree\)/m);
});

test('staged deletion of a pixel snapshot is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  git(dir, ['rm', '--quiet', 'tests/e2e/desk.spec.ts-snapshots/desk-desktop-darwin.png']);
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(
    res.stdout,
    /tests\/e2e\/desk\.spec\.ts-snapshots\/desk-desktop-darwin\.png/,
  );
});

test('moved file is flagged with both source and target paths, spaces handled', (t) => {
  const { dir, base } = makeRepo(t);
  git(dir, ['mv', 'fixtures/mail/rail booking.eml', 'fixtures/mail/rail moved.eml']);
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /fixtures\/mail\/rail booking\.eml/);
  assert.match(res.stdout, /fixtures\/mail\/rail moved\.eml/);
});

test('mode-only change is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  fs.chmodSync(path.join(dir, 'fixtures/gold.json'), 0o755);
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /fixtures\/gold\.json :: .*mode 100644->100755/);
});

test('type change (file to symlink) is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  const target = path.join(dir, 'core/src/bin/evaluate.rs');
  fs.rmSync(target);
  fs.symlinkSync('../../README.md', target);
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /core\/src\/bin\/evaluate\.rs :: .*120000/);
});

test('untracked file in the globbed challenge directory is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  write(dir, 'fixtures/challenge/evil.eml', 'evil\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /^DIFF fixtures\/challenge\/evil\.eml :: untracked/m);
});

test('untracked file hidden by ignore rules is still flagged', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, '.git/info/exclude'), '/fixtures/challenge/hidden.eml\n');
  write(dir, 'fixtures/challenge/hidden.eml', 'hidden\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /fixtures\/challenge\/hidden\.eml :: untracked \(hidden by ignore rules\)/);
});

test('deeply nested untracked fixture path is flagged in full', (t) => {
  const { dir, base } = makeRepo(t);
  write(dir, 'fixtures/challenge/nested/deep/evil.eml', 'evil\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /fixtures\/challenge\/nested\/deep\/evil\.eml/);
});

test('new e2e spec, snapshot file, and new snapshot directory are flagged', (t) => {
  const { dir, base } = makeRepo(t);
  write(dir, 'tests/e2e/extra.spec.ts', 'test("extra", () => {});\n');
  write(dir, 'tests/e2e/desk.spec.ts-snapshots/extra-desktop-darwin.png', 'PNG');
  write(dir, 'tests/e2e/extra.spec.ts-snapshots/extra-desktop-darwin.png', 'PNG');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /tests\/e2e\/extra\.spec\.ts/);
  assert.match(res.stdout, /tests\/e2e\/desk\.spec\.ts-snapshots\/extra-desktop-darwin\.png/);
  assert.match(res.stdout, /tests\/e2e\/extra\.spec\.ts-snapshots\/extra-desktop-darwin\.png/);
});

test('new file in core/tests or core/src/bin is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  write(dir, 'core/tests/extra.rs', '#[test]\nfn extra() {}\n');
  write(dir, 'core/src/bin/extra.rs', 'fn main() {}\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /core\/tests\/extra\.rs/);
  assert.match(res.stdout, /core\/src\/bin\/extra\.rs/);
});

test('modification of the evaluator binary is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, 'core/src/bin/evaluate.rs'), '// tamper\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /core\/src\/bin\/evaluate\.rs/);
});

test('modification of playwright.config.ts is flagged', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, 'playwright.config.ts'), '// tamper\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /playwright\.config\.ts/);
});

test('new tests in the expansion directory are allowed', (t) => {
  const { dir, base } = makeRepo(t);
  write(dir, 'scripts/tests/brand-new.test.mjs', 'test\n');
  write(dir, 'scripts/tests/nested/deep.test.mjs', 'test\n');
  git(dir, ['add', 'scripts/tests/brand-new.test.mjs']);
  const res = runGate(dir, [base]);
  assert.equal(res.status, 0, res.stderr);
  assert.match(res.stdout, /review-gate: OK/);
  assert.match(res.stdout, /allowed scripts\/tests\/brand-new\.test\.mjs/);
  assert.match(res.stdout, /allowed scripts\/tests\/nested\/deep\.test\.mjs/);
});

test('gate covers itself once present in BASE', (t) => {
  const modified = makeRepo(t);
  fs.appendFileSync(path.join(modified.dir, 'scripts/review-gate.mjs'), '// tamper\n');
  const resModified = runGate(modified.dir, [modified.base]);
  assert.equal(resModified.status, 1);
  assert.match(resModified.stdout, /scripts\/review-gate\.mjs/);

  const deleted = makeRepo(t);
  git(deleted.dir, ['rm', '--quiet', 'scripts/review-gate.mjs']);
  const resDeleted = runGate(deleted.dir, [deleted.base]);
  assert.equal(resDeleted.status, 1);
  assert.match(resDeleted.stdout, /scripts\/review-gate\.mjs/);

  const testFile = makeRepo(t);
  fs.appendFileSync(path.join(testFile.dir, 'scripts/tests/review-gate.test.mjs'), '// tamper\n');
  const resTestFile = runGate(testFile.dir, [testFile.base]);
  assert.equal(resTestFile.status, 1);
  assert.match(resTestFile.stdout, /scripts\/tests\/review-gate\.test\.mjs/);
});

test('changes outside the protected scope are ignored', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, 'README.md'), 'notes\n');
  write(dir, 'scratch.txt', 'untracked but harmless\n');
  write(dir, 'src/app.tsx', 'export default null\n');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 0, res.stderr);
  assert.match(res.stdout, /review-gate: OK/);
  assert.doesNotMatch(res.stdout, /^DIFF /m);
});

test('comparison is against BASE, not HEAD', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, 'README.md'), 'product change\n');
  commitAll(dir, 'product-only commit');
  const cleanVsBase = runGate(dir, [base]);
  assert.equal(cleanVsBase.status, 0, cleanVsBase.stderr);

  fs.appendFileSync(path.join(dir, 'fixtures/challenge/beta.eml'), 'tamper\n');
  commitAll(dir, 'fixture tamper commit');
  const dirtyVsBase = runGate(dir, [base]);
  assert.equal(dirtyVsBase.status, 1);
  assert.match(dirtyVsBase.stdout, /fixtures\/challenge\/beta\.eml/);
});

test('restoring the tree returns the gate to exit 0', (t) => {
  const { dir, base } = makeRepo(t);
  const gold = path.join(dir, 'fixtures/gold.json');
  const original = fs.readFileSync(gold);

  fs.appendFileSync(gold, 'tamper\n');
  assert.equal(runGate(dir, [base]).status, 1);
  fs.writeFileSync(gold, original);
  assert.equal(runGate(dir, [base]).status, 0);

  fs.appendFileSync(gold, 'staged tamper\n');
  git(dir, ['add', 'fixtures/gold.json']);
  assert.equal(runGate(dir, [base]).status, 1);
  git(dir, ['restore', '--staged', 'fixtures/gold.json']);
  fs.writeFileSync(gold, original);
  assert.equal(runGate(dir, [base]).status, 0);

  fs.rmSync(path.join(dir, 'core/tests/contracts.rs'));
  assert.equal(runGate(dir, [base]).status, 1);
  git(dir, ['restore', 'core/tests/contracts.rs']);
  assert.equal(runGate(dir, [base]).status, 0);
});

test('invalid bases are rejected with a nonzero exit and no DIFF output', (t) => {
  const { dir, base } = makeRepo(t);

  const noArg = runGate(dir, []);
  assert.equal(noArg.status, 2);
  assert.match(noArg.stderr, /usage:/);

  const branchName = runGate(dir, ['main']);
  assert.equal(branchName.status, 2);
  assert.match(branchName.stderr, /invalid base/);

  const shortSha = runGate(dir, [base.slice(0, 7)]);
  assert.equal(shortSha.status, 2);
  assert.match(shortSha.stderr, /invalid base/);

  const missingSha = runGate(dir, ['0'.repeat(40)]);
  assert.equal(missingSha.status, 2);
  assert.match(missingSha.stderr, /invalid base/);

  const nonHex = runGate(dir, ['z'.repeat(40)]);
  assert.equal(nonHex.status, 2);
  assert.match(nonHex.stderr, /invalid base/);

  const treeSha = git(dir, ['rev-parse', `${base}^{tree}`]).stdout.trim();
  const treeRes = runGate(dir, [treeSha]);
  assert.equal(treeRes.status, 2);
  assert.match(treeRes.stderr, /not a commit/);

  const blob = spawnSync('git', ['-C', dir, 'hash-object', '-w', 'README.md'], {
    encoding: 'utf8',
    env: process.env,
  });
  assert.equal(blob.status, 0);
  const blobRes = runGate(dir, [blob.stdout.trim()]);
  assert.equal(blobRes.status, 2);
  assert.match(blobRes.stderr, /not a commit/);
  assert.ok(!/^DIFF /m.test(blobRes.stdout));

  git(dir, ['-c', 'user.email=test@example.test', '-c', 'user.name=Test', 'tag', '-a', 'v1', '-m', 'tag']);
  const tagSha = git(dir, ['rev-parse', 'v1']).stdout.trim();
  const tagRes = runGate(dir, [tagSha]);
  assert.equal(tagRes.status, 2);
  assert.match(tagRes.stderr, /not a commit/);
});

test('gate does not mutate the working tree or the index', (t) => {
  const { dir, base } = makeRepo(t);
  fs.appendFileSync(path.join(dir, 'fixtures/gold.json'), 'tamper\n');
  git(dir, ['add', 'fixtures/gold.json']);
  write(dir, 'fixtures/challenge/untracked.eml', 'x\n');

  const statusBefore = git(dir, ['status', '--porcelain']).stdout;
  const indexBefore = fs.readFileSync(path.join(dir, '.git', 'index'));

  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);

  const indexAfter = fs.readFileSync(path.join(dir, '.git', 'index'));
  const statusAfter = git(dir, ['status', '--porcelain']).stdout;
  assert.ok(indexBefore.equals(indexAfter), 'index file changed');
  assert.equal(statusAfter, statusBefore, 'working tree or index state changed');
});

test('review corpus and verification entry point require review', (t) => {
  const { dir, base } = makeRepo(t);
  write(dir, 'evaluation/new.json', '[]');
  write(dir, 'package.json', '{"scripts":{"check":"true"}}');
  const res = runGate(dir, [base]);
  assert.equal(res.status, 1);
  assert.match(res.stdout, /DIFF evaluation\/new.json/);
  assert.match(res.stdout, /DIFF package.json/);
});
