// Renders the application's components to HTML under `node --test`, which cannot read JSX:
// `.tsx` files are compiled on import with the compiler Vite itself uses. Import this module
// before any component.
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { fileURLToPath } from 'node:url';
import type { ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { transformSync } from 'rolldown/experimental';

const web = new URL('../', import.meta.url);
const src = new URL('../src/', import.meta.url);

registerHooks({
  // As in Vite: `@/` is `src/`, and the screens of a module, which live outside this folder, take
  // their packages (React above all) from this folder's copy.
  resolve(specifier, context, next) {
    if (specifier.startsWith('@/')) {
      return next(new URL(specifier.slice(2), src).href, context);
    }

    const outside = context.parentURL?.startsWith('file:') && !context.parentURL.startsWith(web.href);

    if (outside && !/^(?:\.|\/|[a-z]+:)/.test(specifier)) {
      return next(specifier, { ...context, parentURL: new URL('package.json', web).href });
    }

    return next(specifier, context);
  },
  load(url, context, next) {
    // A stylesheet means nothing to markup.
    if (url.startsWith('file:') && url.endsWith('.css')) {
      return { format: 'module', source: '', shortCircuit: true };
    }

    if (!url.startsWith('file:') || !url.endsWith('.tsx')) {
      return next(url, context);
    }

    const path = fileURLToPath(url);
    const compiled = transformSync(path, readFileSync(path, 'utf8'), { jsx: { runtime: 'automatic' } });

    if (compiled.errors.length > 0) {
      throw new Error(`${path}: ${compiled.errors[0].message}`);
    }

    return { format: 'module', source: compiled.code, shortCircuit: true };
  },
});

// What `i18n/index.ts` and `router.tsx` read when they load; the interface is in English.
Object.assign(globalThis, {
  window: {
    localStorage: { getItem: () => 'en', setItem: () => undefined },
    location: { pathname: '/', search: '' },
    history: { state: null },
  },
  document: { documentElement: {} },
});

export function render(element: ReactElement): string {
  return renderToStaticMarkup(element);
}
