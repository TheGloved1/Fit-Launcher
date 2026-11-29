#!/usr/bin/env bun

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline/promises';

type ParsedVersion = {
  major: number;
  minor: number;
  patch: number;
  prerelease: string | null;
};

const args = process.argv.slice(2);
const dryRun = args.includes('--dry-run');
const noPush = args.includes('--no-push');
const noChangelog = args.includes('--no-changelog');
const yes = args.includes('--yes');
const positional = args.filter((arg) => !arg.startsWith('--'));

function run(command: string, commandArgs: string[], quiet = false): string {
  return execFileSync(command, commandArgs, {
    encoding: 'utf8',
    stdio: quiet ? ['ignore', 'pipe', 'ignore'] : 'inherit',
  }).trim();
}

function parseVersion(value: string): ParsedVersion {
  const match = value.match(/^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/);
  if (!match) {
    throw new Error(`Invalid semantic version: "${value}" (expected MAJOR.MINOR.PATCH)`);
  }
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

function resolveNextVersion(current: string, bump: string, beta = false): string {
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
  if (beta) next.prerelease = 'beta.1';
  return formatVersion(next);
}

function generateChangelog(version: string): { full: string; body: string } {
  const previous = run('git', ['tag', '--list', 'v*', '--sort=-creatordate'], true)
    .split('\n')
    .find(Boolean);
  const range = previous ? `${previous}..HEAD` : 'HEAD';
  const commits = run('git', ['log', range, '--pretty=format:%s'], true)
    .split('\n')
    .filter(Boolean)
    .filter((subject) => !/^chore:\s*release\s+v/i.test(subject));

  const sections = new Map<string, string[]>();
  const sectionNames: Record<string, string> = {
    chore: 'Maintenance',
    feat: 'Added',
    fix: 'Fixed',
    perf: 'Changed',
    refactor: 'Changed',
    style: 'Changed',
  };

  for (const commit of commits) {
    const match = commit.match(/^([a-z]+)(?:\(([^)]+)\))?!?:\s*(.+)$/i);
    const section = sectionNames[match?.[1].toLowerCase() ?? ''] ?? 'Other';
    const message = match ? (match[2] ? `**${match[2]}**: ${match[3]}` : match[3]) : commit;
    sections.set(section, [...(sections.get(section) ?? []), `- ${message}`]);
  }

  const body = [...sections.entries()]
    .map(([section, entries]) => `## ${section}\n\n${entries.join('\n')}`)
    .join('\n\n') || 'Maintenance release.';
  const full = `# [${version}] - ${new Date().toISOString().slice(0, 10)}\n\n${body}\n`;
  return { body, full };
}

function showUsage(): never {
  console.log(`Usage: bun run release [<bump>] [flags]

Semantic-version bumps:
  major                Bump major (0.1.0 -> 1.0.0)
  minor                Bump minor (0.1.0 -> 0.2.0)
  patch                Bump patch (0.1.0 -> 0.1.1)
  patch beta           Start a beta (0.1.0 -> 0.1.1-beta.1)
  beta                 Increment a beta (0.1.1-beta.1 -> 0.1.1-beta.2)
  X.Y.Z                Use an explicit stable version
  X.Y.Z-prerelease     Use an explicit prerelease version

Flags:
  --yes              Skip confirmation
  --no-changelog     Skip changelog generation
  --no-push          Commit and tag locally without pushing
  --dry-run          Show the resolved version without changing files
  --help, -h         Show this help

The package version is the source of truth. Cargo and Tauri versions are synced
before the release commit is created. GitHub Actions publishes the Linux bundles
after the v* tag is pushed.`);
  process.exit(0);
}

if (args.includes('--help') || args.includes('-h')) showUsage();

const packageJson = JSON.parse(readFileSync('package.json', 'utf8')) as { version: string };
const current = packageJson.version;
const betaModifier = positional.includes('beta');
const bump = positional.find((value) => value !== 'beta') ?? (betaModifier ? 'beta' : 'patch');
if (betaModifier && bump !== 'beta' && !['major', 'minor', 'patch'].includes(bump)) {
  throw new Error('The beta modifier can only be used with major, minor, or patch.');
}
const next = resolveNextVersion(current, bump, betaModifier && bump !== 'beta');

console.log(`  bump type : ${bump}`);
console.log(`  current   : ${current}`);
console.log(`  next      : ${next}`);

if (dryRun) process.exit(0);

const status = run('git', ['status', '--porcelain'], true);
if (status) throw new Error('Uncommitted changes detected. Commit or stash them first.');

const branch = run('git', ['branch', '--show-current'], true);
if (branch !== 'master' && branch !== 'main') {
  throw new Error(`Release must run from master or main, not ${branch}.`);
}

if (!yes) {
  const rl = createInterface({ input: process.stdin, output: process.stdout });
  const answer = await rl.question(`Proceed with release v${next}? (Y/n) `);
  rl.close();
  if (answer.trim().toLowerCase() === 'n') process.exit(0);
}

const versionFiles = ['package.json', 'src-tauri/Cargo.toml', 'src-tauri/Cargo.lock', 'src-tauri/tauri.conf.json'];
const snapshots = new Map(versionFiles.map((file) => [file, readFileSync(file, 'utf8')]));
const createdFiles: string[] = [];
let committed = false;

try {
  packageJson.version = next;
  writeFileSync('package.json', `${JSON.stringify(packageJson, null, 2)}\n`);
  run('bun', ['run', 'sync-version']);

  const filesToAdd = [...versionFiles];
  if (!noChangelog) {
    const generated = generateChangelog(next);
    mkdirSync('changelogs', { recursive: true });
    const releaseNotes = `changelogs/v${next}.md`;
    writeFileSync(releaseNotes, `${generated.body}\n`);
    createdFiles.push(releaseNotes);
    filesToAdd.push(releaseNotes);

    const changelog = existsSync('CHANGELOG.md') ? readFileSync('CHANGELOG.md', 'utf8').trim() : '';
    writeFileSync('CHANGELOG.md', `${generated.full}\n${changelog ? `\n${changelog}\n` : ''}`);
    filesToAdd.push('CHANGELOG.md');
  }

  run('git', ['add', ...filesToAdd]);
  run('git', ['commit', '-m', `chore: release v${next}`]);
  committed = true;
  run('git', ['tag', '-a', `v${next}`, '-m', `Release v${next}`]);

  if (noPush) {
    console.log(`Created local release v${next}; push ${branch} and tags when ready.`);
  } else {
    run('git', ['push', 'origin', branch, '--tags']);
    console.log(`Released v${next}; GitHub Actions will publish the Linux bundles.`);
  }
} catch (error) {
  if (!committed) {
    for (const [file, content] of snapshots) writeFileSync(file, content);
    for (const file of createdFiles) if (existsSync(file)) rmSync(file);
  }
  throw error;
}
