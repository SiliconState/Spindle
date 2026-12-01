// A session made elsewhere goes on in Spindle for Browser: the bundle another host moved
// out (embed/tests/packed.mjs: the package in Node, then with `native` a native spindle
// too) is imported through the panel's own Import, as a user brings one in, and takes a
// turn here whose request carries everything the earlier hosts said and were told. A
// scripted model, no provider key, a disposable Chrome profile.
//
// usage: SPINDLE_BROWSER=... node chrome/tests/bundle_in.mjs DIST BUNDLE.spindle [native]
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { launch, open } from './cdp.mjs';

const [distArg, bundle, native] = process.argv.slice(2);
assert.ok(distArg && bundle && process.env.SPINDLE_BROWSER, 'SPINDLE_BROWSER=... node bundle_in.mjs DIST BUNDLE.spindle [native]');
const work = fs.mkdtempSync(join(tmpdir(), 'spindle-bundle-in-'));
let browser;
process.on('exit', () => { browser?.child.kill('SIGKILL'); fs.rmSync(work, { recursive: true, force: true }); });

// The model: what each request carried, and one reply for this host's turn.
const requests = [];
const server = http.createServer((request, response) => {
  const parts = [];
  request.on('data', (part) => parts.push(part));
  request.on('end', () => {
    // What Spindle asks of a server on this computer before sending (its model list) is
    // not a model request.
    if (request.method !== 'POST') {
      response.writeHead(404).end();
      return;
    }
    requests.push(Buffer.concat(parts).toString());
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    for (const part of [{ choices: [{ index: 0, delta: { content: 'reply from the browser' } }] }, { choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }]) {
      response.write(`data: ${JSON.stringify(part)}\n\n`);
    }
    response.end('data: [DONE]\n\n');
  });
});
const port = await new Promise((done) => server.listen(0, '127.0.0.1', () => done(server.address().port)));

// The extension, let reach the model's address without asking (a test has no user to ask).
const dist = join(work, 'extension');
fs.cpSync(resolve(distArg), dist, { recursive: true });
const manifest = JSON.parse(fs.readFileSync(join(dist, 'manifest.json')));
manifest.host_permissions = manifest.optional_host_permissions;
fs.writeFileSync(join(dist, 'manifest.json'), JSON.stringify(manifest));
browser = await launch(process.env.SPINDLE_BROWSER, { profile: join(work, 'profile') });
const { id: extension } = await browser.send('Extensions.loadUnpacked', { path: dist });
const panel = await open(browser, `chrome-extension://${extension}/panel.html`);
await panel.until('spindlePanel?.engine');

// The provider the session names (packed.mjs's), served here.
const catalog = {
  version: 4, active_provider: 'packed', providers: [{
    id: 'packed', display_name: 'Packed', api_provider: 'openai', request_contract: 'openai-chat-completions',
    base_url: `http://127.0.0.1:${port}/v1`, default_model: 'packed-model', requires_api_key: false, models: ['packed-model'],
  }],
};
const catalogPath = join(work, 'providers.json');
fs.writeFileSync(catalogPath, JSON.stringify(catalog));
await panel.files('#catalog-file', [catalogPath]);
await panel.until(`spindlePanel.engine.catalog.providers.some((profile) => profile.id === 'packed')`);
await panel.eval(`document.querySelector('#settings-dialog').open && document.querySelector('#settings-dialog').close()`);

// Imported as a user brings a file in; what changes for it to run here is asked about
// first (a session of a native host or of an app runs differently in a browser).
await panel.files('#import-file', [resolve(bundle)]);
const imported = await panel.until(`(() => {
  const asking = document.querySelector('#confirm-dialog');
  if (asking.open) { document.querySelector('#confirm-yes').click(); return null; }
  return spindlePanel.current ?? null;
})()`, { what: 'the bundle to open as a thread' });
await panel.until('spindlePanel.status?.settings', { what: 'the imported thread to open' });
// Everything the earlier hosts were told and said, in the order it happened.
const told = ['turn one', 'reply one', 'turn two', 'reply two', 'turn three', 'reply three', ...(native ? ['turn four', 'reply four'] : [])];
await panel.until(`document.querySelector('#history').innerText.includes(${JSON.stringify(told.at(-1))})`, { what: 'the imported conversation to show' });
const shown = await panel.eval(`document.querySelector('#history').innerText`);
let from = 0;
for (const said of told) {
  const at = shown.indexOf(said, from);
  assert.ok(at >= 0, `the imported thread shows "${said}" in its place`);
  from = at + said.length;
}

// A turn here, sent as the user sends one.
await panel.type('#prompt', 'turn in the browser');
await panel.click('#send');
await panel.until(`document.querySelector('#history').innerText.includes('reply from the browser')`, { timeout: 60_000, what: 'the reply here' });
await panel.until(`spindlePanel.threads.get(${JSON.stringify(imported)})?.state === 'idle'`, { what: 'the turn to end' });
assert.equal(requests.length, 1, 'one request for the one turn');
from = 0;
for (const said of [...told, 'turn in the browser']) {
  const at = requests[0].indexOf(said, from);
  assert.ok(at >= 0, `the browser's request carries "${said}" in its place`);
  from = at + said.length;
}
server.close();
console.log(`bundle-in passed: a session from the package${native ? ' and a native spindle' : ''} imported through the panel, shown whole, and continued in Spindle for Browser with its whole conversation`);
process.exit(0);
