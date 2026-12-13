// What an attachment's thumbnail and preview show (`web/src/views/issue/attachment-kind.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { PREVIEW_LIMIT, TEXT_LIMIT, extensionOf, previewOf, step, tooLarge } from '../src/views/issue/attachment-kind.ts';

test('an image the server serves inline is shown straight from the server', () => {
  assert.deepEqual(previewOf('photo.JPG', 'image/jpeg'), { kind: 'image', type: '', direct: true });
  assert.deepEqual(previewOf('scan', 'image/png; charset=binary'), { kind: 'image', type: '', direct: true });
});

test('an image stored with a wrong type is shown from its bytes, typed by its extension', () => {
  assert.deepEqual(previewOf('screenshot.png', 'application/octet-stream'), { kind: 'image', type: 'image/png', direct: false });
  assert.deepEqual(previewOf('pic.jpeg', ''), { kind: 'image', type: 'image/jpeg', direct: false });
});

test('SVG is only ever an image of a blob, whatever its stored type says', () => {
  assert.deepEqual(previewOf('logo.svg', 'image/svg+xml'), { kind: 'svg', type: 'image/svg+xml', direct: false });
  assert.deepEqual(previewOf('logo.svg', 'application/octet-stream'), { kind: 'svg', type: 'image/svg+xml', direct: false });
  assert.equal(previewOf('drawing', 'image/svg+xml').kind, 'svg', 'never served or shown as a plain image');
});

test('a PDF is known by its extension or its type', () => {
  assert.equal(previewOf('Invoice.PDF', 'application/octet-stream').kind, 'pdf');
  assert.equal(previewOf('scan', 'application/pdf').kind, 'pdf');
});

test('text and code are known by extension or by a text type', () => {
  for (const name of ['notes.txt', 'server.log', 'README.md', 'data.csv', 'config.json', 'main.rs', 'Dockerfile', 'page.html']) {
    assert.equal(previewOf(name, 'application/octet-stream').kind, 'text', name);
  }

  assert.equal(previewOf('output', 'text/plain').kind, 'text');
  assert.equal(previewOf('payload', 'application/json').kind, 'text');
});

test('media is typed from its extension, never from the stored type', () => {
  assert.deepEqual(previewOf('demo.mp4', 'application/x-evil'), { kind: 'video', type: 'video/mp4', direct: false });
  assert.deepEqual(previewOf('clip.webm', ''), { kind: 'video', type: 'video/webm', direct: false });
  assert.deepEqual(previewOf('call.mp3', 'audio/mpeg'), { kind: 'audio', type: 'audio/mpeg', direct: false });
  assert.equal(previewOf('mystery', 'video/mp4').kind, 'none', 'a media type without a known extension is not trusted');
});

test('anything else has no preview', () => {
  for (const name of ['archive.zip', 'report.docx', 'sheet.xlsx', 'setup.exe', 'noextension']) {
    assert.equal(previewOf(name, 'application/octet-stream').kind, 'none', name);
  }

  assert.equal(previewOf('page.htm', 'text/html').kind, 'text', 'HTML is shown as its source, never rendered');
});

test('the extension is the last one, in lower case, or the whole dotless name', () => {
  assert.equal(extensionOf('a.tar.GZ'), 'gz');
  assert.equal(extensionOf('Makefile'), 'makefile');
  assert.equal(extensionOf('dir/file.Txt'), 'txt');
});

test('large files are not fetched for a preview', () => {
  assert.equal(tooLarge({ kind: 'text', direct: false }, TEXT_LIMIT), null);
  assert.equal(tooLarge({ kind: 'text', direct: false }, TEXT_LIMIT + 1), 'text');
  assert.equal(tooLarge({ kind: 'pdf', direct: false }, PREVIEW_LIMIT + 1), 'file');
  assert.equal(tooLarge({ kind: 'video', direct: false }, PREVIEW_LIMIT), null);
  assert.equal(tooLarge({ kind: 'image', direct: true }, PREVIEW_LIMIT * 2), null, 'the browser loads an inline image itself');
  assert.equal(tooLarge({ kind: 'image', direct: false }, PREVIEW_LIMIT + 1), 'file', 'a mislabelled image is fetched into the page');
  assert.equal(tooLarge({ kind: 'svg', direct: false }, PREVIEW_LIMIT + 1), 'file');
  assert.equal(tooLarge({ kind: 'none', direct: false }, PREVIEW_LIMIT * 2), null);
});

test('the arrows go round at either end', () => {
  assert.equal(step(0, 7, 1), 1);
  assert.equal(step(6, 7, 1), 0);
  assert.equal(step(0, 7, -1), 6);
  assert.equal(step(0, 1, 1), 0);
  assert.equal(step(0, 0, -1), 0);
});
