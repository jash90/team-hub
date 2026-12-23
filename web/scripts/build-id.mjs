import { createHash } from 'node:crypto';

/**
 * The name of a build of the interface: the same for the same sources, another as soon as anything
 * a browser loads has changed. The built files are named by their content, so their names say it for them;
 * the page itself is `html`.
 *
 * @param {string} html the built page
 * @param {string[]} files the names of the files built with it, in any order
 * @returns {string}
 */
export function buildId(html, files) {
  return createHash('sha256').update(JSON.stringify([html, [...files].sort()])).digest('hex').slice(0, 16);
}
