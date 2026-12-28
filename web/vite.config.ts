import react from '@vitejs/plugin-react';
import { fileURLToPath } from 'node:url';
import { defineConfig, type Plugin } from 'vite';

import { buildId } from './scripts/build-id.mjs';

const api = process.env.TEAM_HUB_API ?? 'http://127.0.0.1:8080';
const root = fileURLToPath(new URL('.', import.meta.url));

/** The id of the module whose `web/index.tsx` this is, if it is one. */
function moduleOf(path: string | null | undefined): string | undefined {
  return /(?:^|[\\/])modules[\\/]([^\\/]+)[\\/]web[\\/]index\.tsx$/.exec(path ?? '')?.[1];
}

/**
 * Writes into the built page which build it is (`scripts/build-id.mjs`): the server reads it there
 * and says it in `/api/bootstrap`, so that a tab knows when it runs an older one (TEAM-195). Vite's own
 * server writes nothing: its pages follow the sources by themselves.
 */
const namesTheBuild: Plugin = {
  name: 'team-hub-build',
  apply: 'build',
  transformIndexHtml: {
    order: 'post',
    handler: (html, { bundle }) => [{ tag: 'meta', attrs: { name: 'team-hub-build', content: buildId(html, Object.keys(bundle ?? {})) }, injectTo: 'head' }],
  },
};

export default defineConfig({
  plugins: [react(), namesTheBuild],
  resolve: {
    alias: { '@': `${root}src` },
    // Module screens live outside this folder; they must use this folder's copy of React.
    dedupe: ['react', 'react-dom', 'react-markdown', 'remark-gfm'],
  },
  server: {
    fs: { allow: ['..'] },
    proxy: {
      '/api': { target: api, changeOrigin: false },
      '/hooks': { target: api, changeOrigin: false },
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    rolldownOptions: {
      output: {
        // A module's screens are a chunk of their own (see src/modules.ts), and so are its
        // styles; both are named after the module.
        chunkFileNames: (chunk) => {
          const module = moduleOf(chunk.facadeModuleId);

          return module ? `assets/module-${module}-[hash].js` : 'assets/[name]-[hash].js';
        },
        assetFileNames: (asset) => {
          const module = moduleOf(asset.originalFileNames[0]);

          return module ? `assets/module-${module}-[hash][extname]` : 'assets/[name]-[hash][extname]';
        },
      },
    },
  },
});
