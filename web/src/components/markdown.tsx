import { useMemo, useState, type KeyboardEvent } from 'react';
import ReactMarkdown, { defaultUrlTransform } from 'react-markdown';
import remarkGfm from 'remark-gfm';

import { t } from '../i18n/index.ts';
import { lockedElement } from '../locked.ts';
import { Link } from '../router.tsx';
import { useSession } from '../session.tsx';

/** A line that opens a fenced code block: the marks of quotes and list items, then three or more backticks or tildes. */
const FENCE = /^([ \t>]*(?:(?:[-*+]|\d{1,9}[.)])[ \t]+)?[ \t>]*)(`{3,}|~{3,})(.*)$/;
/** A line that could close one: the same marks, a run of fence characters, and nothing else. */
const CLOSING = /^[ \t>]*(`+|~+)[ \t]*$/;
const LINK = /\[[^\]]*\]\([^)]*\)/y;
const SPECIAL = /[`[]/g;

type Fence = { mark: string; length: number };

function openingFence(line: string): Fence | null {
  const found = FENCE.exec(line.replace(/\r?\n$/, ''));

  // The info string of a backtick fence holds no backtick: "```code```" is a code span.
  if (!found || (found[2][0] === '`' && found[3].includes('`'))) {
    return null;
  }

  return { mark: found[2][0], length: found[2].length };
}

/** As CommonMark has it: a fence closes with the same character, at least as many times. */
function closes(line: string, fence: Fence): boolean {
  const found = CLOSING.exec(line.replace(/\r?\n$/, ''));

  return found !== null && found[1][0] === fence.mark && found[1].length >= fence.length;
}

/** The length of the run of `mark` starting at `index`. */
function runAt(text: string, index: number, mark: string): number {
  let end = index;

  while (text[end] === mark) {
    end += 1;
  }

  return end - index;
}

/** Splits prose into text and code spans or links, appended to `parts` (which ends with text). */
function splitInline(text: string, parts: string[]): void {
  let plain = 0;
  let index = 0;

  const token = (end: number) => {
    parts[parts.length - 1] += text.slice(plain, index);
    parts.push(text.slice(index, end), '');
    index = end;
    plain = end;
  };

  while (index < text.length) {
    SPECIAL.lastIndex = index;
    const next = SPECIAL.exec(text);

    if (!next) {
      break;
    }

    index = next.index;

    if (text[index] === '`') {
      const length = runAt(text, index, '`');
      let cursor = index + length;
      let end = -1;

      // A code span closes with a run of exactly as many backticks, within its paragraph.
      while (cursor < text.length && !/^\n[ \t]*\n/.test(text.slice(cursor, cursor + 80))) {
        if (text[cursor] === '`') {
          const run = runAt(text, cursor, '`');

          if (run === length) {
            end = cursor + run;
            break;
          }

          cursor += run;
        } else {
          cursor += 1;
        }
      }

      if (end >= 0) {
        token(end);
      } else {
        index += length;
      }

      continue;
    }

    LINK.lastIndex = index;
    const link = LINK.exec(text);

    if (link) {
      token(index + link[0].length);
    } else {
      index += 1;
    }
  }

  parts[parts.length - 1] += text.slice(plain);
}

/**
 * Splits Markdown into what may be linked and what is left as it is, alternately, starting and
 * ending with the former: fenced code blocks (closed only by a fence of the same character at
 * least as long as the opening one, so a fence of four backticks holds fences of three; one
 * never closed runs to the end), code spans and links.
 */
export function splitCode(text: string): string[] {
  const parts = [''];
  const lines = text.split(/(?<=\n)/);
  let prose = '';
  let index = 0;

  while (index < lines.length) {
    const fence = openingFence(lines[index]);

    if (!fence) {
      prose += lines[index];
      index += 1;
      continue;
    }

    let block = lines[index];
    index += 1;

    while (index < lines.length) {
      const line = lines[index];
      block += line;
      index += 1;

      if (closes(line, fence)) {
        break;
      }
    }

    splitInline(prose, parts);
    prose = '';
    parts.push(block, '');
  }

  splitInline(prose, parts);

  return parts;
}

/**
 * Turns issue keys of known projects and `[[wiki links]]` into Markdown links, leaving code
 * and existing links alone.
 */
export function linkify(text: string, projectKeys: string[]): string {
  const keys = projectKeys.length > 0 ? new RegExp(`(?<![A-Za-z0-9/\\[-])(${projectKeys.join('|')})-(\\d+)(?![A-Za-z0-9])`, 'g') : null;

  return splitCode(text)
    .map((part, index) => {
      if (index % 2 === 1) {
        return part;
      }

      // `[[Title]]`, `[[SPACE:Title]]` and `[[Title|shown text]]`; only a prefix shaped like a space key names a space.
      let linked = part.replace(/\[\[([^\]|]+?)(?:\|([^\]]+?))?\]\]/g, (_whole, target: string, shown?: string) => {
        const colon = target.indexOf(':');
        const [space, title] = colon > 0 && /^[A-Z][A-Z0-9]{1,9}$/.test(target.slice(0, colon).trim()) ? [target.slice(0, colon), target.slice(colon + 1)] : ['', target];

        return `[${(shown ?? title).trim()}](/wiki-go?title=${encodeURIComponent(title.trim())}${space ? `&space=${encodeURIComponent(space.trim())}` : ''})`;
      });

      if (keys) {
        linked = linked.replace(keys, (key: string) => `[${key}](/issue/${key})`);
      }

      return linked;
    })
    .join('');
}

/** Text of a node of the rendered tree, for the readable rendering a locked block holds. */
function textOf(node: { type: string; value?: string; children?: unknown[] } | undefined): string {
  if (!node) {
    return '';
  }

  if (node.type === 'text') {
    return node.value ?? '';
  }

  return (node.children ?? []).map((child) => textOf(child as { type: string })).join('');
}

export function Markdown({ text, className }: { text: string; className?: string }) {
  const { boot } = useSession();
  const keys = useMemo(() => new Set(boot.projects.map((project) => project.key)), [boot.projects]);
  const source = useMemo(
    () =>
      linkify(
        text,
        boot.projects.map((project) => project.key),
      ),
    [text, boot.projects],
  );

  return (
    <div className={`markdown ${className ?? ''}`}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        urlTransform={(url) => (lockedElement(url) ? url : defaultUrlTransform(url))}
        components={{
          a: ({ href, children }) => {
            const locked = lockedElement(href);

            if (locked) {
              // A Jira issue of a project here still leads to it.
              const key = typeof children === 'string' ? children : null;
              const issue = locked.name === 'jira' && key && /^[A-Z][A-Z0-9]+-\d+$/.test(key) && keys.has(key.split('-')[0]) ? key : null;

              return (
                <span className="locked-inline" title={t('Kept as it is in Confluence; edit it there.')}>
                  {issue ? <Link href={`/issue/${issue}`}>{children}</Link> : children}
                </span>
              );
            }

            return href?.startsWith('/') ? (
              <Link href={href}>{children}</Link>
            ) : (
              <a href={href} target="_blank" rel="noreferrer noopener">
                {children}
              </a>
            );
          },
          pre: ({ node, children }) => {
            const code = node?.children[0];
            const locked = code?.type === 'element' && code.tagName === 'code' ? lockedElement(code.properties.className as string[] | undefined) : null;

            if (!locked) {
              return <pre>{children}</pre>;
            }

            const readable = textOf(code as { type: string; children?: unknown[] }).replace(/\n$/, '');

            return (
              <div className="locked-block">
                <div className="locked-block-label">{t('Confluence: {name}. Kept as it is in Confluence; edit it there.', { name: locked.name })}</div>
                {readable.trim() && <Markdown text={readable} />}
              </div>
            );
          },
          img: ({ alt }) => <span className="muted">[{alt || t('image')}]</span>,
        }}
      >
        {source}
      </ReactMarkdown>
    </div>
  );
}

type EditorProps = {
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  rows?: number;
  /** Ctrl/⌘+Enter. */
  onSubmit?: () => void;
  autoFocus?: boolean;
};

export function MarkdownEditor({ value, onChange, placeholder, rows = 6, onSubmit, autoFocus }: EditorProps) {
  const [preview, setPreview] = useState(false);

  function onKey(event: KeyboardEvent<HTMLTextAreaElement>): void {
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      onSubmit?.();
    }
  }

  return (
    <div className="editor">
      <div className="editor-tabs">
        <button type="button" className={preview ? 'editor-tab' : 'editor-tab editor-tab-active'} onClick={() => setPreview(false)}>
          {t('Write')}
        </button>
        <button type="button" className={preview ? 'editor-tab editor-tab-active' : 'editor-tab'} onClick={() => setPreview(true)}>
          {t('Preview')}
        </button>
        <span className="editor-hint muted">Markdown</span>
      </div>
      {preview ? (
        <div className="editor-preview">{value.trim() ? <Markdown text={value} /> : <span className="muted">{t('Nothing to preview')}</span>}</div>
      ) : (
        <textarea
          className="input editor-area"
          rows={rows}
          value={value}
          placeholder={placeholder}
          autoFocus={autoFocus}
          onChange={(event) => onChange(event.target.value)}
          onKeyDown={onKey}
        />
      )}
    </div>
  );
}
