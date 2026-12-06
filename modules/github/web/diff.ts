/** One line of a unified diff, numbered on the side or sides it exists on. */
export type DiffLine =
  | { kind: 'hunk'; text: string }
  | { kind: 'context'; text: string; oldLine: number; newLine: number }
  | { kind: 'add'; text: string; newLine: number }
  | { kind: 'del'; text: string; oldLine: number }
  | { kind: 'note'; text: string };

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/;

/**
 * Splits the patch GitHub gives for one file (hunks only, no `diff --git` header) into lines with
 * their old and new line numbers. Lines before the first hunk header are ignored.
 */
export function parsePatch(patch: string): DiffLine[] {
  const lines: DiffLine[] = [];
  let oldLine = 0;
  let newLine = 0;
  let inHunk = false;

  for (const raw of patch.split('\n')) {
    const header = HUNK.exec(raw);

    if (header) {
      oldLine = Number(header[1]);
      newLine = Number(header[2]);
      inHunk = true;
      lines.push({ kind: 'hunk', text: raw });
      continue;
    }

    if (!inHunk) {
      continue;
    }

    const sign = raw[0];
    const text = raw.slice(1);

    if (sign === '+') {
      lines.push({ kind: 'add', text, newLine: newLine++ });
    } else if (sign === '-') {
      lines.push({ kind: 'del', text, oldLine: oldLine++ });
    } else if (sign === '\\') {
      // "\ No newline at end of file"
      lines.push({ kind: 'note', text: raw.slice(2) });
    } else {
      lines.push({ kind: 'context', text, oldLine: oldLine++, newLine: newLine++ });
    }
  }

  return lines;
}

/** Lines of diff shown open at once when the page loads; files past this start folded. */
export const OPEN_LINES = 1500;
/** A file with more changed lines than this starts folded however small the rest is. */
export const OPEN_FILE_LINES = 400;

/** Which files start unfolded: in order, while they fit in `OPEN_LINES`, none over `OPEN_FILE_LINES`. */
export function initiallyOpen(files: { path: string; additions: number; deletions: number; patch: string | null }[]): Set<string> {
  const open = new Set<string>();
  let shown = 0;

  for (const file of files) {
    const size = file.additions + file.deletions;

    if (file.patch === null || size > OPEN_FILE_LINES || shown + size > OPEN_LINES) {
      continue;
    }

    shown += size;
    open.add(file.path);
  }

  return open;
}
