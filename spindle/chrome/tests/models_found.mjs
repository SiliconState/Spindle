// What Spindle for Browser reads of models found live (chrome/models.mjs), in Node: each
// provider's own list as it answers it (the Codex backend, OpenAI, Anthropic, Kimi,
// DeepSeek), and the servers on this computer as scripted ones here answer (Ollama, LM
// Studio, llama.cpp, one that is not running, asks for a key, or is something else).
//
// The models these lists add (`gpt-6.3-sol`, `claude-opus-6-20270101`, `k3.2-pro`, ...)
// are made up: no provider offers them. Each stands for one released after this build.
//
// usage: node chrome/tests/models_found.mjs
import assert from 'node:assert/strict';
import http from 'node:http';
import { ORIGIN_RULE, MIN_CONTEXT, asItRan, hasModel, keepOriginRule, readListing, lookAt, notRunning, onThisComputer, originRule, sameServer, SERVERS, templateEfforts, thinContext, withEfforts } from '../models.mjs';

// Codex backend
const codex = readListing({ models: [
  { slug: 'gpt-6.1-sol', visibility: 'list', priority: 5, context_window: 500000, input_modalities: ['text', 'image'] },
  { slug: 'codex-auto-review', visibility: 'hide', priority: 1 },
  { slug: 'gpt-6.2-sol', visibility: 'list', priority: 1, context_window: 500000, input_modalities: ['text'] },
] }, { contract: 'chatgpt-responses', profile: { base_url: 'https://chatgpt.com/backend-api/codex' } });
assert.deepEqual(codex, [{ id: 'gpt-6.2-sol', context_window: 500000, image_input: false }, { id: 'gpt-6.1-sol', context_window: 500000, image_input: true }]);
// OpenAI: no non-chat, no dated snapshots, newest first
const openai = readListing({ data: [
  { id: 'gpt-4o', created: 1 }, { id: 'text-embedding-3-large', created: 5 }, { id: 'gpt-6.3-sol', created: 9 },
  { id: 'gpt-6.2-sol-2026-10-01', created: 8 }, { id: 'gpt-image-2', created: 9 }, { id: 'gpt-4o-mini-tts', created: 9 },
  { id: 'gpt-realtime', created: 9 }, { id: 'o3', created: 3 }, { id: 'has space', created: 10 },
  { id: 'gpt-5.5-pro', created: 9 }, { id: 'o3-deep-research', created: 9 }, { id: 'gpt-5.1-codex-max', created: 9 }, { id: 'gpt-5-chat-latest', created: 9 }, { id: 'chatgpt-4o-latest', created: 9 }, { id: 'gpt-3.5-turbo-instruct', created: 9 },
] }, { contract: 'openai-chat-completions', profile: { base_url: 'https://api.openai.com', models: ['gpt-4o'] } });
assert.deepEqual(openai.map((m) => m.id), ['gpt-6.3-sol', 'o3', 'gpt-4o']);
// A dated snapshot the catalog names (a pinned default) stays, as does a model the
// filters would drop.
const pinned = readListing({ data: [
  { id: 'gpt-5', created: 2 }, { id: 'gpt-5-2025-08-07', created: 2 }, { id: 'gpt-4-turbo', created: 1 }, { id: 'gpt-4', created: 1 },
] }, { contract: 'openai-chat-completions', profile: { base_url: 'https://api.openai.com', default_model: 'gpt-5-2025-08-07', models: ['gpt-4-turbo'] } });
assert.deepEqual(pinned.map((m) => m.id), ['gpt-5', 'gpt-5-2025-08-07', 'gpt-4-turbo']);
// Anthropic: a dated copy of a known model is that model (so a default listed only by
// its dated name is seen offered), once; a dated new one stays as it is named.
const anthropic = readListing({ data: [
  { id: 'claude-opus-4-1-20250805', created_at: '2025-08-05T00:00:00Z' },
  { id: 'claude-opus-4-1', created_at: '2025-08-05T00:00:00Z' },
  { id: 'claude-opus-6-20270101', created_at: '2027-01-01T00:00:00Z', max_input_tokens: 1000000, max_tokens: 128000 },
  { id: 'claude-sonnet-5-5-20260915', created_at: '2026-09-15T00:00:00Z' },
] }, { contract: 'anthropic-messages', profile: { base_url: 'https://api.anthropic.com', default_model: 'claude-sonnet-5-5', models: ['claude-opus-4-1'] } });
assert.deepEqual(anthropic, [{ id: 'claude-opus-6-20270101', context_window: 1000000, max_output_tokens: 128000 }, { id: 'claude-sonnet-5-5' }, { id: 'claude-opus-4-1' }]);
// An aggregator's hundreds: the newest the engine takes, the catalog's own among them.
const many = readListing({ data: [{ id: 'old/default', created: 1 }, ...Array.from({ length: 300 }, (_, at) => ({ id: `new/model-${at}`, created: 1000 - at }))] },
  { contract: 'openai-chat-completions', profile: { base_url: 'https://openrouter.ai/api', default_model: 'old/default' } });
assert.equal(many.length, 200);
assert.deepEqual([many[0].id, many[198].id, many[199].id], ['new/model-0', 'new/model-198', 'old/default']);
// Kimi and DeepSeek facts
assert.deepEqual(readListing({ data: [{ id: 'k3.2-pro', context_length: 262144, supports_image_in: true, supports_reasoning: true }] }, { contract: 'anthropic-messages', profile: { base_url: 'https://api.kimi.com/coding' } }),
  [{ id: 'k3.2-pro', context_window: 262144, image_input: true, reasoning: true }]);
assert.deepEqual(readListing({ data: [{ id: 'deepseek-flash', context_window: 1048576, max_output_tokens: 393216, input_modalities: ['text', 'image'] }] }, { contract: 'openai-chat-completions', profile: { base_url: 'https://api.deepseek.com' } }),
  [{ id: 'deepseek-flash', context_window: 1048576, max_output_tokens: 393216, image_input: true }]);
assert.throws(() => readListing({ nope: 1 }), /no form/);

assert.ok(onThisComputer('http://127.0.0.1:11434/v1') && onThisComputer('http://localhost:1234') && !onThisComputer('https://api.openai.com'));
// As the engine counts a server local (and Chrome's leave for this computer covers).
assert.ok(!onThisComputer('http://spindle.localhost:8080'));
assert.equal(notRunning('http://127.0.0.1:9/x'), null);
assert.match(notRunning('http://localhost:8080/v1/chat/completions', SERVERS, 'press Retry'), /^llama\.cpp is not running on this computer \(nothing answers at localhost:8080\)\..*, then press Retry\.$/);
assert.match(notRunning('http://127.0.0.1:11434/v1/chat/completions'), /^Ollama is not running on this computer \(nothing answers at 127\.0\.0\.1:11434\)\. Open the Ollama app .*then send again\.$/);
assert.equal(originRule('abc').condition.initiatorDomains[0], 'abc');
// The rule is set while Chrome lets Spindle reach either address, taken off otherwise.
const granted = new Set();
const updates = [];
globalThis.chrome = {
  runtime: { id: 'abc' },
  permissions: { contains: async ({ origins }) => origins.every((origin) => granted.has(origin)) },
  declarativeNetRequest: {
    rules: [],
    getSessionRules: async () => chrome.declarativeNetRequest.rules,
    updateSessionRules: async (update) => { updates.push(update); chrome.declarativeNetRequest.rules = update.addRules; },
  },
};
// (Nothing is written while it is as it should be: not set without the leave, set with it.)
assert.equal(await keepOriginRule(), false);
granted.add('http://127.0.0.1/*');
assert.equal(await keepOriginRule(), true);
assert.equal(await keepOriginRule(), true);
granted.clear();
assert.equal(await keepOriginRule(), false);
assert.deepEqual(updates.map((update) => [update.removeRuleIds, update.addRules.map((rule) => rule.condition.initiatorDomains)]), [[[ORIGIN_RULE], [['abc']]], [[ORIGIN_RULE], []]]);
delete globalThis.chrome;

// Fake servers
const serve = (routes) => new Promise((done) => {
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      const route = routes[`${req.method} ${req.url}`];
      if (!route) { res.writeHead(404); return res.end(); }
      const out = typeof route === 'function' ? route(body && JSON.parse(body)) : route;
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(out));
    });
  }).listen(0, '127.0.0.1', () => done(server));
});
let shows = 0;
const ollama = await serve({
  'GET /api/tags': { models: [{ name: 'qwen3:8b', digest: 'd1' }, { name: 'nomic-embed-text:latest', digest: 'd2' }, { name: 'gemma3:4b', digest: 'd3' }, { name: 'llama3.2:3b', digest: 'd4' }, { name: 'gpt-oss:120b-cloud', digest: 'd5', remote_model: 'gpt-oss:120b', remote_host: 'https://ollama.com:443' }] },
  'GET /api/ps': { models: [{ name: 'llama3.2:3b', context_length: 4096 }] },
  'POST /api/show': (b) => (shows += 1, ({
    'qwen3:8b': { capabilities: ['completion', 'tools', 'thinking'], model_info: { 'general.architecture': 'qwen3', 'qwen3.context_length': 40960 } },
    'nomic-embed-text:latest': { capabilities: ['embedding'], model_info: {} },
    'gemma3:4b': { capabilities: ['completion', 'vision'], model_info: { 'general.architecture': 'gemma3', 'gemma3.context_length': 131072 } },
    'llama3.2:3b': { capabilities: ['completion', 'tools'], model_info: { 'general.architecture': 'llama', 'llama.context_length': 131072 } },
    'gpt-oss:120b-cloud': { capabilities: ['completion', 'tools', 'thinking'], model_info: { 'general.architecture': 'gptoss', 'gptoss.context_length': 131072 } },
  })[b.model]),
});
const seen = await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${ollama.address().port}` });
assert.equal(seen.running, true);
assert.equal(seen.error, null);
// Its chat models that call tools (not the embedding model, not gemma3, which cannot).
// (One in Ollama's cloud runs with all the context it was trained for, and is said to.)
assert.deepEqual(seen.models, [
  { id: 'qwen3:8b', context_window: 32768, tools: true, image_input: false, reasoning: true },
  { id: 'llama3.2:3b', context_window: 4096, tools: true, image_input: false, reasoning: false },
  { id: 'gpt-oss:120b-cloud', context_window: 131072, tools: true, image_input: false, reasoning: true },
]);
assert.deepEqual(seen.warnings.map((w) => [w.model ?? null, Boolean(w.context)]), [['llama3.2:3b', true], [null, false], [null, false]]);
assert.match(seen.warnings[0].text, /llama3\.2:3b runs with 4,096 tokens of context/);
assert.match(seen.warnings[1].text, /^Not offered: gemma3:4b\. It cannot call tools/);
assert.match(seen.warnings[2].text, /^gpt-oss:120b-cloud: it runs in Ollama's cloud, so what a thread on it sends leaves this computer\.$/);
// Looked at again: each model's facts are known by its digest, not asked again.
assert.equal(shows, 5);
await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${ollama.address().port}` });
assert.equal(shows, 5, 'no model asked about twice');
ollama.close();
const lms = await serve({ 'GET /api/v0/models': { data: [
  { id: 'qwen/qwen3-14b', type: 'llm', state: 'loaded', max_context_length: 40960, loaded_context_length: 8192, capabilities: ['tool_use'] },
  { id: 'text-embedding-nomic', type: 'embeddings' },
  { id: 'google/gemma-3-12b', type: 'vlm', max_context_length: 131072 },
] } });
const lm = await lookAt({ ...SERVERS[1], base: `http://127.0.0.1:${lms.address().port}` });
assert.deepEqual(lm.models, [{ id: 'qwen/qwen3-14b', context_window: 8192, tools: true }, { id: 'google/gemma-3-12b', context_window: 131072, image_input: true }]);
assert.deepEqual(lm.warnings.map((w) => [w.model, w.context]), [['qwen/qwen3-14b', true]]);
lms.close();
const llama = await serve({ 'GET /v1/models': { data: [{ id: 'model.gguf', meta: { n_ctx_train: 262144 } }] }, 'GET /props': { default_generation_settings: { n_ctx: 65536 } } });
const lc = await lookAt({ ...SERVERS[2], base: `http://127.0.0.1:${llama.address().port}/v1` });
assert.deepEqual(lc.models, [{ id: 'model.gguf', context_window: 65536 }]);
llama.close();
// The efforts its model takes, as llama-server has them from the chat template (Qwen4's, as
// build b2646 answers for it).
const qwen = { reasoning_effort_levels: ['low', 'high', 'xhigh'], reasoning_effort_rejected: ['minimal', 'medium', 'max'] };
for (const [data, efforts] of [[[{ id: 'one' }], ['low', 'high', 'xhigh']], [[{ id: 'one' }, { id: 'two' }], undefined]]) {
  const effortful = await serve({ 'GET /v1/models': { data }, 'GET /props': { default_generation_settings: { n_ctx: 65536 }, chat_template_caps: qwen } });
  const seen = await lookAt({ ...SERVERS[2], base: `http://127.0.0.1:${effortful.address().port}` });
  effortful.close();
  assert.deepEqual(seen.models.map((m) => m.effort_levels), data.map(() => efforts), 'the one model it runs, and no other');
}
// Levels the same to a template are listed by the highest: the others keep their names. One
// above every level listed is the template's default by another name: not taken.
assert.deepEqual(templateEfforts({ reasoning_effort_levels: ['low', 'max'], reasoning_effort_rejected: ['minimal'] }), ['low', 'medium', 'high', 'xhigh', 'max']);
assert.deepEqual(templateEfforts({ reasoning_effort_levels: ['none', 'low', 'high'], reasoning_effort_rejected: [] }), ['minimal', 'low', 'medium', 'high']);
// Until November 2026 it did not say which it refuses; before that, and where a template has
// no efforts, nothing of them. Anything else says nothing.
assert.deepEqual(templateEfforts({ reasoning_effort_levels: ['high', 'low'] }), ['low', 'high']);
for (const caps of [undefined, null, {}, { reasoning_effort_levels: [], reasoning_effort_rejected: [] }, { reasoning_effort_levels: 'high' }, { reasoning_effort_levels: ['none'], reasoning_effort_rejected: [] }, { reasoning_effort_levels: [{}, 3, 'HIGH'] }]) {
  assert.deepEqual(templateEfforts(caps), []);
}
const providersList = [{ id: 'one', context_window: 9 }, { id: 'two' }];
assert.deepEqual(withEfforts(providersList, [{ id: 'one', effort_levels: ['low'] }, { id: 'gone', effort_levels: ['max'] }]), [{ id: 'one', context_window: 9, effort_levels: ['low'] }, { id: 'two' }]);
for (const seen of [undefined, [], [{ id: 'one' }]]) assert.equal(withEfforts(providersList, seen), providersList);
const down = await lookAt({ ...SERVERS[0], base: 'http://127.0.0.1:9' });
assert.deepEqual(down, { running: false, models: [], warnings: [], error: null });
const shortContext = await serve({ 'GET /v1/models': { data: [{ id: 'small.gguf' }] }, 'GET /props': { default_generation_settings: { n_ctx: 4096 } } });
const thin = await lookAt({ ...SERVERS[2], base: `http://127.0.0.1:${shortContext.address().port}` });
assert.deepEqual(thin.warnings.map((w) => [w.model ?? null, w.context]), [[null, true]], 'a server-wide context warning');
assert.equal(thin.warnings[0].text, 'The server runs with 4,096 tokens of context, too few for Spindle, which needs 16K at the least (32K or more works well): start it with -c 32768 or more.');
shortContext.close();
// A model a thread would run with too little is said, wherever its window comes from:
// not loaded now, by the most it takes (Ollama's trained context, LM Studio's largest, a
// server without /props by its model's); loaded, by what it runs with (as above).
const smallOllama = await serve({
  'GET /api/tags': { models: [{ name: 'tiny:1b', digest: 't1' }, { name: 'roomy:8b', digest: 't2' }] },
  'GET /api/ps': { models: [] },
  'POST /api/show': (b) => ({
    'tiny:1b': { capabilities: ['completion', 'tools'], model_info: { 'general.architecture': 'tiny', 'tiny.context_length': 8192 } },
    'roomy:8b': { capabilities: ['completion', 'tools'], model_info: { 'general.architecture': 'roomy', 'roomy.context_length': 131072 } },
  })[b.model],
});
const unloaded = await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${smallOllama.address().port}` });
smallOllama.close();
assert.deepEqual(unloaded.models.map((m) => [m.id, m.context_window]), [['tiny:1b', 8192], ['roomy:8b', 32768]]);
assert.deepEqual(unloaded.warnings, [{ model: 'tiny:1b', context: true, text: 'tiny:1b takes at most 8,192 tokens of context, too few for Spindle, which needs 16K at the least (32K or more works well): pick a model made for more.' }]);
const smallStudio = await serve({ 'GET /api/v0/models': { data: [
  { id: 'small-llm', type: 'llm', max_context_length: 8192 },
  { id: 'big-llm', type: 'llm', max_context_length: 131072 },
] } });
const studio = await lookAt({ ...SERVERS[1], base: `http://127.0.0.1:${smallStudio.address().port}` });
smallStudio.close();
assert.deepEqual(studio.warnings.map((w) => [w.model, w.context, /takes at most 8,192 tokens/.test(w.text)]), [['small-llm', true, true]]);
const noProps = await serve({ 'GET /v1/models': { data: [{ id: 'small.gguf', meta: { n_ctx_train: 4096 } }, { id: 'big.gguf', meta: { n_ctx_train: 65536 } }] } });
const bare = await lookAt({ ...SERVERS[2], base: `http://127.0.0.1:${noProps.address().port}` });
noProps.close();
assert.deepEqual(bare.warnings.map((w) => [w.model, w.context]), [['small.gguf', true]], 'without /props, each model by its own');
// A server saying what it runs a model with (`max_model_len`), not the most the model
// takes, and an older LM Studio (its OpenAI-compatible list alone): each told its way to
// give it more.
const setLimit = await serve({ 'GET /v1/models': { data: [{ id: 'served', max_model_len: 8192 }] } });
const limited = await lookAt({ ...SERVERS[2], base: `http://127.0.0.1:${setLimit.address().port}` });
const olderStudio = await lookAt({ ...SERVERS[1], base: `http://127.0.0.1:${setLimit.address().port}` });
setLimit.close();
const few = 'too few for Spindle, which needs 16K at the least (32K or more works well)';
assert.deepEqual(limited.warnings.map((w) => w.text), [`served runs with 8,192 tokens of context, ${few}: start it with -c 32768 or more.`]);
assert.deepEqual(olderStudio.warnings.map((w) => w.text), [`served is loaded with 8,192 tokens of context, ${few}: load it with 32K or more (Context Length in LM Studio).`]);
// Let go since, a model is taken to run with what it ran with: warned about by that, in
// place of what it takes at most; one that ran with enough is not, nor one loaded now.
const ran = asItRan('ollama', unloaded, { 'tiny:1b': 4096, 'roomy:8b': 4096 });
assert.deepEqual(ran.models.map((m) => [m.id, m.context_window]), [['tiny:1b', 4096], ['roomy:8b', 4096]]);
assert.deepEqual(ran.warnings.map((w) => w.text), [
  "tiny:1b ran with 4,096 tokens of context when it was last loaded, too few for Spindle, which needs 16K at the least (32K or more works well): set Context length to 32K or more in Ollama's settings (or OLLAMA_CONTEXT_LENGTH=32768), then restart Ollama.",
  "roomy:8b ran with 4,096 tokens of context when it was last loaded, too few for Spindle, which needs 16K at the least (32K or more works well): set Context length to 32K or more in Ollama's settings (or OLLAMA_CONTEXT_LENGTH=32768), then restart Ollama.",
]);
assert.deepEqual(asItRan('ollama', unloaded, { 'roomy:8b': 65536 }).warnings, unloaded.warnings);
assert.deepEqual(asItRan('ollama', { ...unloaded, ran: { 'tiny:1b': 8192 } }, { 'tiny:1b': 4096 }).warnings, unloaded.warnings, 'loaded now, it is said as it runs');
assert.equal(thinContext('lmstudio', 'm', MIN_CONTEXT, 'runs'), null, 'the least it works in is enough');
assert.match(thinContext('lmstudio', 'm', 8192, 'runs').text, /^m is loaded with 8,192 tokens of context, too few for Spindle, which needs 16K at the least \(32K or more works well\): load it with 32K or more \(Context Length in LM Studio\)\.$/);
const other = await serve({});
const elsewhere = await lookAt({ ...SERVERS[2], base: `http://127.0.0.1:${other.address().port}` });
assert.equal(elsewhere.running, true);
assert.match(elsewhere.error, /^Something answers at 127\.0\.0\.1:\d+, but not as llama\.cpp does \(HTTP 404 for its model list\)$/);
other.close();
const streaming = await serve({});
streaming.removeAllListeners('request');
streaming.on('request', (req, res) => { res.writeHead(200, { 'content-type': 'text/event-stream' }); res.end('data: [DONE]\n\n'); });
const sse = await lookAt({ id: 'packed', name: 'Packed', base: `http://127.0.0.1:${streaming.address().port}/v1`, kind: 'openai' });
assert.equal(sse.running, true, 'a server answering in another form runs');
assert.match(sse.error, /no JSON for its model list/);
streaming.close();
const refusing = await serve({});
refusing.removeAllListeners('request');
refusing.on('request', (req, res) => { res.writeHead(403); res.end(); });
const refused = await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${refusing.address().port}` });
assert.equal(refused.error, 'Ollama refused Spindle (HTTP 403): set OLLAMA_ORIGINS=chrome-extension://* for Ollama, then restart it');
assert.deepEqual([refused.running, refused.refused], [true, true]);
refusing.close();
// Ollama refusing an extension's origin: its GETs (no Origin) pass, every POST is 403.
// It would refuse a message too: said, not offered with nothing known of its models.
const posts = await serve({ 'GET /api/tags': { models: [{ name: 'qwen3:8b', digest: 'p1' }, { name: 'cloud:1', digest: 'p2', remote_host: 'https://ollama.com:443' }] }, 'GET /api/ps': { models: [] } });
const answer = posts.listeners('request')[0];
posts.removeAllListeners('request');
posts.on('request', (req, res) => (req.method === 'POST' ? res.writeHead(403).end() : answer(req, res)));
const origin = await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${posts.address().port}` });
assert.deepEqual([origin.running, origin.refused, origin.models], [true, true, []]);
assert.match(origin.error, /^Ollama refused Spindle \(HTTP 403\): set OLLAMA_ORIGINS/);
posts.close();
// (One refusing only a model of its cloud is not refusing Spindle.)
const cloudOnly = await serve({ 'GET /api/tags': { models: [{ name: 'cloud:2', digest: 'p3', remote_host: 'https://ollama.com:443' }] }, 'GET /api/ps': { models: [] } });
const cloudSeen = await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${cloudOnly.address().port}` });
assert.deepEqual([cloudSeen.running, cloudSeen.error, cloudSeen.models], [true, null, [{ id: 'cloud:2' }]]);
cloudOnly.close();
// Servers asking for a key: said, with which key it is; asked with the one saved, they
// answer as any other, and a wrong one is said to be that.
const KEY = 'local-key-0123';
const guardedBy = (open, routes) => http.createServer((req, res) => {
  const route = `${req.method} ${req.url}`;
  req.resume();
  const known = routes[route];
  if (!open.includes(route) && req.headers.authorization !== `Bearer ${KEY}`) res.writeHead(401).end('{"error":{"message":"Invalid API Key"}}');
  else if (!known) res.writeHead(404).end();
  else res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(known));
});
const listening = async (server) => {
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  return `http://127.0.0.1:${server.address().port}`;
};
const llamaRoutes = {
  'GET /v1/models': { data: [{ id: 'new-model', aliases: ['new-model', 'newer'], owned_by: 'llamacpp', meta: { n_ctx_train: 262144 } }] },
  'GET /props': { default_generation_settings: { n_ctx: 131072 } },
};
// llama-server as it is now (its list guarded too), and until August 2026 (its list open
// to anyone, every message guarded): both ask for the key.
for (const [open, listed] of [[[], []], [['GET /v1/models'], ['new-model']]]) {
  const keyed = guardedBy(open, llamaRoutes);
  const server = { ...SERVERS[2], base: await listening(keyed) };
  const without = await lookAt(server);
  assert.deepEqual([without.running, without.refused, without.asks, without.models.map((m) => m.id)], [true, true, true, listed]);
  assert.equal(without.error, 'llama.cpp asks for a key: the one llama-server was started with (`--api-key` or `--api-key-file`).');
  const wrong = await lookAt(server, fetch, { key: 'another' });
  assert.deepEqual([wrong.refused, wrong.asks], [true, true]);
  assert.match(wrong.error, /^llama\.cpp refused the key saved for it: change it\./);
  assert.ok(!wrong.error.includes('another'), 'a key is never said');
  assert.equal((await lookAt(server, fetch, { locked: true })).error, "llama.cpp asks for its key, and Spindle's keys are locked: unlock them.");
  assert.deepEqual(await lookAt(server, fetch, { key: KEY }), {
    running: true, models: [{ id: 'new-model', context_window: 131072 }], warnings: [], error: null, names: ['new-model', 'newer'],
  });
  // A server of the user's own may only keep its list to itself: it asks, and a send is
  // not held back.
  const own = await lookAt({ id: 'own', name: 'Own', base: `${server.base}/v1`, kind: 'openai' });
  assert.deepEqual([own.asks, own.refused, own.error], [true, undefined, 'Own asks for a key: the one it was set up with.']);
  keyed.close();
}
// LM Studio with Require Authentication on (its own list and the OpenAI-compatible one),
// and an Ollama behind a proxy that asks for a key: every request carries it.
const studioKeyed = guardedBy([], { 'GET /api/v0/models': { data: [{ id: 'studio', type: 'llm', state: 'loaded', loaded_context_length: 65536, max_context_length: 65536 }] } });
const studioAt = { ...SERVERS[1], base: await listening(studioKeyed) };
assert.match((await lookAt(studioAt)).error, /^LM Studio asks for a key: an API token made in LM Studio/);
assert.deepEqual((await lookAt(studioAt, fetch, { key: KEY })).models, [{ id: 'studio', context_window: 65536 }]);
studioKeyed.close();
const proxied = guardedBy([], {
  'GET /api/tags': { models: [{ name: 'behind:8b' }] }, 'GET /api/ps': { models: [{ name: 'behind:8b', context_length: 65536 }] },
  'POST /api/show': { capabilities: ['completion', 'tools'], model_info: {} },
});
const proxiedAt = { ...SERVERS[0], base: await listening(proxied) };
const proxiedAsks = await lookAt(proxiedAt);
assert.deepEqual([proxiedAsks.asks, proxiedAsks.refused], [true, true]);
assert.match(proxiedAsks.error, /Ollama itself takes none/);
assert.doesNotMatch(proxiedAsks.error, /OLLAMA_ORIGINS/);
assert.deepEqual((await lookAt(proxiedAt, fetch, { key: KEY })).models.map((m) => [m.id, m.context_window, m.tools]), [['behind:8b', 65536, true]]);
proxied.close();
// llama-server loading its model answers 503 to everything: it is that server, not ready.
const loading = http.createServer((req, res) => { res.writeHead(503).end('{"error":{"message":"Loading model"}}'); });
const loadingSeen = await lookAt({ ...SERVERS[2], base: await listening(loading) });
assert.deepEqual([loadingSeen.running, loadingSeen.refused, loadingSeen.error], [true, undefined, 'llama.cpp is not ready (HTTP 503): it may still be loading its model. Look again in a moment.']);
loading.close();
// One that takes the connection and does not answer in time is told apart from none there.
const mute = http.createServer(() => {});
const muteAt = { ...SERVERS[2], base: await listening(mute) };
const muteSeen = await lookAt(muteAt);
mute.closeAllConnections();
await new Promise((done) => mute.close(done));
const noneSeen = await lookAt(muteAt);
assert.deepEqual([muteSeen.running, muteSeen.slow, noneSeen.running, noneSeen.slow], [false, true, false, undefined]);
// One address is one server, by whichever name; another port, or computer, is another.
assert.ok(sameServer('http://127.0.0.1:8080', 'http://localhost:8080/v1'));
assert.ok(!sameServer('http://127.0.0.1:8080', 'http://127.0.0.1:8081'));
assert.ok(!sameServer('http://192.168.1.5:8080', 'http://192.168.1.5:8080'), 'not on this computer');
assert.ok(!sameServer('http://127.0.0.1:8080', 'not an address'));
// Which models a server has: told only by one that just listed all of them.
const has = (server, name) => hasModel({ running: true, error: null, models: [], ...server }, name);
const llamaNow = { id: 'local', models: [{ id: 'new-model' }], names: ['new-model', 'newer'] };
assert.deepEqual(['new-model', 'NEWER', 'old-model'].map((name) => has(llamaNow, name)), [true, true, false]);
assert.ok(has({ ...llamaNow, running: false }, 'old-model'), 'not running: nothing is known of it now');
assert.ok(has({ ...llamaNow, error: 'asks for a key' }, 'old-model'));
assert.ok(has({ id: 'local', models: [{ id: 'other' }], names: null }, 'old-model'), 'not llama.cpp there: it may take a name it does not list');
assert.ok(has({ id: 'lmstudio', models: [{ id: 'a' }] }, 'b'));
const ollamaNow = { id: 'ollama', models: [], names: ['qwen3:8b', 'mini:latest'] };
assert.deepEqual(['qwen3:8b', 'mini', 'gone:12b', 'big:cloud', 'gpt-oss:120b-cloud'].map((name) => has(ollamaNow, name)), [true, true, false, true, true]);
assert.ok(has({ id: 'ollama', models: [{ id: 'qwen3:8b' }] }, 'gone:12b'), 'as an earlier build kept it (no names): not known');
assert.ok(has(null, 'any'));
// An Ollama with more models than are asked about one by one has them all: a thread on one
// past those is not told it is gone. (One that cannot call tools is not there for a thread.)
const crowded = await serve({
  'GET /api/tags': { models: [...Array(60).keys()].map((n) => ({ name: `m${n}:1b`, digest: n === 3 ? 'many-toolless' : 'many' })) },
  'GET /api/ps': { models: [] },
  'POST /api/show': ({ model }) => ({ capabilities: model === 'm3:1b' ? ['completion'] : ['completion', 'tools'], model_info: {} }),
});
const crowdedSeen = { id: 'ollama', ...await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${crowded.address().port}` }) };
crowded.close();
assert.equal(crowdedSeen.models.length, 49);
assert.deepEqual(['m0:1b', 'm59:1b', 'm3:1b', 'm60:1b'].map((name) => hasModel(crowdedSeen, name)), [true, true, false, false]);
// An answer in a shape of its own is an answer: the server runs (its provider keeps the
// models its catalog names), and a list without `data` around it is read.
for (const [body, ids] of [[() => null, []], [{ data: {} }, []], [{ nope: 1 }, []], [[{ id: 'bare.gguf' }], ['bare.gguf']]]) {
  const odd = await serve({ 'GET /v1/models': body });
  const got = await lookAt({ id: 'own', name: 'Own', base: `http://127.0.0.1:${odd.address().port}/v1`, kind: 'openai' });
  assert.deepEqual([got.running, got.error, got.models.map((m) => m.id)], [true, null, ids]);
  odd.close();
}
const shapes = await serve({ 'GET /api/tags': { models: 'none' }, 'GET /api/ps': () => null });
assert.deepEqual(await lookAt({ ...SERVERS[0], base: `http://127.0.0.1:${shapes.address().port}` }), { running: true, models: [], warnings: [], error: null });
shapes.close();
assert.deepEqual(readListing([{ id: 'listed/bare', created: 1 }], { contract: 'openai-chat-completions', profile: { base_url: 'https://api.together.xyz' } }), [{ id: 'listed/bare' }]);
console.log('models-found passed: provider lists read (Codex, OpenAI, Anthropic, Kimi, DeepSeek) and servers on this computer looked at (Ollama, LM Studio, llama.cpp, stopped, refusing, asking for a key, loading, something else)');
