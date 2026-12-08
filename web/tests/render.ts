// Renders the application's components to HTML under `node --test`, which cannot read JSX:
// `.tsx` files are compiled on import with the compiler Vite itself uses. Import this module
// before any component.
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { fileURLToPath } from 'node:url';
import type { ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { transformSync } from 'rolldown/experimental';

registerHooks({
  load(url, context, next) {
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

// What `i18n/index.ts` reads when it loads; the interface is in English.
Object.assign(globalThis, {
  window: { localStorage: { getItem: () => 'en', setItem: () => undefined } },
  document: { documentElement: {} },
});

export function render(element: ReactElement): string {
  return renderToStaticMarkup(element);
}
