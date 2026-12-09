// Models found live in Spindle for Browser, in a disposable real Chrome profile:
//
// - On this computer: an Ollama at its usual address (scripted here, refusing an
//   extension's Origin with 403 as Ollama does unless told otherwise) is found by "Look
//   for local models"; its chat models that call tools (not its embedding model, not one
//   without tools) become a provider taking no key; one loaded, then let go when idle,
//   keeps the context it ran with; a thread talks to it, Spindle's requests carrying no
//   Origin;
//   and once it stops, sending says it is not running and how to start it, sending
//   nothing.
// - A provider's own model list: a provider of an imported providers.json that takes a
//   key lists its models once the key is saved, and the one the catalog lacked is added.
// - Which provider a new thread uses with nothing chosen: the server found, unless the
//   provider list names a provider of its own that takes no key.
// - A server that asks for a key (llama-server started with one): its own row takes it,
//   says at once whether it is the right one, and every request carries it; sending without
//   it opens that field and sends nothing. The key locked, changed on the server, removed.
// - One that has other models now: no message goes to a model it does not have any more.
// - One address is one entry: a provider list naming a provider of its own at a known
//   server's address takes its place. One that takes a key is held to the same: no message
//   to a model it does not have any more, and said not to run when it does not.
// - Ollama: a model of its cloud while it is not signed in there, its last model removed.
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
/** What `/api/ps` says is loaded now (step 1b loads qwen3:8b, then lets it go). */
let loadedNow = [];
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
    if (route === 'GET /api/ps') return json({ models: loadedNow });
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
// 1b. Loaded, the model runs with the context Ollama gives it (its own count); let go
// when idle (unloaded), it is taken to run with that again, not with the 32K guess.
const windowOf = `spindlePanel.engine.catalog.providers.find((p) => p.id === 'ollama')?.model_specs['qwen3:8b']?.context_window`;
loadedNow = [{ name: 'qwen3:8b', context_length: 131072 }];
await panel.click('#local-look');
await panel.until(`${windowOf} === 131072 || null`, { what: 'the context the loaded model runs with' });
loadedNow = [];
const looksBefore = ollamaSeen.filter((seen) => seen.url === '/api/ps').length;
await panel.until(`!document.querySelector('#local-look').disabled || null`, { what: 'the first look to end' });
await panel.click('#local-look');
// (The button is given back once the look has ended and the panel heard what it found.)
await panel.until(`document.querySelector('#local-look').disabled || null`, { timeout: 5_000 }).catch(() => {});
await panel.until(`!document.querySelector('#local-look').disabled || null`, { what: 'the second look to end' });
assert.ok(ollamaSeen.filter((seen) => seen.url === '/api/ps').length > looksBefore, 'looked again');
assert.equal(await panel.eval(windowOf), 131072, 'unloaded, the model keeps the context it ran with');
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

// 6. llama.cpp started with a key. (Its usual port: a llama-server running here keeps it.)
const llama = { key: 'llama-key-0123456789', openList: false, models: [{ id: 'first-model', aliases: ['first-model'] }], seen: [] };
const llamaServer = http.createServer((request, response) => {
  const parts = [];
  request.on('data', (part) => parts.push(part));
  request.on('end', () => {
    const body = Buffer.concat(parts).toString();
    const right = request.headers.authorization === `Bearer ${llama.key}`;
    llama.seen.push({ route: `${request.method} ${request.url}`, right, authorization: request.headers.authorization ?? null, origin: request.headers.origin ?? null, model: body ? JSON.parse(body).model : null, effort: body ? JSON.parse(body).reasoning_effort ?? null : null });
    const json = (value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value));
    const list = request.url === '/v1/models';
    if (!right && !(list && llama.openList)) return response.writeHead(401, { 'content-type': 'application/json' }).end('{"error":{"message":"Invalid API Key","type":"authentication_error","code":401}}');
    if (list) return json({ data: llama.models.map((model) => ({ ...model, owned_by: 'llamacpp', meta: { n_ctx_train: 262144 } })) });
    if (request.url === '/props') return json({ default_generation_settings: { n_ctx: 131072 }, ...(llama.caps && { chat_template_caps: llama.caps }) });
    if (request.url === '/v1/chat/completions' && llama.drops) return request.socket.destroy();
    if (request.url === '/v1/chat/completions' && llama.fails) return response.writeHead(400, { 'content-type': 'application/json' }).end('{"error":{"message":"not this one"}}');
    if (request.url === '/v1/chat/completions') return sse(response, `hello from ${llama.models[0].id}`);
    return response.writeHead(404).end();
  });
});
const llamaHere = await listen(llamaServer, 8080).then(() => true, (error) => {
  console.log(`(a server asking for a key skipped: 127.0.0.1:8080 is taken (${error.code}))`);
  return false;
});
const llamaChats = () => llama.seen.filter((seen) => seen.route === 'POST /v1/chat/completions');
const field = '#local-servers [data-server="local"] .provider-key';
const rowText = (id) => `document.querySelector('#local-servers [data-server="${id}"]')?.innerText ?? ''`;
const toastText = `document.querySelector('#toast-text')?.textContent ?? ''`;
const settings = async () => {
  if (!(await panel.eval(`document.querySelector('#settings-dialog').open`))) await panel.click('#settings');
  await panel.until(`document.querySelector('#settings-dialog').open`);
  await panel.eval(`document.querySelector('[data-fold="providers"]').open = true`);
};
const closeDialogs = () => panel.eval(`document.querySelectorAll('dialog[open]').forEach((dialog) => dialog.close())`);
const look = async () => {
  await panel.until(`!document.querySelector('#local-look').disabled || null`);
  await panel.click('#local-look');
  await panel.until(`document.querySelector('#local-look').disabled || null`, { timeout: 3_000 }).catch(() => {});
  await panel.until(`!document.querySelector('#local-look').disabled || null`, { what: 'the look to end' });
};
const typeKey = async (key) => {
  await panel.eval(`(() => { const input = document.querySelector('${field} input'); input.value = ''; })()`);
  await panel.type(`${field} input`, key);
  await panel.click(`${field} button.primary`);
};
const chooseForNew = async (provider, model) => {
  await panel.eval(`localStorage.setItem('spindle-new', JSON.stringify(${JSON.stringify({ provider, model })}))`);
  await panel.eval('location.reload()');
  await new Promise((done) => setTimeout(done, 500));
  await panel.until('spindlePanel?.engine');
};
const write = async (text) => {
  await panel.eval(`(() => { const box = document.querySelector('#prompt'); box.value = ''; box.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  await panel.type('#prompt', text);
  await panel.click('#send');
};
if (llamaHere) {
  await settings();
  await panel.eval(`document.querySelector('[data-fold="catalog"]').open = true`);
  await panel.click('#catalog-builtin');
  await panel.until(`!spindlePanel.engine.catalogSaved || null`, { what: 'the built-in providers again' });
  await settings();
  await look();
  // It asks: the row says so and which key it is, its field open. Another server's news
  // redraws the rows; what is being typed stays.
  await panel.until(`/asks for a key/.test(${rowText('local')})`, { what: 'llama.cpp asking for its key' });
  assert.match(await panel.eval(rowText('local')), /the one llama-server was started with \(--api-key or --api-key-file\)/);
  assert.match(await panel.eval(toastText), /llama\.cpp is running and asks for a key/);
  await panel.type(`${field} input`, 'half-typed');
  const studio = http.createServer((request, response) => {
    request.resume();
    if (request.url !== '/api/v0/models') return response.writeHead(404).end();
    return response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ data: [{ id: 'studio', type: 'llm', state: 'loaded', loaded_context_length: 65536 }] }));
  });
  const studioHere = await listen(studio, 1234).then(() => true, () => false);
  if (studioHere) {
    await look();
    await panel.until(`/1 model/.test(${rowText('lmstudio')})`, { what: 'another server found, the rows drawn again' });
    assert.equal(await panel.eval(`document.querySelector('${field} input').value`), 'half-typed', 'the key being typed stays');
    studio.close();
    studio.closeAllConnections?.();
  }
  // A wrong one is said to be that; then the right one: its model is there.
  await typeKey('not-the-key');
  await panel.until(`/refused that key/.test(${toastText})`, { what: 'the wrong key said' });
  assert.match(await panel.eval(rowText('local')), /refused its key/);
  // Sending meanwhile opens the field, and sends nothing.
  await closeDialogs();
  await chooseForNew('local', 'first-model');
  await write('say hello');
  await panel.until(`document.querySelector('#settings-dialog').open && /refused the key/.test(document.querySelector('#settings-note').textContent)`, { what: 'Settings opened at the key' });
  await panel.until(`document.activeElement === document.querySelector('${field} input') || null`, { what: 'the key field focused' });
  assert.equal(llamaChats().length, 0, 'no message without the right key');
  assert.equal(await panel.eval(`document.querySelector('#prompt').value`), 'say hello', 'the message stays in the box');
  await typeKey(llama.key);
  await panel.until(`/llama\\.cpp takes the key: 1 model\\./.test(${toastText})`, { what: 'the right key taken' });
  assert.match(await panel.eval(rowText('local')), /127\.0\.0\.1:8080 · 1 model · key saved/);
  assert.equal(await panel.eval(`document.querySelector('${field}').hidden`), true, 'the field closes once the key is taken');
  assert.equal(await panel.eval(`[...document.querySelectorAll('input')].some((input) => input.value.includes(${JSON.stringify(llama.key)}))`), false, 'and keeps no key in it');
  assert.equal(await panel.eval(`spindlePanel.engine.catalog.providers.find((p) => p.id === 'local').model_specs['first-model'].context_window`), 131072);
  assert.ok(!(await panel.eval(`JSON.stringify([spindlePanel.engine, [...spindlePanel.threads.values()]])`)).includes(llama.key), 'no panel is given the key');
  await closeDialogs();
  await panel.click('#send');
  await panel.until(`document.querySelector('#history')?.innerText.includes('hello from first-model')`, { timeout: 60_000, what: 'the reply with the key' });
  assert.deepEqual(llamaChats().map(({ right, origin, model }) => [right, origin, model]), [[true, null, 'first-model']]);
  const llamaThread = await panel.eval('spindlePanel.current');
  const idle = (id) => panel.until(`spindlePanel.threads.get(${JSON.stringify(id)})?.state === 'idle' || null`, { what: 'the turn to end' });
  await idle(llamaThread);
  // (It is looked at, not asked for a list as a provider elsewhere is.)
  assert.equal(await panel.eval(`spindlePanel.engine.found.models.local ?? null`), null);

  // 7. Another model in its place: the thread's is gone. Nothing goes to the new one under
  // the old one's name; the model page opens on the one there is.
  llama.models = [{ id: 'second-model', aliases: ['second-model', 'second'] }];
  await write('and now');
  await panel.until(`document.querySelector('#model-dialog').open || null`, { what: 'the model page' });
  assert.match(await panel.eval(toastText), /^llama\.cpp does not offer first-model now\. It has second-model\./);
  assert.equal(llamaChats().length, 1, 'nothing sent to another model');
  await panel.until(`/second-model/.test(document.querySelector('#model-name').innerText) || null`, { what: 'the model there is, chosen' });
  await panel.click('#model-apply');
  await panel.until(`spindlePanel.threads.get(${JSON.stringify(llamaThread)})?.model === 'second-model' || null`, { what: 'the thread on the model there is' });
  await closeDialogs();
  assert.equal(await panel.eval(`document.querySelector('#prompt').value`), 'and now', 'the message stays in the box');
  await panel.click('#send');
  await panel.until(`document.querySelector('#history')?.innerText.includes('hello from second-model')`, { timeout: 60_000, what: 'the reply of the model there is' });
  await idle(llamaThread);
  assert.equal(llamaChats().at(-1).model, 'second-model');
  // Retry is held to the same: a turn that failed, its model swapped since.
  llama.fails = true;
  await write('fail once');
  await panel.until(`spindlePanel.threads.get(${JSON.stringify(llamaThread)})?.state === 'failed' || null`, { timeout: 60_000, what: 'the turn to fail' });
  llama.fails = false;
  llama.models = [{ id: 'third-model', aliases: ['third-model'] }];
  const beforeRetry = llamaChats().length;
  await panel.click('#retry');
  await panel.until(`document.querySelector('#model-dialog').open || null`, { what: 'the model page at Retry' });
  assert.match(await panel.eval(toastText), /^llama\.cpp does not offer second-model now\. It has third-model\. Go on with this, or choose another\.$/);
  assert.equal(llamaChats().length, beforeRetry, 'Retry sent nothing to another model');
  assert.equal(await panel.eval(`document.querySelector('#model-apply').textContent`), 'Go on with this');
  await panel.click('#model-apply');
  await panel.until(`document.querySelector('#history')?.innerText.includes('hello from third-model')`, { timeout: 60_000, what: 'the retried reply' });
  await idle(llamaThread);
  assert.equal(llamaChats().at(-1).model, 'third-model');
  llama.models = [{ id: 'second-model', aliases: ['second-model', 'second'] }];
  await settings();
  await look();
  await closeDialogs();
  // A new thread does not start on the one gone either (chosen before, for new threads).
  await chooseForNew('local', 'first-model');
  await panel.until(`document.querySelector('#model-words').textContent.startsWith('second-model ') || null`, { what: 'a new thread on the model there is' });

  // 8. The key changed on the server: said, and the field opened, before a message goes.
  llama.key = 'rotated-key-0123456789';
  const before8 = llamaChats().length;
  await write('with the old key');
  await panel.until(`/refused the key/.test(document.querySelector('#settings-note').textContent) && document.querySelector('#settings-dialog').open || null`, { what: 'the old key refused' });
  assert.equal(llamaChats().length, before8);
  await typeKey(llama.key);
  await panel.until(`/takes the key/.test(${toastText})`, { what: 'the new key taken' });

  // 9. The keys locked with a passphrase: its key is among them. Unlocked, it is used.
  // (A turn that failed before it: Retry is held to the same as a message.)
  await closeDialogs();
  const openLlamaThread = async () => {
    if (await panel.eval(`Boolean(spindlePanel.current)`)) await panel.click('#home');
    await panel.click(`#threads .thread-row[data-id="${llamaThread}"]`);
    await panel.until(`spindlePanel.current === ${JSON.stringify(llamaThread)} || null`);
  };
  await openLlamaThread();
  llama.models = [{ id: 'third-model', aliases: ['third-model'] }];
  llama.fails = true;
  await write('fail before the lock');
  await panel.until(`spindlePanel.threads.get(${JSON.stringify(llamaThread)})?.state === 'failed' || null`, { timeout: 60_000, what: 'the turn to fail' });
  llama.fails = false;
  const before9 = llamaChats().length;
  await settings();
  await panel.eval(`document.querySelector('[data-fold="vault"]').open = true`);
  await panel.type('#vault input', 'a passphrase');
  await panel.type('#vault input:nth-of-type(2)', 'a passphrase');
  await panel.click('#vault [data-vault="set"]');
  await panel.click('#vault [data-vault="lock"]');
  await panel.until(`spindlePanel.engine.vault.locked || null`, { what: 'the keys locked' });
  await look();
  await panel.until(`/its key is locked/.test(${rowText('local')})`, { what: 'the row saying its key is locked' });
  assert.equal(await panel.eval(`document.querySelector('${field}')`), null, 'no field for a key while they are locked');
  const saidLocked = `/keys are locked: unlock them to send/.test(document.querySelector('#settings-note').textContent) && document.querySelector('#settings-dialog').open || null`;
  await closeDialogs();
  await panel.click('#retry');
  await panel.until(saidLocked, { what: 'Retry said the keys are locked' });
  await closeDialogs();
  await panel.eval(`document.querySelector('#settings-note').textContent = ''`);
  await panel.click('#home');
  await write('locked');
  await panel.until(saidLocked, { what: 'sending said the keys are locked' });
  assert.equal(llamaChats().length, before9);
  await panel.eval(`document.querySelector('[data-fold="vault"]').open = true`);
  await panel.type('#vault input', 'a passphrase');
  await panel.click('#vault [data-vault="unlock"]');
  await panel.until(`/1 model · key saved/.test(${rowText('local')})`, { timeout: 60_000, what: 'the server taking its unlocked key' });
  await closeDialogs();
  await openLlamaThread();
  await panel.click('#retry');
  await idle(llamaThread);
  assert.deepEqual([llamaChats().length, llamaChats().at(-1).right], [before9 + 1, true], 'Retry went once they were unlocked');
  llama.models = [{ id: 'second-model', aliases: ['second-model', 'second'] }];
  await settings();

  // 10. The key removed: it asks again. An older llama-server lists its models to anyone and
  // asks for the key for the rest: it is seen to ask, its models listed.
  llama.openList = true;
  await panel.click('#local-servers [data-server="local"] [data-act="key"]');
  await panel.click(`${field} button.danger`);
  await panel.until(`/asks for a key/.test(${rowText('local')})`, { what: 'the key asked for again' });
  assert.equal(await panel.eval(`spindlePanel.engine.found.local.find((server) => server.id === 'local').models[0].id`), 'second-model');
  llama.openList = false;

  // 11. One address, one entry: a provider list naming a provider of its own there (with a
  // key) takes the known one's place, in Settings and in the model page; a thread on the
  // known one is shown the way over.
  fs.writeFileSync(catalogPath, JSON.stringify({
    version: 4, providers: [{
      id: 'mine-llama', display_name: 'My llama', api_provider: 'openai', request_contract: 'openai-chat-completions',
      base_url: 'http://localhost:8080', default_model: 'second-model', models: ['second-model'], requires_api_key: true,
      model_aliases: { 'short-name': 'fourth-model' },
    }],
  }));
  await panel.files('#catalog-file', [catalogPath]);
  await panel.until(`spindlePanel.engine.catalog.providers.some((p) => p.id === 'mine-llama') || null`, { what: 'the imported provider' });
  await settings();
  await panel.until(`!document.querySelector('#local-servers [data-server="local"]') || null`, { what: 'one entry for one address' });
  assert.ok(await panel.eval(`spindlePanel.engine.catalog.providers.some((p) => p.id === 'local')`), 'threads on it keep their provider');
  await closeDialogs();
  await panel.eval(`document.querySelector('#model-chip').click()`);
  await panel.until(`document.querySelector('#model-dialog').open || null`);
  await panel.eval(`document.querySelector('#model-provider .picker-field').click()`);
  const offered = await panel.eval(`[...document.querySelectorAll('#model-provider .picker-option')].map((option) => option.dataset.value)`);
  assert.ok(offered.includes('mine-llama') && !offered.includes('local'), `one entry for one address in the model page: ${offered}`);
  await closeDialogs();
  await openLlamaThread();
  const before11 = llamaChats().length;
  await write('where now');
  await panel.until(`document.querySelector('#model-dialog').open || null`, { what: 'the way over to it' });
  assert.match(await panel.eval(toastText), /^My llama is what your provider list names at 127\.0\.0\.1:8080\./);
  assert.match(await panel.eval(`document.querySelector('#model-provider').innerText`), /My llama/);
  assert.equal(llamaChats().length, before11);
  // It is the thread's now; its key, saved in its row, goes with the message.
  const on = (model) => panel.until(`(() => { const thread = spindlePanel.threads.get(${JSON.stringify(llamaThread)}); return (thread.provider === 'mine-llama' && thread.model === '${model}') || null; })()`, { what: `the thread on ${model}` });
  await panel.click('#model-apply');
  await on('second-model');
  await panel.click('#send');
  await panel.until(`/Add your My llama key to send/.test(document.querySelector('#settings-note').textContent) && document.querySelector('#settings-dialog').open || null`, { what: 'its key asked for' });
  await panel.click('[data-provider="mine-llama"] [data-act="key"]');
  await panel.type('[data-provider="mine-llama"] .provider-key input', llama.key);
  await panel.click('[data-provider="mine-llama"] .provider-key button.primary');
  await panel.until(`spindlePanel.engine.vault.kinds['mine-llama'] || null`, { what: 'its key kept' });
  assert.equal(await panel.eval(`document.querySelector('#local-servers [data-server="mine-llama"]')`), null, 'its row is among the providers alone');
  await look();
  await panel.until(`/^My llama is running, in your provider list above; no other local model server is\\.$/.test(${toastText}) || null`, { what: 'a look finding it alone' });
  await closeDialogs();
  await panel.click('#send');
  await panel.until(`document.querySelector('#history')?.innerText.includes('where now') && spindlePanel.threads.get(${JSON.stringify(llamaThread)}).state === 'idle' || null`, { timeout: 60_000, what: 'the reply through it' });
  assert.deepEqual(llamaChats().slice(before11).map(({ right, model }) => [right, model]), [[true, 'second-model']]);
  // Its model swapped: no message under the old one's name, as with a server taking no key.
  llama.models = [{ id: 'fourth-model', aliases: ['fourth-model'] }];
  await write('and here');
  await panel.until(`document.querySelector('#model-dialog').open || null`, { what: 'the model page for a provider with a key' });
  assert.match(await panel.eval(toastText), /^My llama does not offer second-model now\. It has fourth-model\. Save this, then send again\.$/);
  assert.equal(llamaChats().length, before11 + 1);
  await panel.until(`/fourth-model/.test(document.querySelector('#model-name').innerText) || null`, { what: 'the model it has, chosen' });
  await panel.click('#model-apply');
  await on('fourth-model');
  await panel.click('#send');
  await panel.until(`document.querySelector('#history')?.innerText.includes('hello from fourth-model')`, { timeout: 60_000, what: 'the reply of the model it has' });
  await idle(llamaThread);
  assert.equal(llamaChats().at(-1).model, 'fourth-model');
  // Nothing known of its efforts: at most high. The server started again with a template
  // that says them (Qwen4's: xhigh and no medium): the open model page has them, and a
  // message carries the one chosen.
  const chip = (name) => `[...document.querySelectorAll('#model-effort button')].find((button) => button.dataset.effort === '${name}')`;
  const effortNote = `document.querySelector('#effort-note').textContent`;
  await panel.eval(`document.querySelector('#model-chip').click()`);
  await panel.until(`document.querySelector('#model-dialog').open && ${chip('xhigh')} || null`, { what: 'the efforts' });
  await panel.eval(`${chip('xhigh')}.click()`);
  assert.match(await panel.eval(effortNote), /^Reasoning effort high\./);
  llama.caps = { supports_reasoning_effort: true, reasoning_effort_levels: ['low', 'high', 'xhigh'], reasoning_effort_rejected: ['minimal', 'medium', 'max'] };
  await panel.eval(`document.querySelector('#local-look').click()`);
  await panel.until(`/^Reasoning effort xhigh\\./.test(${effortNote}) || null`, { what: 'the open page with the efforts it says' });
  assert.equal(await panel.eval(`${chip('xhigh')}.getAttribute('aria-checked')`), 'true', 'the one chosen stays');
  await panel.eval(`${chip('medium')}.click()`);
  assert.match(await panel.eval(effortNote), /^Reasoning effort low\./, 'none it refuses is asked for');
  await panel.eval(`${chip('xhigh')}.click()`);
  await panel.click('#model-apply');
  await panel.until(`spindlePanel.threads.get(${JSON.stringify(llamaThread)}).effort === 'xhigh' || null`, { what: 'the effort kept' });
  await panel.until(`/xhigh/.test(document.querySelector('#model-words').textContent) || null`, { what: 'the effort in the bar' });
  const before12 = llamaChats().length;
  await write('think harder');
  await panel.until(`document.querySelector('#history')?.innerText.includes('think harder') && spindlePanel.threads.get(${JSON.stringify(llamaThread)}).state === 'idle' || null`, { timeout: 60_000, what: 'the reply at that effort' });
  await idle(llamaThread);
  assert.deepEqual(llamaChats().slice(before12).map(({ model, effort }) => [model, effort]), [['fourth-model', 'xhigh']]);
  // A new thread chosen on the one gone starts on the one there is; a name the list gives a
  // model is that model's.
  await chooseForNew('mine-llama', 'second-model');
  await panel.until(`document.querySelector('#model-words').textContent.startsWith('fourth-model ') || null`, { what: 'a new thread on the model it has' });
  await chooseForNew('mine-llama', 'Short_Name');
  await panel.until(`document.querySelector('#model-words').textContent.startsWith('Short_Name ') || null`, { what: 'a name of the list kept' });
  // Gone while a turn was at it: the turn that fails says so, not only that the connection did.
  await openLlamaThread();
  llama.drops = true;
  await write('still with me');
  const failed = await panel.until(`(() => { const thread = spindlePanel.threads.get(${JSON.stringify(llamaThread)}); return thread.state === 'failed' && thread; })()`, { timeout: 90_000, what: 'the turn to fail' });
  assert.match(failed.note, /My llama is not running on this computer \(nothing answers at localhost:8080\)\. Start My llama's server, then press Retry\.$/);
  // Stopped before one: nothing is sent, and the message stays in the box.
  llamaServer.close();
  llamaServer.closeAllConnections?.();
  await panel.click('#home');
  await write('anyone there');
  await panel.until(`/^My llama is not running on this computer\\. Start My llama's server, then send again\\.$/.test(${toastText}) || null`, { what: 'it said not to run' });
  assert.equal(await panel.eval(`document.querySelector('#prompt').value`), 'anyone there');
  assert.equal(await panel.eval(`spindlePanel.current ?? null`), null, 'no thread begun');
  await settings();
  await panel.eval(`document.querySelector('[data-fold="catalog"]').open = true`);
  await panel.click('#catalog-builtin');
  await panel.until(`!spindlePanel.engine.catalogSaved || null`, { what: 'the built-in providers again' });
  await closeDialogs();
}
llamaServer.close();
llamaServer.closeAllConnections?.();

// 12. Ollama: a model of its cloud, while Ollama is not signed in there. Ollama itself asks
// for no key: the failed turn says what signs it in, and no key field is offered.
const tags = { models: [{ name: 'big:cloud', remote_host: 'https://ollama.com' }, { name: 'small:8b' }], signedIn: false, chats: 0 };
const ollamaAgain = http.createServer((request, response) => {
  request.resume();
  request.on('end', () => {
    const json = (value, status = 200) => response.writeHead(status, { 'content-type': 'application/json' }).end(JSON.stringify(value));
    if (request.url === '/api/tags') return json({ models: tags.models });
    if (request.url === '/api/ps') return json({ models: [] });
    if (request.url === '/api/show') return json({ capabilities: ['completion', 'tools'], model_info: { 'general.architecture': 'a', 'a.context_length': 131072 } });
    if (request.url === '/v1/chat/completions') {
      tags.chats += 1;
      return tags.signedIn ? sse(response, 'hello from the cloud') : json({ error: { message: 'unauthorized', type: 'api_error' } }, 401);
    }
    return response.writeHead(404).end();
  });
});
await listen(ollamaAgain, 11434);
await settings();
await look();
await panel.until(`/2 models/.test(${rowText('ollama')})`, { what: 'Ollama found again' });
await closeDialogs();
await chooseForNew('ollama', 'big:cloud');
await write('say hello');
const cloudThread = await panel.until(`(() => { const thread = [...spindlePanel.threads.values()].find((one) => one.model === 'big:cloud'); return thread?.state === 'failed' && thread; })()`, { timeout: 60_000, what: 'the refused turn' });
assert.match(cloudThread.note, /Ollama runs that model in its cloud, where it is not signed in: run `ollama signin` in a terminal\. Then press Retry\.$/);
await settings();
assert.match(await panel.eval(rowText('ollama')), /ollama signin/);
assert.equal(await panel.eval(`document.querySelector('#local-servers [data-server="ollama"] .provider-key')`), null, 'no key asked for');
await closeDialogs();
tags.signedIn = true;
await panel.click('#retry');
await panel.until(`document.querySelector('#history')?.innerText.includes('hello from the cloud')`, { timeout: 60_000, what: 'the reply once signed in' });
await panel.until(`!spindlePanel.engine.found.local.find((server) => server.id === 'ollama').wants || null`, { what: 'the refusal forgotten' });
// A model removed from Ollama: said, with what it has; its last one removed: that too.
await chooseForNew('ollama', 'small:8b');
await write('say hello');
await panel.until(`[...spindlePanel.threads.values()].some((one) => one.model === 'small:8b' && one.state === 'idle') || null`, { timeout: 60_000, what: 'a thread on the small one' });
tags.models = [{ name: 'other:4b' }];
const chatsBefore = tags.chats;
await write('still there');
await panel.until(`document.querySelector('#model-dialog').open || null`, { what: 'the model page' });
assert.match(await panel.eval(toastText), /^Ollama does not offer small:8b now\. It has other:4b\./);
await closeDialogs();
tags.models = [];
await settings();
await look();
await panel.until(`!spindlePanel.engine.catalog.providers.some((p) => p.id === 'ollama') || null`, { what: 'no provider without a model' });
await closeDialogs();
await panel.click('#send');
await panel.until(`/^Ollama has no model Spindle can use now/.test(${toastText}) || null`, { what: 'an Ollama without models said' });
assert.equal(tags.chats, chatsBefore, 'nothing sent to a model it does not have');
ollamaAgain.close();
ollamaAgain.closeAllConnections?.();

keyed.close();
await browser.close();
console.log('local-models passed: Ollama found on this computer (its chat models, no key) and chosen for new threads, a model let go when idle kept the context it ran with, a thread talked to it without an Origin, a stopped Ollama was said not running and sent nothing (also where a look begun while the message was written had seen it running), a provider\'s own list added the model its catalog lacked, and went with its key; with nothing chosen a new thread used the server found, and a provider list\'s own keyless provider where it names one; llama.cpp asking for a key took it in its own row (wrong, right, changed, locked, removed) and got no message without it; a model swapped or removed was not sent to; one address was one entry; Ollama\'s cloud said what signs it in');
process.exit(0);
