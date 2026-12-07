#!/usr/bin/env node
// Independent acceptance gate for evaluator-adjacent files.
//
// Usage: node scripts/review-gate.mjs BASE_COMMIT
//
// BASE_COMMIT is a full object SHA supplied by the reviewer and trusted as the
// reference point. It must be a full-length hex SHA that resolves to a commit
// object in this repository. This gate detects tampering only; it does not
// authenticate the caller and does not sandbox anything.
//
// The gate compares BASE_COMMIT against both the index and the working tree and
// reports every change (staged, unstaged, deleted, moved/renamed, mode or
// type changes) that touches the protected surfaces:
//
//   fixtures/                gold.json (compiled in) plus the fixtures/challenge
//                            directory the evaluator globs at runtime, and mail sources
//   core/src/bin/            approved evaluator binaries (npm run eval)
//   core/tests/              Rust baseline tests (cargo auto-discovers every file)
//   tests/                   Playwright baseline specs and *-snapshots pixel baselines
//   playwright.config.ts     selects testDir and therefore pixel baseline locations
//   scripts/review-gate.mjs  this gate itself, once present in BASE_COMMIT
//   scripts/tests/           files of this gate present in BASE_COMMIT
//
// It also reports unexpected untracked files (even ones hidden by ignore rules)
// inside the glob-sensitive trees above, because they can alter gold/fixture
// globbing or pixel baseline selection. New files are allowed only under the
// expansion directories (scripts/tests/).
//
// The gate is read-only: every git invocation runs with --no-optional-locks and
// GIT_OPTIONAL_LOCKS=0, so neither the working tree nor the index is modified.
//
// Output: one line per differing path (DIFF ...) plus allowed expansion files,
// then a verdict line. Exit codes: 0 = no protected differences, 1 = differences
// found, 2 = invalid base, usage error, or not inside a git work tree.

import { spawnSync } from 'node:child_process';
import process from 'node:process';

const SELF_PATH = 'scripts/review-gate.mjs';

// Directories whose contents are protected against any change, including new
// files, because additions there change gold/fixture globbing, baseline test
// discovery, or pixel baseline selection.
const PROTECTED_PREFIXES = ['evaluation/', 'fixtures/', 'core/src/bin/', 'core/tests/', 'tests/'];

// Individual protected files outside those prefixes.
const PROTECTED_EXACT = new Set(['playwright.config.ts', 'package.json']);

// New files are permitted only under these expansion directories. Modifying or
// deleting files that already exist there (in BASE or in the index) is still
// reported.
const EXPANSION_PREFIXES = ['scripts/tests/'];

// Any path with a "*-snapshots" segment is a pixel baseline area.
const SNAPSHOT_SEGMENT_SUFFIX = '-snapshots';

// Directory prefixes scanned for untracked files even when ignore rules hide
// them (an ignored file in a globbed directory still affects the evaluator).
const SENSITIVE_SCAN_PREFIXES = ['evaluation', 'fixtures', 'core/src/bin', 'core/tests', 'tests', 'scripts'];

const STATUS_WORDS = {
  A: 'added',
  D: 'deleted',
  M: 'modified',
  T: 'typechange',
  U: 'unmerged',
};

function usage(stream) {
  stream.write('usage: node scripts/review-gate.mjs BASE_COMMIT\n');
  stream.write('BASE_COMMIT must be a full hex SHA of a commit in this repository.\n');
}

function fail(message) {
  process.stderr.write(`review-gate: ${message}\n`);
  return 2;
}

function git(toplevel, args) {
  const res = spawnSync('git', ['--no-optional-locks', ...args], {
    cwd: toplevel,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, GIT_OPTIONAL_LOCKS: '0' },
  });
  if (res.error) throw res.error;
  return res;
}

function mustGit(toplevel, args, what) {
  const res = git(toplevel, args);
  if (res.status !== 0) {
    throw new Error(`${what} failed: ${res.stderr.trim()}`);
  }
  return res.stdout;
}

// Parse `git diff --raw -z` output. Records are NUL-separated:
//   :<oldMode> <newMode> <oldSha> <newSha> <STATUS>[score] NUL path NUL
// and for renames/copies two paths follow the meta field.
function parseRawDiff(out, source, entries) {
  const tokens = out.split('\0');
  let i = 0;
  while (i < tokens.length) {
    const token = tokens[i];
    i += 1;
    if (!token.startsWith(':')) continue;
    const meta = token.slice(1).split(' ');
    const [oldMode, newMode, , , statusField] = meta;
    const letter = statusField[0];
    if (letter === 'R' || letter === 'C') {
      const oldPath = tokens[i];
      const newPath = tokens[i + 1];
      i += 2;
      entries.push({
        path: oldPath,
        status: letter === 'R' ? 'renamed-from' : 'copied-from',
        oldMode,
        newMode,
        source,
      });
      entries.push({
        path: newPath,
        status: letter === 'R' ? 'renamed-to' : 'copied-to',
        oldMode,
        newMode,
        source,
      });
    } else {
      const path = tokens[i];
      i += 1;
      entries.push({ path, status: letter, oldMode, newMode, source });
    }
  }
}

function descriptor(entry) {
  if (entry.source === 'untracked') return 'untracked';
  if (entry.source === 'ignored') return 'untracked (hidden by ignore rules)';
  if (entry.status === 'renamed-from') return `renamed away (${entry.source})`;
  if (entry.status === 'renamed-to') return `renamed in (${entry.source})`;
  if (entry.status === 'copied-from') return `copied away (${entry.source})`;
  if (entry.status === 'copied-to') return `copied in (${entry.source})`;
  let word = STATUS_WORDS[entry.status] || `status ${entry.status}`;
  if (entry.oldMode && entry.newMode && entry.oldMode !== entry.newMode) {
    word += ` mode ${entry.oldMode}->${entry.newMode}`;
  }
  return `${word} (${entry.source})`;
}

function isAddition(entry) {
  return (
    entry.status === 'A' ||
    entry.status === 'renamed-to' ||
    entry.status === 'copied-to' ||
    entry.source === 'untracked' ||
    entry.source === 'ignored'
  );
}

function classify(path, selfInBase) {
  if (EXPANSION_PREFIXES.some((prefix) => path.startsWith(prefix))) return 'expansion';
  const segments = path.split('/');
  if (segments.some((segment) => segment.endsWith(SNAPSHOT_SEGMENT_SUFFIX))) return 'protected';
  if (PROTECTED_PREFIXES.some((prefix) => path.startsWith(prefix))) return 'protected';
  if (PROTECTED_EXACT.has(path)) return 'protected';
  if (selfInBase && path === SELF_PATH) return 'protected';
  return 'other';
}

function main(argv) {
  if (argv.length !== 1) {
    usage(process.stderr);
    return 2;
  }
  const baseArg = argv[0];

  const top = git(process.cwd(), ['rev-parse', '--show-toplevel']);
  if (top.status !== 0) {
    return fail('not inside a git work tree');
  }
  const toplevel = top.stdout.trim();

  let objectFormat;
  try {
    objectFormat = mustGit(toplevel, ['rev-parse', '--show-object-format'], 'object format').trim();
  } catch (error) {
    return fail(String(error.message || error));
  }
  const hexLength = objectFormat === 'sha256' ? 64 : 40;
  if (!new RegExp(`^[0-9a-f]{${hexLength}}$`).test(baseArg)) {
    return fail(`invalid base '${baseArg}': expected a full ${hexLength}-hex-digit SHA`);
  }
  const objectType = git(toplevel, ['cat-file', '-t', baseArg]);
  if (objectType.status !== 0 || objectType.stdout.trim() !== 'commit') {
    return fail(`invalid base '${baseArg}': not a commit object in this repository`);
  }
  let base;
  try {
    base = mustGit(toplevel, ['rev-parse', `${baseArg}^{commit}`], 'base resolution').trim();
  } catch (error) {
    return fail(String(error.message || error));
  }

  // Self-coverage: once the gate exists in BASE, changes to it are reported.
  const selfInBase = git(toplevel, ['cat-file', '-e', `${base}:${SELF_PATH}`]).status === 0;

  const entries = [];
  try {
    parseRawDiff(
      mustGit(toplevel, ['diff', '--raw', '-z', '-M', '--full-index', '--cached', base], 'staged diff'),
      'index',
      entries,
    );
    parseRawDiff(
      mustGit(toplevel, ['diff', '--raw', '-z', '-M', '--full-index', base], 'worktree diff'),
      'worktree',
      entries,
    );
    const untracked = mustGit(
      toplevel,
      ['ls-files', '-z', '--others', '--exclude-standard'],
      'untracked listing',
    );
    for (const path of untracked.split('\0')) {
      if (path) entries.push({ path, status: 'A', source: 'untracked' });
    }
    const ignored = mustGit(
      toplevel,
      ['ls-files', '-z', '--others', '--ignored', '--exclude-standard', '--', ...SENSITIVE_SCAN_PREFIXES],
      'ignored listing',
    );
    for (const path of ignored.split('\0')) {
      if (path) entries.push({ path, status: 'A', source: 'ignored' });
    }
  } catch (error) {
    return fail(String(error.message || error));
  }

  const flagged = new Map();
  const allowed = [];
  for (const entry of entries) {
    const kind = classify(entry.path, selfInBase);
    if (kind === 'other') continue;
    if (kind === 'expansion' && isAddition(entry)) {
      allowed.push(entry.path);
      continue;
    }
    if (!flagged.has(entry.path)) flagged.set(entry.path, new Set());
    flagged.get(entry.path).add(descriptor(entry));
  }

  for (const path of [...flagged.keys()].sort()) {
    process.stdout.write(`DIFF ${path} :: ${[...flagged.get(path)].sort().join(', ')}\n`);
  }
  for (const path of [...new Set(allowed)].sort()) {
    process.stdout.write(`allowed ${path} :: new file in expansion directory\n`);
  }

  if (flagged.size > 0) {
    process.stdout.write(
      `review-gate: FAIL — ${flagged.size} protected difference(s) vs ${base}\n`,
    );
    return 1;
  }
  process.stdout.write(`review-gate: OK — no protected differences vs ${base}\n`);
  return 0;
}

try {
  process.exitCode = main(process.argv.slice(2));
} catch (error) {
  process.stderr.write(`review-gate: ${error.message || error}\n`);
  process.exitCode = 2;
}
