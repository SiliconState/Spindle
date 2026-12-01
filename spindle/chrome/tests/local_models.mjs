// Models found live in Spindle for Browser, in a disposable real Chrome profile:
//
// - On this computer: an Ollama at its usual address (scripted here, refusing an
//   extension's Origin with 403 as Ollama does unless told otherwise) is found by "Look
//   for local models"; its chat models that call tools (not its embedding model, not one
//   without tools) become a provider taking no key; a thread talks to it, Spindle's
//   requests carrying no Origin;
//   and once it stops, sending says it is not running and how to start it, sending
//   nothing.
// - A provider's own model list: a provider of an imported providers.json that takes a
//   key lists its models once the key is saved, and the one the catalog lacked is added.
// - Which provider a new thread uses with nothing chosen: the server found, unless the
//   provider list names a provider of its own that takes no key.
//
// usage: SPINDLE_BROWSER=... node chrome/tests/local_models.mjs DIST
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { launch, open } from './cdp.mjs';

const [distArg] = process.argv.slice(2);
assert.ok(distArg && process.env.SPINDLE_BROWSER, 'SPINDLE_BROWSER=... node local_models.mjs DIST');
const work = fs.mkdtempSync(join(tmpdir(), 'spindle-test-local-models-'));
let browser;
process.on('exit', () => { browser?.child.kill('SIGKILL'); fs.rmSync(work, { recursive: true, force: true }); });

const sse = (response, text) => {
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  for (const part of [{ choices: [{ index: 0, delta: { content: text } }] }, { choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }]) {
    response.write(`data: ${JSON.stringify(part)}\n\n`);
  }
  response.end('data: [DONE]\n\n');
};
const listen = (server, port) => new Promise((done, fail) => {
  server.once('error', fail);
  server.listen(port, '127.0.0.1', () => done(server.address().port));
});

// Ollama, as its API answers (models, what each can do, what is loaded), with its rule
// for origins (gin-contrib/cors: an Origin it does not allow is refused, none passes).
const ollamaSeen = [];
const allowed = (origin) => /^https?:\/\/(localhost|127\.0\.0\.1|0\.0\.0\.0)(:\d+)?$/.test(origin);
const ollama = http.createServer((request, response) => {
  const parts = [];
  request.on('data', (part) => parts.push(part));
  request.on('end', () => {
    const body = Buffer.concat(parts).toString();
    const origin = request.headers.origin ?? null;
    ollamaSeen.push({ method: request.method, url: request.url, origin, body });
    if (origin && !allowed(origin)) {
      response.writeHead(403);
      return response.end();
    }
    const json = (value) => {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify(value));
    };
    const route = `${request.method} ${request.url}`;
    if (route === 'GET /api/tags') return json({ models: [{ name: 'qwen3:8b' }, { name: 'nomic-embed-text:latest' }, { name: 'gemma3:4b' }] });
    if (route === 'GET /api/ps') return json({ models: [] });
    if (route === 'POST /api/show') {
      const shown = {
        'qwen3:8b': { capabilities: ['completion', 'tools', 'thinking'], model_info: { 'general.architecture': 'qwen3', 'qwen3.context_length': 40960 } },
        'nomic-embed-text:latest': { capabilities: ['embedding'], model_info: {} },
        'gemma3:4b': { capabilities: ['completion', 'vision'], model_info: { 'general.architecture': 'gemma3', 'gemma3.context_length': 131072 } },
      }[JSON.parse(body).model];
      return json(shown);
    }
    if (route === 'POST /v1/chat/completions') return sse(response, 'hello from ollama');
    response.writeHead(404);
    response.end();
  });
});
try {
  await listen(ollama, 11434);
} catch (error) {
  console.log(`local-models skipped: 127.0.0.1:11434 is taken (${error.code}); stop the Ollama there to run it`);
  process.exit(0);
}

// A provider taking a key, whose own list names a model its catalog entry lacks.
const KEY = 'test-key-local-models-0123456789';
const keyedSeen = [];
const keyed = http.createServer((request, response) => {
  keyedSeen.push({ method: request.method, url: request.url, authorization: request.headers.authorization ?? null });
  if (request.headers.authorization !== `Bearer ${KEY}`) {
    response.writeHead(401);
    return response.end();
  }
  if (request.method === 'GET' && request.url === '/v1/models') {
    response.writeHead(200, { 'content-type': 'application/json' });
    return response.end(JSON.stringify({ object: 'list', data: [{ id: 'keyed-next', created: 2_000_000_000, context_window: 300_000 }, { id: 'keyed-model', created: 1_000_000_000 }] }));
  }
  request.resume();
  request.on('end', () => sse(response, 'hello from keyed'));
});
const keyedPort = await listen(keyed, 0);

// The extension, let reach this computer without asking (a test has no user to ask).
const dist = join(work, 'extension');
fs.cpSync(resolve(distArg), dist, { recursive: true });
const manifest = JSON.parse(fs.readFileSync(join(dist, 'manifest.json')));
manifest.host_permissions = ['http://127.0.0.1/*', 'http://localhost/*'];
fs.writeFileSync(join(dist, 'manifest.json'), JSON.stringify(manifest));
browser = await launch(process.env.SPINDLE_BROWSER, { profile: join(work, 'profile') });
const { id: extension } = await browser.send('Extensions.loadUnpacked', { path: dist });
let panel = await open(browser, `chrome-extension://${extension}/panel.html`);
await panel.until('spindlePanel?.engine');

// The rule taking the Origin off Spindle's requests to this computer is set (Spindle may
// reach it), for Spindle's own requests only.
const rules = await panel.eval(`chrome.declarativeNetRequest.getSessionRules().then((rules) => JSON.stringify(rules))`).then(JSON.parse);
assert.deepEqual(rules.map((rule) => [rule.id, rule.condition.initiatorDomains]), [[7101, [extension]]]);

// 1. Look for models on this computer: Ollama is found with its two chat models.
await panel.click('#settings');
await panel.until(`document.querySelector('#settings-dialog').open`);
await panel.eval(`document.querySelector('[data-fold="providers"]').open = true`);
await panel.until(`[...document.querySelectorAll('#local-servers .provider')].map((row) => row.dataset.server).join() === 'ollama,lmstudio,local'`, { what: 'the three servers listed' });
await panel.click('#local-look');
const row = await panel.until(`(() => {
  const row = document.querySelector('#local-servers [data-server="ollama"]');
  return row?.classList.contains('ready') && row.innerText;
})()`, { what: 'Ollama found running' });
assert.match(row, /127\.0\.0\.1:11434 · 1 model\b/);
assert.match(row, /Not offered: gemma3:4b\. It cannot call tools/);
// Called Local, said to be on this computer where it is pointed at.
assert.equal(await panel.eval(`document.querySelector('.local-heading strong').textContent`), 'Local');
assert.match(await panel.eval(`document.querySelector('.local-heading').title`), /on this computer/);
const profile = await panel.eval(`JSON.stringify(spindlePanel.engine.catalog.providers.find((p) => p.id === 'ollama'))`).then(JSON.parse);
assert.deepEqual(profile.models, ['qwen3:8b']);
assert.equal(profile.requires_api_key, false);
assert.equal(profile.base_url, 'http://127.0.0.1:11434/v1');
assert.equal(profile.model_specs['qwen3:8b'].context_window, 32768);
assert.ok(!ollamaSeen.some((seen) => seen.origin), 'every look went without an Origin');
// Not a provider row of its own among those that take keys.
assert.equal(await panel.eval(`document.querySelector('#providers [data-provider="ollama"]')`), null);
// Nothing else is set up (no key, no sign-in): what a new thread uses is the server found
// (the first of them in the catalog's order, where this computer runs another of its own
// beside the Ollama of this test: llama.cpp or LM Studio, at their usual ports).
const firstFound = `(() => {
  const serves = (id) => spindlePanel.engine.found.local.find((server) => server.id === id)?.models.length > 0;
  return spindlePanel.engine.catalog.providers.find((p) => p.requires_api_key === false && serves(p.id))?.default_model;
})()`;
const others = await panel.eval(`spindlePanel.engine.found.local.filter((server) => server.id !== 'ollama' && server.models.length > 0).map((server) => server.name)`);
if (others.length) console.log(`(also running on this computer: ${others.join(', ')}; a new thread uses the first server found, which may be that one)`);
const used = await panel.eval(firstFound);
if (!others.length) assert.equal(used, 'qwen3:8b');
assert.ok(used && (await panel.eval(`document.querySelector('#model-words').textContent`)).startsWith(`${used} `), 'a new thread uses the server found');

// 2. A thread on it: the reply comes back; the request went without an Origin.
await panel.eval(`localStorage.setItem('spindle-new', JSON.stringify({ provider: 'ollama', model: 'qwen3:8b' }))`);
await panel.eval('location.reload()');
await new Promise((done) => setTimeout(done, 500));
await panel.until('spindlePanel?.engine');
await panel.type('#prompt', 'say hello');
await panel.click('#send');
await panel.until(`document.querySelector('#history')?.innerText.includes('hello from ollama')`, { timeout: 60_000, what: 'the reply from Ollama' });
const chats = ollamaSeen.filter((seen) => seen.url === '/v1/chat/completions');
assert.equal(chats.length, 1);
assert.equal(chats[0].origin, null, 'the chat request went without an Origin');
const sent = JSON.parse(chats[0].body);
assert.equal(sent.model, 'qwen3:8b');
assert.ok(sent.tools?.length, 'the model gets Spindle\'s tools');
const thread = await panel.eval('spindlePanel.current');
await panel.until(`spindlePanel.threads.get(${JSON.stringify(thread)})?.state === 'idle'`, { what: 'the turn to end' });

// 3. Ollama stops after a message was begun (the look begun as it was written saw it
// running) and the panel hears of it (a look from Settings): that earlier look is not
// sent on. Sending says it is not running, and how to start it, and sends nothing.
const notRunning = `(() => { const text = document.querySelector('#toast-text')?.textContent ?? ''; return /not running/.test(text) && text; })()`;
const ollamaRuns = `spindlePanel.engine.found?.local?.find((server) => server.id === 'ollama')?.running`;
await panel.type('#prompt', 'are you there');
await panel.until('spindlePanel.written?.heard', { what: 'the look begun while the message was written' });
assert.equal(await panel.eval(ollamaRuns), true);
await new Promise((done) => ollama.close(done));
ollama.closeAllConnections?.();
const before = ollamaSeen.length;
await panel.click('#settings');
await panel.until(`document.querySelector('#settings-dialog').open`);
await panel.eval(`document.querySelector('[data-fold="providers"]').open = true`);
await panel.click('#local-look');
await panel.until(`${ollamaRuns} === false`, { what: 'the panel to hear that Ollama stopped' });
await panel.eval(`document.querySelector('#settings-dialog').close()`);
await panel.click('#send');
const said = await panel.until(notRunning, { what: 'the not-running toast' });
assert.match(said, /^Ollama is not running on this computer\. Open the Ollama app \(or run `ollama serve`\), then send again\.$/);
assert.equal(ollamaSeen.length, before, 'nothing reached the stopped server');
assert.equal(await panel.eval(`document.querySelector('#prompt').value`), 'are you there', 'the message stays in the box');
// Written on with it stopped (that look sees it is not running): sending says so again.
await panel.eval(`document.querySelector('#toast-text').textContent = ''`);
await panel.type('#prompt', ' still');
await panel.click('#send');
assert.match(await panel.until(notRunning, { what: 'the not-running toast again' }), /^Ollama is not running on this computer\./);
assert.equal(ollamaSeen.length, before, 'nothing reached the stopped server');
assert.equal(await panel.eval(`document.querySelector('#prompt').value`), 'are you there still', 'the message stays in the box');

// 4. A provider's own list: imported, its key saved, its list adds the model it lacked.
const catalog = {
  version: 4, providers: [{
    id: 'keyed', display_name: 'Keyed', api_provider: 'openai', request_contract: 'openai-chat-completions',
    base_url: `http://127.0.0.1:${keyedPort}/v1`, default_model: 'keyed-model', models: ['keyed-model'], requires_api_key: true,
  }],
};
const catalogPath = join(work, 'providers.json');
fs.writeFileSync(catalogPath, JSON.stringify(catalog));
await panel.click('#settings');
await panel.until(`document.querySelector('#settings-dialog').open`);
await panel.files('#catalog-file', [catalogPath]);
await panel.until(`spindlePanel.engine.catalog.providers.some((p) => p.id === 'keyed')`, { what: 'the imported provider' });
// Ollama, still known from before, keeps its provider (not running now).
assert.ok(await panel.eval(`spindlePanel.engine.catalog.providers.some((p) => p.id === 'ollama')`));
await panel.eval(`document.querySelector('[data-fold="providers"]').open = true`);
await panel.until(`document.querySelector('#providers [data-provider="keyed"] [data-act="key"]')`, { what: 'the key button of a provider taking a key' });
await panel.click('#providers [data-provider="keyed"] [data-act="key"]');
await panel.type('#providers [data-provider="keyed"] input', KEY);
await panel.click('#providers [data-provider="keyed"] .provider-key button.primary');
await panel.until(`spindlePanel.engine.catalog.providers.find((p) => p.id === 'keyed')?.models?.[0] === 'keyed-next'`, { timeout: 30_000, what: 'the listed model added' });
const listed = await panel.eval(`JSON.stringify(spindlePanel.engine.catalog.providers.find((p) => p.id === 'keyed'))`).then(JSON.parse);
assert.deepEqual(listed.models, ['keyed-next', 'keyed-model']);
assert.equal(listed.model_specs['keyed-next'].context_window, 300000);
assert.ok(keyedSeen.some((seen) => seen.url === '/v1/models' && seen.authorization === `Bearer ${KEY}`), 'the list was asked with the key');
await panel.until(`/asked just now/.test(document.querySelector('#models-state')?.textContent ?? '')`, { what: 'when the lists were asked' });
// Its key forgotten: the list asked with it goes too (the catalog's own models stay).
await panel.click('#providers [data-provider="keyed"] [data-act="key"]');
await panel.click('#providers [data-provider="keyed"] .provider-key button.danger');
await panel.until(`spindlePanel.engine.catalog.providers.find((p) => p.id === 'keyed')?.models?.join() === 'keyed-model'`, { what: 'the list gone with the key' });
assert.equal(await panel.eval(`spindlePanel.engine.found.models.keyed ?? null`), null);

// 5. Which provider a new thread uses with nothing chosen. A server found with a model
// is used where nothing else is set up; but the provider a provider list itself names,
// when it takes no key, is set up as it is: a server found beside it does not take its
// place (here one that gives no model list, as a server of the user's own may).
await panel.eval(`localStorage.removeItem('spindle-new')`);
await panel.eval('location.reload()');
await new Promise((done) => setTimeout(done, 500));
await panel.until('spindlePanel?.engine');
assert.ok(await panel.eval(`spindlePanel.engine.found.local.find((server) => server.id === 'ollama').models.length > 0`), 'Ollama is still known with its model');
await panel.until(`document.querySelector('#model-words').textContent.startsWith(${firstFound} + ' ')`, { what: 'the server found, used where nothing else is set up' });
const silent = http.createServer((request, response) => { response.writeHead(404).end(); });
const silentPort = await listen(silent, 0);
const own = {
  version: 4, active_provider: 'mine', providers: [{
    id: 'mine', display_name: 'Mine', api_provider: 'openai', request_contract: 'openai-chat-completions',
    base_url: `http://127.0.0.1:${silentPort}/v1`, default_model: 'mine-model', models: ['mine-model'], requires_api_key: false,
  }],
};
fs.writeFileSync(catalogPath, JSON.stringify(own));
await panel.click('#settings');
await panel.until(`document.querySelector('#settings-dialog').open`);
await panel.files('#catalog-file', [catalogPath]);
await panel.until(`spindlePanel.engine.catalog.active_provider === 'mine'`, { what: 'the provider list naming its own provider' });
await panel.until(`document.querySelector('#model-words').textContent.startsWith('mine-model ')`, { what: 'the list\'s own provider, which takes no key, used for new threads' });
assert.ok(await panel.eval(`spindlePanel.engine.found.local.find((server) => server.id === 'ollama').models.length > 0`), 'with Ollama known beside it');
silent.close();

keyed.close();
await browser.close();
console.log('local-models passed: Ollama found on this computer (its chat models, no key) and chosen for new threads, a thread talked to it without an Origin, a stopped Ollama was said not running and sent nothing (also where a look begun while the message was written had seen it running), a provider\'s own list added the model its catalog lacked, and went with its key; with nothing chosen a new thread used the server found, and a provider list\'s own keyless provider where it names one');
process.exit(0);
