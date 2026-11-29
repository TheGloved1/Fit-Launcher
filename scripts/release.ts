#!/usr/bin/env bun

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline/promises';

type Version = { major: number; minor: number; patch: number; prerelease?: string };

const args = process.argv.slice(2);
const dryRun = args.includes('--dry-run');
const noPush = args.includes('--no-push');
const noChangelog = args.includes('--no-changelog');
const yes = args.includes('--yes');
const positional = args.filter((arg) => !arg.startsWith('--'));

function run(command: string, commandArgs: string[], options: { quiet?: boolean } = {}): string {
  return execFileSync(command, commandArgs, {
    cwd: process.cwd(),
    encoding: 'utf8',
    stdio: options.quiet ? ['ignore', 'pipe', 'ignore'] : 'inherit',
  }).toString().trim();
}

function parseVersion(value: string): Version {
  const match = value.match(/^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$/);
  if (!match) throw new Error(`Invalid semantic version: ${value}`);
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    prerelease: match[4],
  };
}

function formatVersion(version: Version): string {
  return `${version.major}.${version.minor}.${version.patch}${version.prerelease ? `-${version.prerelease}` : ''}`;
}

function nextVersion(current: string, requested: string): string {
  const parsed = parseVersion(current);
  if (/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(requested)) return requested;

  if (requested === 'beta') {
    const beta = parsed.prerelease?.match(/^beta\.(\d+)$/);
    return formatVersion({
      ...parsed,
      patch: beta ? parsed.patch : parsed.patch + 1,
      prerelease: `beta.${beta ? Number(beta[1]) + 1 : 1}`,
    });
  }

  const bump = requested || 'patch';
  if (!['major', 'minor', 'patch'].includes(bump)) {
    throw new Error(`Expected major, minor, patch, beta, or an explicit version; received ${requested}`);
  }
  const next = { major: parsed.major, minor: parsed.minor, patch: parsed.patch, prerelease: undefined };
  if (bump === 'major') {
    next.major += 1;
    next.minor = 0;
    next.patch = 0;
  } else if (bump === 'minor') {
    next.minor += 1;
    next.patch = 0;
  } else {
    next.patch += 1;
  }
  return formatVersion(next);
}

function changelog(version: string): string {
  const previous = run('git', ['tag', '--list', 'v*', '--sort=-creatordate'], { quiet: true })
    .split('\n')
    .find(Boolean);
  const range = previous ? `${previous}..HEAD` : 'HEAD';
  const subjects = run('git', ['log', range, '--pretty=format:%s'], { quiet: true })
    .split('\n')
    .filter(Boolean)
    .filter((subject) => !/^chore:\s*release\s+v/i.test(subject));
  const sections = new Map<string, string[]>();
  const headings = new Map([
    ['feat', 'Added'],
    ['fix', 'Fixed'],
    ['perf', 'Changed'],
    ['refactor', 'Changed'],
    ['chore', 'Maintenance'],
  ]);
  for (const subject of subjects) {
    const type = subject.match(/^([a-z]+)(?:\([^)]*\))?!?:\s*(.+)$/i);
    const heading = headings.get(type?.[1].toLowerCase() ?? '') ?? 'Other';
    const entry = type?.[2] ?? subject;
    sections.set(heading, [...(sections.get(heading) ?? []), `- ${entry}`]);
  }
  const body = [...sections.entries()]
    .map(([heading, entries]) => `## ${heading}\n\n${entries.join('\n')}`)
    .join('\n\n');
  return `# [${version}] - ${new Date().toISOString().slice(0, 10)}\n\n${body || 'Maintenance release.'}\n`;
}

function usage(): never {
  console.log(`Usage: bun run release [major|minor|patch|beta|VERSION] [options]

Options:
  --yes              Skip confirmation (still requires a clean tree)
  --no-push          Create the commit and tag without pushing
  --no-changelog     Skip changelog files
  --dry-run          Show the next version without changing files`);
  process.exit(0);
}

if (args.includes('--help') || args.includes('-h')) usage();

const packageJson = JSON.parse(readFileSync('package.json', 'utf8')) as { version: string };
const current = packageJson.version;
const next = nextVersion(current, positional[0] ?? 'patch');
console.log(`Release: ${current} -> ${next}`);

if (dryRun) process.exit(0);

const status = run('git', ['status', '--porcelain'], { quiet: true });
if (status) throw new Error('Working tree is not clean. Commit or stash changes before releasing.');
const branch = run('git', ['branch', '--show-current'], { quiet: true });
if (!['master', 'main'].includes(branch)) throw new Error(`Release must run from master or main, not ${branch}.`);

if (!yes) {
  const rl = createInterface({ input: process.stdin, output: process.stdout });
  const answer = await rl.question(`Create and push v${next}? [y/N] `);
  rl.close();
  if (answer.trim().toLowerCase() !== 'y') process.exit(0);
}

packageJson.version = next;
writeFileSync('package.json', `${JSON.stringify(packageJson, null, 2)}\n`);
run('bun', ['run', 'sync-version']);

const files = ['package.json', 'src-tauri/Cargo.toml', 'src-tauri/Cargo.lock', 'src-tauri/tauri.conf.json'];
if (!noChangelog) {
  const entry = changelog(next);
  mkdirSync('changelogs', { recursive: true });
  writeFileSync(`changelogs/v${next}.md`, entry.replace(/^# \[[^\]]+\].*\n\n/, ''));
  const existing = existsSync('CHANGELOG.md') ? readFileSync('CHANGELOG.md', 'utf8').trim() : '';
  writeFileSync('CHANGELOG.md', `${entry}\n${existing ? `\n${existing}\n` : ''}`);
  files.push('changelogs/v' + next + '.md', 'CHANGELOG.md');
}

run('git', ['add', ...files]);
run('git', ['commit', '-m', `chore: release v${next}`]);
run('git', ['tag', '-a', `v${next}`, '-m', `Release v${next}`]);
if (!noPush) run('git', ['push', 'origin', branch, '--tags']);
console.log(`Released v${next}. GitHub Actions will publish the Linux bundles.`);
