// Writes `latest.json`, the file the app's updater reads from the newest published release
// (`plugins.updater.endpoints` in src-tauri/tauri.conf.json), from the release's files.
//
//   node scripts/updater-manifest.mjs <folder> <version> <owner/repository> [<output>]
//
// <folder> holds the release's files as the build legs of desktop-release.yml name them. A
// system is listed only when both its update file and that file's signature (`.sig`, made by
// `tauri build` with TAURI_SIGNING_PRIVATE_KEY) are there: one incomplete entry makes the
// updater reject the whole file. With no system complete nothing is written and the exit
// code is 3, so that a release built without the signing key simply has no latest.json.
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

/** The updater's name for each system, and the ending of its update file in the release. */
export const PLATFORMS = [
  { key: 'darwin-aarch64', ending: 'macos-arm64.app.tar.gz' },
  { key: 'darwin-x86_64', ending: 'macos-x64.app.tar.gz' },
  { key: 'windows-x86_64', ending: 'windows-x64-setup.exe' },
  { key: 'linux-x86_64', ending: 'linux-x64.AppImage' },
];

/**
 * The manifest for a release, or null when no system has both files. `read(name)` returns a
 * file's text, or undefined when the folder has no such file.
 */
export function buildManifest({ version, repository, date, read }) {
  const tag = `desktop-v${version}`;
  const platforms = {};

  for (const { key, ending } of PLATFORMS) {
    const asset = `team-hub-desktop-${version}-${ending}`;
    const signature = read(`${asset}.sig`)?.trim();

    if (read(asset) === undefined || !signature) {
      continue;
    }

    platforms[key] = { signature, url: `https://github.com/${repository}/releases/download/${tag}/${asset}` };
  }

  if (Object.keys(platforms).length === 0) {
    return null;
  }

  return {
    version,
    notes: `TeamHub desktop ${version}. What changed: https://github.com/${repository}/releases/tag/${tag}`,
    pub_date: date,
    platforms,
  };
}

function main([folder, version, repository, output = join(folder ?? '.', 'latest.json')]) {
  if (!folder || !/^\d+\.\d+\.\d+$/.test(version ?? '') || !/^[\w.-]+\/[\w.-]+$/.test(repository ?? '')) {
    console.error('Usage: node scripts/updater-manifest.mjs <folder> <version, e.g. 0.7.1> <owner/repository> [<output>]');

    return 2;
  }

  const read = (name) => {
    const path = join(folder, name);

    // The update files are large and only their presence matters.
    return existsSync(path) ? (name.endsWith('.sig') ? readFileSync(path, 'utf8') : '') : undefined;
  };
  const manifest = buildManifest({ version, repository, date: new Date().toISOString().replace(/\.\d{3}Z$/, 'Z'), read });

  if (!manifest) {
    console.log(`No system has both an update file and its signature in ${folder}: no latest.json. The build legs had no TAURI_SIGNING_PRIVATE_KEY.`);

    return 3;
  }

  writeFileSync(output, `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(`${output}: ${Object.keys(manifest.platforms).join(', ')}`);

  const left = PLATFORMS.filter(({ key }) => !(key in manifest.platforms)).map(({ key }) => key);

  if (left.length > 0) {
    console.log(`Not listed, for want of an update file or its signature: ${left.join(', ')}`);
  }

  return 0;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  process.exit(main(process.argv.slice(2)));
}
