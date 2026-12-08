// Locked Confluence elements (TEAM-58). A mirrored page's Markdown only names what it has no form
// for (a macro, a status, a mention, an attachment): inline as a link to
// `confluence-locked:name:hash`, as a block as a fenced block with that info string, holding a
// readable rendering. The server keeps the element as Confluence wrote it and writes it back
// unchanged; here it is shown read-only. See `modules/confluence/src/convert.rs`.

export const LOCKED = 'confluence-locked';

export type LockedElement = { name: string; hash: string };

const REFERENCE = /^confluence-locked:([a-z0-9_-]{1,40}):([0-9a-f]{16})$/;

/**
 * The locked element a link target (`confluence-locked:name:hash`) or a code block's class
 * (`language-confluence-locked:name:hash`, among others) names; `null` for anything else.
 */
export function lockedElement(reference: string | string[] | null | undefined): LockedElement | null {
  const candidates = Array.isArray(reference) ? reference : (reference ?? '').split(/\s+/);

  for (const candidate of candidates) {
    const match = REFERENCE.exec(candidate.startsWith('language-') ? candidate.slice('language-'.length) : candidate);

    if (match) {
      return { name: match[1], hash: match[2] };
    }
  }

  return null;
}
