// Models found live, for the engine to add to its catalog (`client.setFound`): what each
// provider's own model list names (asked with the user's key or sign-in, once a day and
// when one is saved), and the local model servers, those running on this computer:
// Ollama, LM Studio, llama.cpp, and any OpenAI-compatible one an imported providers.json
// names there. Nothing here goes anywhere but the provider itself or this computer.

// (What the panel and the background need of this computer's servers, the addresses and
// the rule for Ollama, is shared.mjs's: they load none of the rest.)
export { ORIGIN_RULE, THIS_COMPUTER, keepOriginRule, onThisComputer, originRule } from './shared.mjs';

/** The servers Spindle looks for on this computer, at their usual addresses. `id` is the
 * provider each becomes (`local` is the catalog's own llama.cpp one); `start` says how
 * to start it (a sentence without its end, for "then ..." to follow). */
export const SERVERS = [
  {
    id: 'ollama', name: 'Ollama', base: 'http://127.0.0.1:11434', kind: 'ollama',
    start: 'Open the Ollama app (or run `ollama serve`)',
    get: 'https://ollama.com/download',
  },
  {
    id: 'lmstudio', name: 'LM Studio', base: 'http://127.0.0.1:1234', kind: 'lmstudio',
    start: 'In LM Studio, open Developer and turn on Start server (or run `lms server start`)',
    get: 'https://lmstudio.ai',
  },
  {
    id: 'local', name: 'llama.cpp', base: 'http://127.0.0.1:8080', kind: 'openai',
    start: 'Start llama-server (`llama-server -m MODEL.gguf --jinja`, which listens on 127.0.0.1:8080)',
    get: 'https://github.com/ggml-org/llama.cpp',
  },
];

/** The fewest tokens of context Spindle works in: its instructions and tools alone are
 * about 6K tokens (measured: 20 tools, 20 KB), before the conversation and the answer. A
 * server giving a model less is warned about. */
export const MIN_CONTEXT = 16_384;

/** A model id the engine takes (as found.rs checks it). */
const VALID_ID = /^[A-Za-z0-9._:/+@-]{1,128}$/;
const LIMIT = 200;

const count = (value) => (Number.isSafeInteger(value) && value > 0 && value <= 100_000_000 ? value : undefined);
const flag = (value) => (typeof value === 'boolean' ? value : undefined);
/** `value` as a list (an answer in another shape lists nothing). */
const rows = (value) => (Array.isArray(value) ? value : []);

/** A model entry as the engine takes it (undefined facts left out). */
function model(id, facts = {}) {
  const entry = { id };
  for (const key of ['context_window', 'max_output_tokens']) if (count(facts[key]) !== undefined) entry[key] = facts[key];
  for (const key of ['image_input', 'tools', 'reasoning']) if (flag(facts[key]) !== undefined) entry[key] = facts[key];
  return entry;
}

/** Models OpenAI lists that a Spindle thread cannot use over Chat Completions: those
 * that do not chat (pictures, speech, embeddings, moderation, realtime audio,
 * search-only), those only its Responses API serves or that call no tools (pro, codex,
 * deep research, the ChatGPT snapshots, instruct), and retired families. */
const NOT_CHAT = /(^|-)(embedding|embed|tts|whisper|transcribe|dall-e|image|audio|realtime|moderation|search|sora|computer-use|pro|codex|deep-research|chat|instruct)(-|$)|^(babbage|davinci|text-|gpt-3\.5|gpt-4-|gpt-4$|chatgpt-)/i;
const DATED = /-(\d{4}-\d{2}-\d{2}|\d{8})$/;

/** The models a provider's own list names (`body` as it answered; `contract` its
 * request contract, `profile` its catalog entry), newest first, as the engine takes
 * them. A model the catalog knows is always among them, by the catalog's name (the
 * engine gives a default the list lacks up for the first listed): a dated copy
 * (Anthropic's `-20250929`) counts as the model the catalog knows without the date. */
export function readListing(body, { contract, profile } = {}) {
  const known = new Set([profile?.default_model, ...(profile?.models ?? [])].filter(Boolean).map((m) => m.toLowerCase()));
  const openai = contract !== 'chatgpt-responses' && /(^|\.)openai\.com$/.test(urlOf(profile?.base_url)?.hostname ?? '');
  /** The name a listed id goes by (null: left out). OpenAI lists what does not chat,
   * and a dated snapshot beside each model: left out unless the catalog names them. */
  const named = (id) => {
    if (known.has(id.toLowerCase())) return id;
    const undated = id.replace(DATED, '');
    if (undated !== id && known.has(undated.toLowerCase())) return undated;
    return openai && (undated !== id || NOT_CHAT.test(id)) ? null : id;
  };
  let listed;
  if (Array.isArray(body?.models) && body.models.some((m) => typeof m?.slug === 'string')) {
    // ChatGPT's form (the Codex backend's list, and the OpenAI API's asked with a Sign in
    // with ChatGPT token): what this account is offered, in its order.
    listed = body.models
      .filter((m) => typeof m?.slug === 'string' && (m.visibility ?? 'list') === 'list')
      .sort((a, b) => (a.priority ?? 1e9) - (b.priority ?? 1e9))
      .map((m) => model(m.slug, {
        context_window: m.context_window,
        image_input: Array.isArray(m.input_modalities) ? m.input_modalities.includes('image') : undefined,
      }));
  } else if (Array.isArray(body?.data ?? body)) {
    // (Some providers answer the list itself, without `data` around it.)
    const when = (m) => (Number.isFinite(m.created) ? m.created * 1000 : Date.parse(m.created_at ?? '') || 0);
    const taken = new Set();
    listed = (body.data ?? body)
      .filter((m) => typeof m?.id === 'string' && !(m.type && /embed/i.test(m.type)))
      .map((m, at) => ({ m, at, when: when(m), id: named(m.id) }))
      .filter(({ id }) => id)
      .sort((a, b) => b.when - a.when || a.at - b.at)
      // (A model and its dated copy are one.)
      .filter(({ id }) => !taken.has(id.toLowerCase()) && taken.add(id.toLowerCase()))
      .map(({ m, id }) => {
        const input = m.input_modalities ?? m.modalities?.input ?? m.modalities;
        return model(id, {
          context_window: m.context_window ?? m.context_length ?? m.max_input_tokens ?? m.max_context_length,
          max_output_tokens: m.max_output_tokens ?? m.max_tokens,
          image_input: m.supports_image_in ?? (Array.isArray(input) ? input.includes('image') : undefined),
          reasoning: m.supports_reasoning,
        });
      });
  } else {
    throw new Error('the model list is in no form Spindle reads');
  }
  // The newest, as many as the engine takes, with every model the catalog names (an
  // aggregator lists hundreds: the default must not fall off the end).
  const valid = listed.filter((row) => VALID_ID.test(row.id));
  const mine = (row) => known.has(row.id.toLowerCase());
  let room = LIMIT - valid.filter(mine).length;
  return valid.filter((row) => mine(row) || room-- > 0).slice(0, LIMIT);
}

/** `text` as a URL (null: not one). */
function urlOf(text) {
  try {
    return new URL(text);
  } catch {
    return null;
  }
}

/** GET (or POST `body`) `url` as JSON, given up after `ms`. */
async function json(fetchImpl, url, { body, ms = 3000 } = {}) {
  const response = await fetchImpl(url, {
    method: body ? 'POST' : 'GET',
    headers: body ? { 'content-type': 'application/json' } : {},
    ...(body && { body: JSON.stringify(body) }),
    credentials: 'omit', cache: 'no-store', redirect: 'error', signal: AbortSignal.timeout(ms),
  });
  if (!response.ok) throw Object.assign(new Error(`HTTP ${response.status}`), { status: response.status });
  try {
    return await response.json();
  } catch {
    // It answered (it runs), but not with JSON.
    throw Object.assign(new Error('not JSON'), { status: response.status });
  }
}

/** What `server` ({id, name, base, kind}) on this computer has now:
 * `{running, models: [model], warnings: [{text, model?, context?}], error}`: `context`
 * marks a warning of too little context (for `model`, or every model without one).
 * Not running: nothing answered. Running with an `error`: something answered but gave no
 * model list: it is not that server, or it refused Spindle (`refused`: one that would
 * refuse a message too). */
export async function lookAt(server, fetchImpl = fetch) {
  const base = server.base.replace(/\/+$/, '').replace(/\/v1$/, '');
  try {
    if (server.kind === 'ollama') return await ollama(base, fetchImpl);
    if (server.kind === 'lmstudio') return await lmStudio(base, fetchImpl);
    return await openaiCompatible(base, fetchImpl);
  } catch (error) {
    const status = error?.status;
    if (status === 403 || status === 401) {
      // Ollama refuses an extension's origin unless told otherwise (where the rule
      // taking it off Spindle's requests is not at work); another asks for a key.
      const why = server.kind === 'ollama' ? ': set OLLAMA_ORIGINS=chrome-extension://* for Ollama, then restart it'
        : status === 401 ? ': it asks for a key (a providers.json can name it as a provider that takes one)' : '';
      // (Ollama and LM Studio then refuse a message too; another server may only keep
      // its list to itself.)
      return { running: true, ...(server.kind !== 'openai' && { refused: true }), models: [], warnings: [], error: `${server.name} refused Spindle (HTTP ${status})${why}` };
    }
    return {
      running: Boolean(status),
      models: [],
      warnings: [],
      error: status ? `Something answers at ${urlOf(base)?.host ?? base}, but not as ${server.name} does (${status === 200 ? 'no JSON' : `HTTP ${status}`} for its model list)` : null,
    };
  }
}

/** What Ollama's `/api/show` says of a model, by its digest: it never changes for one,
 * so each model is asked about once while the engine runs, not at every look. */
const shownByDigest = new Map();

/** Ollama: its models (`/api/tags`, which also says it runs), what each can do
 * (`/api/show`: tools, pictures, thinking, the context it was trained for) and the
 * context of those loaded now (`/api/ps`). A model that cannot call tools is not offered:
 * Ollama refuses a request carrying tools for it, and every Spindle request does. One
 * that runs in Ollama's cloud (`remote_host`) is said to. */
async function ollama(base, fetchImpl) {
  const [tags, ps] = await Promise.all([
    json(fetchImpl, `${base}/api/tags`),
    json(fetchImpl, `${base}/api/ps`).catch(() => null),
  ]);
  const loaded = new Map(rows(ps?.models).filter((m) => typeof m?.name === 'string' && count(m.context_length)).map((m) => [m.name, m.context_length]));
  const listed = rows(tags?.models).filter((m) => typeof m?.name === 'string' && VALID_ID.test(m.name)).slice(0, 50);
  // Its GETs carry no Origin, its POSTs an extension's: refusing every model asked about
  // here (403; not one of its cloud, which it may refuse for its own reasons), it would
  // refuse a message too.
  let asked = 0;
  let refused = 0;
  const shown = await Promise.all(listed.map(async ({ name, digest, remote_host: remote }) => {
    if (digest && shownByDigest.has(digest)) return shownByDigest.get(digest);
    if (!remote) asked += 1;
    const show = await json(fetchImpl, `${base}/api/show`, { body: { model: name } }).catch((error) => {
      if (!remote && error?.status === 403) refused += 1;
      return null;
    });
    if (!show) return null;
    const info = show.model_info ?? {};
    const facts = {
      caps: Array.isArray(show.capabilities) ? show.capabilities : null,
      trained: count(info[`${info['general.architecture']}.context_length`]),
    };
    if (digest) shownByDigest.set(digest, facts);
    return facts;
  }));
  if (asked && refused === asked) throw Object.assign(new Error('refused'), { status: 403 });
  const models = [];
  const warnings = [];
  const toolless = [];
  const cloud = [];
  listed.forEach(({ name, remote_host: remote }, at) => {
    const { caps = null, trained } = shown[at] ?? {};
    // An embedding model answers no chat.
    if (caps && !caps.includes('completion')) return;
    if (caps && !caps.includes('tools')) {
      toolless.push(name);
      return;
    }
    if (remote) cloud.push(name);
    const now = loaded.get(name);
    models.push(model(name, {
      // What it runs with when loaded; else what it was trained for: all of it in
      // Ollama's cloud, at most 32K here (Ollama gives a model 4K, 32K or 256K by the
      // machine's memory unless told otherwise).
      context_window: now ?? (remote ? trained : trained && Math.min(trained, 32_768)),
      tools: caps ? true : undefined,
      image_input: caps ? caps.includes('vision') : undefined,
      reasoning: caps ? caps.includes('thinking') : undefined,
    }));
    if (now && now < MIN_CONTEXT) {
      warnings.push({ model: name, context: true, text: `${name} runs with ${now.toLocaleString('en-US')} tokens of context, too few for Spindle: set Context length to 32K or more in Ollama's settings (or OLLAMA_CONTEXT_LENGTH=32768), then restart Ollama.` });
    }
  });
  if (toolless.length) {
    warnings.push({ text: `Not offered: ${toolless.join(', ')}. ${toolless.length === 1 ? 'It cannot' : 'They cannot'} call tools, and Spindle's threads always use them.` });
  }
  if (cloud.length) {
    warnings.push({ text: `${cloud.join(', ')}: ${cloud.length === 1 ? 'it runs' : 'they run'} in Ollama's cloud, so what a thread on ${cloud.length === 1 ? 'it' : 'them'} sends leaves this computer.` });
  }
  return { running: true, models, warnings, error: null };
}

/** LM Studio: its REST API says each model's kind, whether it is loaded and its context;
 * an older one answers only the OpenAI-compatible list. */
async function lmStudio(base, fetchImpl) {
  let rest;
  try {
    rest = await json(fetchImpl, `${base}/api/v0/models`);
  } catch (error) {
    if (error?.status) return openaiCompatible(base, fetchImpl);
    throw error;
  }
  const models = [];
  const warnings = [];
  for (const m of rows(rest?.data)) {
    if (typeof m?.id !== 'string' || !VALID_ID.test(m.id) || /embed/i.test(m.type ?? '')) continue;
    const now = count(m.loaded_context_length);
    models.push(model(m.id, {
      context_window: now ?? count(m.max_context_length),
      image_input: m.type === 'vlm' ? true : undefined,
      tools: Array.isArray(m.capabilities) ? m.capabilities.includes('tool_use') : undefined,
    }));
    if (now && now < MIN_CONTEXT) warnings.push({ model: m.id, context: true, text: `${m.id} is loaded with ${now.toLocaleString('en-US')} tokens of context, too few for Spindle: load it with 32K or more (Context Length in LM Studio).` });
  }
  return { running: true, models: models.slice(0, LIMIT), warnings, error: null };
}

/** An OpenAI-compatible server (llama.cpp's llama-server, vLLM, ...): `/v1/models`, and
 * llama.cpp's `/props` for the context it runs with. */
async function openaiCompatible(base, fetchImpl) {
  const [listed, props] = await Promise.all([
    json(fetchImpl, `${base}/v1/models`),
    json(fetchImpl, `${base}/props`, { ms: 1500 }).catch(() => null),
  ]);
  const runtime = count(props?.default_generation_settings?.n_ctx);
  const warnings = [];
  const models = rows(listed?.data ?? listed)
    .filter((m) => typeof m?.id === 'string' && VALID_ID.test(m.id))
    .slice(0, LIMIT)
    .map((m) => model(m.id, { context_window: runtime ?? count(m.meta?.n_ctx_train) ?? count(m.max_model_len) }));
  if (runtime && runtime < MIN_CONTEXT) warnings.push({ context: true, text: `The server runs with ${runtime.toLocaleString('en-US')} tokens of context, too few for Spindle: start it with -c 32768 or more.` });
  return { running: true, models, warnings, error: null };
}

/** What to tell when a model server on this computer (one of `servers`) does not answer
 * a request; null for any other address. */
export function notRunning(url, servers = SERVERS) {
  const at = urlOf(url);
  const known = at && servers.find((server) => urlOf(server.base)?.origin === at.origin);
  if (!known) return null;
  return `${known.name} is not running on this computer (nothing answers at ${at.host}). ${known.start ?? 'Start it'}, then send again.`;
}
