import { readFileSync, writeFileSync } from 'node:fs';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const read = (file) => readFileSync(resolve(root, file), 'utf8');
const write = (file, contents) => writeFileSync(resolve(root, file), contents);

const packageJson = JSON.parse(read('package.json'));
const version = packageJson.version;
const bareVersion = version.replace(/-.+$/, '');

if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version)) {
  console.error(`Invalid package version: ${version}`);
  process.exit(1);
}

const cargoPath = 'src-tauri/Cargo.toml';
let cargo = read(cargoPath);
if (!/^version\s*=\s*"[^"]+"/m.test(cargo)) {
  console.error(`Could not find the package version in ${cargoPath}`);
  process.exit(1);
}
cargo = cargo.replace(/^(version\s*=\s*")[^"]+("\s*)$/m, `$1${bareVersion}$2`);
write(cargoPath, cargo);

const cargoLockPath = 'src-tauri/Cargo.lock';
let cargoLock = read(cargoLockPath);
const packageName = cargo.match(/^name\s*=\s*"([^"]+)"/m)?.[1];
if (packageName) {
  const packagePattern = new RegExp(
    `(name\\s*=\\s*"${packageName}"\\nversion\\s*=\\s*")[^"]+("\\s*)`,
  );
  cargoLock = cargoLock.replace(packagePattern, `$1${bareVersion}$2`);
  write(cargoLockPath, cargoLock);
}

const tauriPath = 'src-tauri/tauri.conf.json';
const tauriConfig = JSON.parse(read(tauriPath));
tauriConfig.version = bareVersion;
write(tauriPath, `${JSON.stringify(tauriConfig, null, 2)}\n`);

console.log(`Synced version ${version} (bare ${bareVersion}) to Cargo and Tauri`);
