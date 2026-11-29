#!/usr/bin/env bun

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { fstatSync } from 'node:fs';
import { stdin as input, stdout as output } from 'node:process';
import { createInterface } from 'node:readline/promises';

type ParsedVersion = {
  major: number;
  minor: number;
  patch: number;
  prerelease: string | null;
};

type UndoLog = {
  version: { from: string; to: string };
  timestamp: string;
  branch: string;
  commit: string;
  tag: string;
  files: Record<string, string | null>;
  created: string[];
};

const args = process.argv.slice(2);
const dryRun = args.includes('--dry-run');
const noPush = args.includes('--no-push');
const noChangelog = args.includes('--no-changelog');
const yes = args.includes('--yes');
const force = args.includes('--force') || args.includes('-f');
const UNDO_FILE = '.release-undo.json';

const rl = createInterface({ input, output });
let pendingRevert: { files: Record<string, string | null>; created: string[]; stashed: boolean } | null = null;

function isPipedInput(): boolean {
  try {
    const stat = fstatSync(0);
    return stat.isFIFO() || stat.isFile();
  } catch {
    return input.isTTY === false;
  }
}

async function ask(question: string): Promise<string> {
  if (!isPipedInput()) return rl.question(question);
  const answer = await new Promise<string>((resolve) => {
    process.stdin.once('data', (data) => resolve(String(data).split(/\r?\n/)[0] ?? ''));
  });
  output.write(question + answer + '\n');
  return answer;
}

function run(command: string, commandArgs: string[], quiet = false): string {
  const result = execFileSync(command, commandArgs, {
    encoding: 'utf8',
    stdio: quiet ? ['ignore', 'pipe', 'ignore'] : 'inherit',
  });
  return typeof result === 'string' ? result.trim() : '';
}

function tryRun(command: string, commandArgs: string[]): string | null {
  try {
    return run(command, commandArgs, true);
  } catch {
    return null;
  }
}

function parseVersion(value: string): ParsedVersion {
  const match = value.match(/^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/);
  if (!match) throw new Error(`Invalid semantic version: "${value}" (expected MAJOR.MINOR.PATCH)`);
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    prerelease: match[4] ?? null,
  };
}

function formatVersion(version: ParsedVersion): string {
  const base = `${version.major}.${version.minor}.${version.patch}`;
  return version.prerelease ? `${base}-${version.prerelease}` : base;
}

function resolveNextVersion(current: string, bump: string, betaModifier: boolean): string {
  const version = parseVersion(current);
  if (bump === 'beta') {
    const existingBeta = version.prerelease?.match(/^beta\.(\d+)$/);
    if (version.prerelease && !existingBeta) {
      throw new Error(`Cannot increment non-beta prerelease: ${version.prerelease}`);
    }
    return formatVersion({
      major: version.major,
      minor: version.minor,
      patch: existingBeta ? version.patch : version.patch + 1,
      prerelease: `beta.${existingBeta ? Number(existingBeta[1]) + 1 : 1}`,
    });
  }

  let next: ParsedVersion;
  switch (bump) {
    case 'major':
      next = { major: version.major + 1, minor: 0, patch: 0, prerelease: null };
      break;
    case 'minor':
      next = { major: version.major, minor: version.minor + 1, patch: 0, prerelease: null };
      break;
    case 'patch':
      next = { major: version.major, minor: version.minor, patch: version.patch + 1, prerelease: null };
      break;
    default:
      parseVersion(bump);
      return bump;
  }
  if (betaModifier) next.prerelease = 'beta.1';
  return formatVersion(next);
}

function releaseTags(): string[] {
  return run('git', ['tag', '--list', 'v*', '--sort=creatordate'], true)
    .split('\n')
    .filter((tag) => /^v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(tag));
}

function normalize(value: string): string {
  return value.toLowerCase().replace(/[^\p{L}\p{N}\s]/gu, '').replace(/\s+/g, ' ').trim();
}

function dedupe(entries: string[]): string[] {
  const kept: { raw: string; normalized: string }[] = [];
  for (const raw of entries) {
    const normalized = normalize(raw);
    if (!normalized) continue;
    const existing = kept.find((entry) => entry.normalized === normalized || entry.normalized.includes(normalized) || normalized.includes(entry.normalized));
    if (existing) {
      if (normalized.length > existing.normalized.length) {
        existing.raw = raw;
        existing.normalized = normalized;
      }
    } else {
      kept.push({ normalized, raw });
    }
  }
  return kept.map((entry) => entry.raw);
}

function generateChangelog(version: string, baseTag?: string, endTag = 'HEAD'): { full: string; body: string } {
  const start = baseTag ?? (endTag === 'HEAD' ? releaseTags().at(-1) : undefined);
  const range = start && start !== endTag ? `${start}..${endTag}` : endTag;
  const commits = run('git', ['log', range, '--pretty=format:%s', '--reverse'], true)
    .split('\n')
    .filter(Boolean)
    .filter((subject) => !/^chore:\s*release\s+v/i.test(subject));

  type Entry = { scope: string | null; message: string };
  const groups: Record<string, Entry[]> = { Added: [], Changed: [], Fixed: [], Maintenance: [], Other: [] };
  const reverted = new Set<string>();
  const parsedEntries: { type: string; entry: Entry }[] = [];

  for (const subject of commits) {
    const revert = subject.match(/^[Rr]evert "(.+)"$/);
    const source = revert?.[1] ?? subject;
    const match = source.match(/^([a-z]+)(?:\(([^)]+)\))?!?:\s*(.+)$/i);
    if (!match) {
      groups.Other.push({ message: subject, scope: null });
      continue;
    }
    const entry = { message: match[3], scope: match[2] ?? null };
    if (revert) {
      reverted.add(normalize(`${entry.scope ?? ''} ${entry.message}`));
      continue;
    }
    parsedEntries.push({ entry, type: match[1].toLowerCase() });
  }

  for (const { entry, type } of parsedEntries) {
    const key = normalize(`${entry.scope ?? ''} ${entry.message}`);
    if (reverted.has(key)) continue;
    const group = type === 'feat' ? 'Added' : type === 'fix' ? 'Fixed' : ['refactor', 'perf', 'style'].includes(type) ? 'Changed' : type === 'chore' ? 'Maintenance' : 'Other';
    groups[group].push(entry);
  }

  const sections = Object.entries(groups)
    .map(([name, entries]) => {
      const byScope = new Map<string | null, string[]>();
      for (const entry of entries) byScope.set(entry.scope, [...(byScope.get(entry.scope) ?? []), entry.message]);
      const lines: string[] = [];
      for (const [scope, messages] of byScope) {
        for (const message of dedupe(messages)) lines.push(scope ? `- **${scope}**: ${message}` : `- ${message}`);
      }
      return lines.length ? `## ${name}\n\n${lines.join('\n')}` : '';
    })
    .filter(Boolean);

  const body = sections.join('\n\n') || 'Maintenance release.';
  return {
    body,
    full: `# [${version}] - ${new Date().toISOString().slice(0, 10)}\n\n${body}\n`,
  };
}

function snapshot(files: string[]): Record<string, string | null> {
  return Object.fromEntries(files.map((file) => [file, existsSync(file) ? readFileSync(file, 'utf8') : null]));
}

function restore(files: Record<string, string | null>, created: string[], stashed: boolean): void {
  for (const [file, contents] of Object.entries(files)) {
    if (contents === null) {
      if (existsSync(file)) rmSync(file);
    } else {
      writeFileSync(file, contents);
    }
  }
  for (const file of created) if (existsSync(file)) rmSync(file);
  if (stashed) tryRun('git', ['stash', 'pop']);
}

function fail(message: string): never {
  if (pendingRevert) {
    restore(pendingRevert.files, pendingRevert.created, pendingRevert.stashed);
    pendingRevert = null;
  }
  throw new Error(message);
}

function showUsage(): never {
  console.log(`Usage: bun run release [command] [flags]

Semantic-version bumps:
  major                  0.1.0 -> 1.0.0
  minor                  0.1.0 -> 0.2.0
  patch                  0.1.0 -> 0.1.1
  patch beta             0.1.0 -> 0.1.1-beta.1
  beta                   0.1.1-beta.1 -> 0.1.1-beta.2
  X.Y.Z[-prerelease.N]   Use an explicit SemVer

Commands:
  changelog [bump]       Preview generated release notes
  rechangelog            Regenerate all tag changelogs and CHANGELOG.md
  status                 Show/watch the GitHub release workflow
  undo                   Undo the most recent local release

Flags:
  --yes                  Skip confirmation
  --no-changelog         Skip changelog files
  --no-push              Commit and tag locally without pushing
  --dry-run              Do not modify files
  --once                With status, print one snapshot and exit
  --run <id>            With status, watch a specific workflow run
  --force, -f            Allow undo after later commits
  --help, -h             Show this help`);
  process.exit(0);
}

async function undoRelease(): Promise<void> {
  const log = existsSync(UNDO_FILE) ? (JSON.parse(readFileSync(UNDO_FILE, 'utf8')) as UndoLog) : null;
  if (!log) fail('No release undo log found.');
  const head = run('git', ['rev-parse', 'HEAD'], true);
  if (!force && head !== log.commit) fail(`HEAD is past ${log.commit.slice(0, 7)}; use --force to undo anyway.`);
  if (!dryRun && !yes && (await ask(`Undo ${log.tag}, delete its remote tag/release, and restore files? (y/N) `)).toLowerCase() !== 'y') return;

  if (!dryRun) {
    tryRun('git', ['tag', '-d', log.tag]);
    tryRun('git', ['push', 'origin', `:refs/tags/${log.tag}`]);
    tryRun('gh', ['release', 'delete', log.tag, '--repo', 'TheGloved1/Fit-Launcher', '--yes']);
    restore(log.files, log.created, false);
    rmSync(UNDO_FILE);
  }
  console.log(`Undid ${log.tag}.`);
}

async function regenerateChangelogs(): Promise<void> {
  const tags = releaseTags();
  if (!tags.length) fail('No SemVer tags found.');
  if (!dryRun && !yes && (await ask(`Regenerate ${tags.length} changelogs and CHANGELOG.md? (y/N) `)).toLowerCase() !== 'y') return;

  const entries: string[] = [];
  let previous: string | undefined;
  for (const tag of tags) {
    const version = tag.slice(1);
    const generated = generateChangelog(version, previous, tag);
    entries.unshift(generated.full.trim());
    if (!dryRun) {
      mkdirSync('changelogs', { recursive: true });
      writeFileSync(`changelogs/${tag}.md`, `${generated.body}\n`);
    }
    previous = tag;
  }
  if (!dryRun) writeFileSync('CHANGELOG.md', `${entries.join('\n\n')}\n`);
  console.log(dryRun ? 'Changelog regeneration preview complete.' : `Regenerated ${tags.length} changelogs.`);
}

async function workflowStatus(): Promise<void> {
  const runFlag = args.indexOf('--run');
  const requested = runFlag >= 0 ? args[runFlag + 1] : undefined;
  const runId = requested ?? JSON.parse(run('gh', ['run', 'list', '--workflow', 'main.yml', '--limit', '1', '--json', 'databaseId'], true))[0]?.databaseId;
  if (!runId) fail('No release workflow run found.');
  const once = args.includes('--once');
  if (once) {
    console.log(run('gh', ['run', 'view', String(runId), '--repo', 'TheGloved1/Fit-Launcher'], true));
  } else {
    run('gh', ['run', 'watch', String(runId), '--repo', 'TheGloved1/Fit-Launcher', '--interval', '10', '--exit-status']);
  }
}

async function previewChangelog(bump: string): Promise<void> {
  const packageJson = JSON.parse(readFileSync('package.json', 'utf8')) as { version: string };
  const betaModifier = bump === 'beta' || args.includes('beta');
  const requested = bump === 'beta' ? 'beta' : bump || 'patch';
  const next = resolveNextVersion(packageJson.version, requested, betaModifier && requested !== 'beta');
  const generated = generateChangelog(next);
  console.log(`\n=== CHANGELOG.md entry ===\n\n${generated.full}\n=== Release body ===\n\n${generated.body}`);
}

async function createRelease(): Promise<void> {
  const packageJson = JSON.parse(readFileSync('package.json', 'utf8')) as { version: string };
  const currentVersion = packageJson.version;
  const betaModifier = args.includes('beta');
  const positional = args.filter((arg) => !arg.startsWith('--') && arg !== 'beta');
  const bump = positional[0] ?? (betaModifier ? 'beta' : 'patch');
  if (betaModifier && bump !== 'beta' && !['major', 'minor', 'patch'].includes(bump)) {
    fail('The beta modifier only works with major, minor, or patch.');
  }
  const next = resolveNextVersion(packageJson.version, bump, betaModifier && bump !== 'beta');
  console.log(`  current : ${currentVersion}\n  next    : ${next}`);
  if (dryRun) return;

  const status = run('git', ['status', '--porcelain'], true);
  let stashed = false;
  if (status) {
    if (!input.isTTY) fail('Uncommitted changes detected in non-interactive mode.');
    const choice = (await ask('[s] stash & continue, [c] continue anyway, [a] abort (a): ')).toLowerCase();
    if (choice === 's') {
      run('git', ['stash', 'push', '--include-untracked', '-m', `release: before v${next}`]);
      stashed = true;
    } else if (choice !== 'c') return;
  }

  const branch = run('git', ['branch', '--show-current'], true);
  if (branch !== 'master' && branch !== 'main') fail(`Release must run from master or main, not ${branch}.`);
  if (!yes && (await ask(`Proceed with release v${next}? (Y/n) `)).toLowerCase() === 'n') {
    if (stashed) run('git', ['stash', 'pop']);
    return;
  }

  const versionFiles = ['package.json', 'src-tauri/Cargo.toml', 'src-tauri/Cargo.lock', 'src-tauri/tauri.conf.json', 'CHANGELOG.md'];
  const files = snapshot(versionFiles);
  const created: string[] = [];
  pendingRevert = { created, files, stashed };
  let committed = false;
  try {
    packageJson.version = next;
    writeFileSync('package.json', `${JSON.stringify(packageJson, null, 2)}\n`);
    run('bun', ['run', 'sync-version']);
    const filesToAdd = versionFiles.slice(0, 4);
    if (!noChangelog) {
      const generated = generateChangelog(next);
      mkdirSync('changelogs', { recursive: true });
      const notes = `changelogs/v${next}.md`;
      writeFileSync(notes, `${generated.body}\n`);
      created.push(notes);
      filesToAdd.push(notes);
      if (!next.includes('-beta.')) {
        const existing = existsSync('CHANGELOG.md') ? readFileSync('CHANGELOG.md', 'utf8').trim() : '';
        writeFileSync('CHANGELOG.md', `${generated.full}\n${existing ? `\n${existing}\n` : ''}`);
        filesToAdd.push('CHANGELOG.md');
      }
    }
    run('git', ['add', ...filesToAdd]);
    run('git', ['commit', '-m', `chore: release v${next}`]);
    committed = true;
    run('git', ['tag', '-a', `v${next}`, '-m', `Release v${next}`]);
    const commit = run('git', ['rev-parse', 'HEAD'], true);
    writeFileSync(UNDO_FILE, `${JSON.stringify({ branch, commit, created, files, tag: `v${next}`, timestamp: new Date().toISOString(), version: { from: currentVersion, to: next } }, null, 2)}\n`);
    if (!noPush) run('git', ['push', 'origin', branch, '--tags']);
    if (stashed) run('git', ['stash', 'pop']);
    pendingRevert = null;
    console.log(`Released v${next}. GitHub Actions will publish the Linux bundles.`);
  } catch (error) {
    if (!committed) {
      restore(files, created, stashed);
    }
    pendingRevert = null;
    throw error;
  }
}

async function main(): Promise<void> {
  if (args.includes('--help') || args.includes('-h') || args[0] === 'help') showUsage();
  if (args[0] === 'undo' || args.includes('--undo')) return undoRelease();
  if (args[0] === 'rechangelog') return regenerateChangelogs();
  if (args[0] === 'status') return workflowStatus();
  if (args[0] === 'changelog') return previewChangelog(args.slice(1).find((arg) => !arg.startsWith('--')) ?? 'patch');
  return createRelease();
}

main()
  .catch((error) => {
    if (pendingRevert) {
      restore(pendingRevert.files, pendingRevert.created, pendingRevert.stashed);
      pendingRevert = null;
    }
    console.error(`Release script failed: ${error instanceof Error ? error.message : error}`);
    process.exitCode = 1;
  })
  .finally(() => rl.close());
