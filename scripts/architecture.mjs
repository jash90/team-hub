// Look for copied blocks across production files. This is intentionally a text check,
// independent of either compiler. Short idioms, declarations and generated code stay out.
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const width = 15;

function* files(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (!entry.name.startsWith('.') && !['target', 'dist', 'node_modules', 'bindings', 'tests', 'test', 'fixtures', 'i18n', 'gen'].includes(entry.name)) yield* files(path);
    } else if (entry.isFile() && /\.(rs|tsx?)$/.test(path) && !/\.(test|d)\.ts$/.test(path)) {
      yield path;
    }
  }
}

export function duplicates(sources) {
  const seen = new Map();
  const problems = [];
  for (const [file, text] of sources) {
    const lines = [];
    let last = -2;
    for (const [index, raw] of text.split('\n').entries()) {
      const line = raw.trim();
      if (!line || /^(\/\/|import |use |pub use |#\[)/.test(line) || !/[a-zA-Z]/.test(line)) continue;
      lines.push({ line, number: index + 1 });
      if (lines.length < width) continue;
      const block = lines.slice(-width);
      const key = block.map((item) => item.line).join('\n');
      const first = seen.get(key);
      if (!first) {
        seen.set(key, { file, number: block[0].number });
      } else if (first.file !== file) {
        if (last !== lines.length - 1) problems.push(file + ':' + block[0].number + ' repeats ' + first.file + ':' + first.number);
        last = lines.length;
      }
    }
  }
  return problems;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const paths = ['web/src', 'crates', 'modules', 'apps/desktop', 'integrations'].flatMap((dir) => [...files(dir)]);
  const problems = duplicates(paths.map((path) => [path, readFileSync(path, 'utf8')]));
  if (problems.length) {
    console.error(problems.join('\n'));
    process.exitCode = 1;
  }
}
