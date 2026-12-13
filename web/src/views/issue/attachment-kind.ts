/**
 * How an attachment is shown in the issue view: its thumbnail and its preview in the lightbox.
 *
 * The stored MIME type comes from whoever uploaded the file (the browser's `content-type`, or
 * Jira's value on an import), so nothing here trusts it beyond what the server already does:
 * the server serves a file inline, with its own type, only when that type is `image/*` and not
 * SVG (`download_attachment`). Everything else arrives as `application/octet-stream` with
 * `Content-Disposition: attachment` and a sandboxing CSP, and is previewed on the client from
 * its bytes: a PDF drawn by pdf.js, text as plain text, media and SVG from a blob URL whose
 * type comes from the allowlist below, never from the upload.
 *
 * This file imports nothing, so a test loads it as it is.
 */

export type PreviewKind = 'image' | 'svg' | 'pdf' | 'text' | 'video' | 'audio' | 'none';

export type Preview = {
  kind: PreviewKind;
  /** The type a blob of the file's bytes is given (`''` when the kind needs none). */
  type: string;
  /** True when the server sends the file inline as an image, so `<img src>` can point at it. */
  direct: boolean;
};

/** Text above this size is not shown: the preview offers the download instead. */
export const TEXT_LIMIT = 1024 * 1024;
/** A PDF above this size has an icon for a thumbnail; the preview still draws it. */
export const PDF_THUMBNAIL_LIMIT = 15 * 1024 * 1024;
/** Files above this size are not fetched into the page for a preview at all. */
export const PREVIEW_LIMIT = 100 * 1024 * 1024;

const IMAGES: Record<string, string> = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  jfif: 'image/jpeg',
  gif: 'image/gif',
  webp: 'image/webp',
  avif: 'image/avif',
  bmp: 'image/bmp',
  ico: 'image/x-icon',
};

const VIDEOS: Record<string, string> = {
  mp4: 'video/mp4',
  m4v: 'video/mp4',
  webm: 'video/webm',
  ogv: 'video/ogg',
  mov: 'video/quicktime',
};

const AUDIOS: Record<string, string> = {
  mp3: 'audio/mpeg',
  m4a: 'audio/mp4',
  aac: 'audio/aac',
  wav: 'audio/wav',
  ogg: 'audio/ogg',
  oga: 'audio/ogg',
  opus: 'audio/ogg',
  flac: 'audio/flac',
};

const TEXTS = new Set([
  'txt', 'text', 'log', 'md', 'markdown', 'csv', 'tsv', 'json', 'jsonl', 'ndjson', 'xml', 'yaml', 'yml', 'toml', 'ini', 'cfg', 'conf',
  'env', 'properties', 'sql', 'diff', 'patch', 'js', 'mjs', 'cjs', 'jsx', 'ts', 'tsx', 'css', 'scss', 'less', 'html', 'htm', 'vue',
  'svelte', 'py', 'rb', 'rs', 'go', 'java', 'kt', 'kts', 'swift', 'c', 'h', 'cc', 'cpp', 'hpp', 'cs', 'php', 'sh', 'bash', 'zsh',
  'ps1', 'bat', 'gradle', 'graphql', 'gql', 'proto', 'lock', 'gitignore', 'dockerfile', 'makefile', 'srt', 'vtt',
]);

// Text-like types that do not start with `text/`.
const TEXT_TYPES = new Set(['application/json', 'application/xml', 'application/x-yaml', 'application/yaml', 'application/sql', 'application/x-sh', 'application/javascript', 'application/x-ndjson']);

/** The file's extension in lower case, or its whole name for a dotless one ("Dockerfile"). */
export function extensionOf(filename: string): string {
  const name = filename.trim().toLowerCase().split(/[\\/]/).pop() ?? '';
  const dot = name.lastIndexOf('.');

  return dot === -1 ? name : name.slice(dot + 1);
}

/** What the thumbnail and the preview of an attachment show, from its name and stored type. */
export function previewOf(filename: string, mime: string): Preview {
  const extension = extensionOf(filename);
  const type = mime.split(';')[0].trim().toLowerCase();
  const none: Preview = { kind: 'none', type: '', direct: false };

  // SVG can carry scripts: it is shown only as an `<img>` of a blob, where scripts never run.
  if (extension === 'svg' || type === 'image/svg+xml') {
    return { kind: 'svg', type: 'image/svg+xml', direct: false };
  }

  // The server shows these itself, with their stored type; a mislabelled file falls back to its
  // icon when the browser cannot decode it.
  if (type.startsWith('image/')) {
    return { kind: 'image', type: '', direct: true };
  }

  if (IMAGES[extension]) {
    return { kind: 'image', type: IMAGES[extension], direct: false };
  }

  if (extension === 'pdf' || type === 'application/pdf') {
    return { kind: 'pdf', type: 'application/pdf', direct: false };
  }

  if (VIDEOS[extension]) {
    return { kind: 'video', type: VIDEOS[extension], direct: false };
  }

  if (AUDIOS[extension]) {
    return { kind: 'audio', type: AUDIOS[extension], direct: false };
  }

  if (TEXTS.has(extension) || type.startsWith('text/') || TEXT_TYPES.has(type)) {
    return { kind: 'text', type: '', direct: false };
  }

  return none;
}

/** Why a preview is not offered for a file of this size, or null when it is. */
export function tooLarge({ kind, direct }: Pick<Preview, 'kind' | 'direct'>, size: number): 'text' | 'file' | null {
  if (kind === 'text' && size > TEXT_LIMIT) {
    return 'text';
  }

  // An image the server shows inline is loaded by the browser itself; every other preview,
  // a mislabelled image included, first fetches the whole file into the page.
  if (!direct && kind !== 'none' && size > PREVIEW_LIMIT) {
    return 'file';
  }

  return null;
}

/** The position after `index` in a list of `count`, going round at either end. */
export function step(index: number, count: number, by: 1 | -1): number {
  return count === 0 ? 0 : (index + by + count) % count;
}
