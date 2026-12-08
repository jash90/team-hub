import { useMemo, useState, type KeyboardEvent } from 'react';
import ReactMarkdown, { defaultUrlTransform } from 'react-markdown';
import remarkGfm from 'remark-gfm';

import { t } from '../i18n/index.ts';
import { lockedElement } from '../locked.ts';
import { Link } from '../router.tsx';
import { useSession } from '../session.tsx';

const CODE = /(```[\s\S]*?```|`[^`\n]*`|\[[^\]]*\]\([^)]*\))/g;

/**
 * Turns issue keys of known projects and `[[wiki links]]` into Markdown links, leaving code
 * and existing links alone.
 */
export function linkify(text: string, projectKeys: string[]): string {
  const keys = projectKeys.length > 0 ? new RegExp(`(?<![A-Za-z0-9/\\[-])(${projectKeys.join('|')})-(\\d+)(?![A-Za-z0-9])`, 'g') : null;

  return text
    .split(CODE)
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
