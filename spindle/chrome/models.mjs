// Models found live, for the engine to add to its catalog (`client.setFound`): what each
// provider's own model list names (asked with the user's key or sign-in, once a day and
// when one is saved), and the local model servers, those running on this computer:
// Ollama, LM Studio, llama.cpp, and any OpenAI-compatible one an imported providers.json
// names there. Nothing here goes anywhere but the provider itself or this computer.

// (What the panel and the background need of this computer's servers, the addresses and
// the rule for Ollama, is shared.mjs's: they load none of the rest.)
import { sameServer } from './shared.mjs';
export { ORIGIN_RULE, THIS_COMPUTER, hasModel, keepOriginRule, onThisComputer, originRule } from './shared.mjs';
export { sameServer };

/** The servers Spindle looks for on this computer, at their usual addresses. `id` is the
 * provider each becomes (`local` is the catalog's own llama.cpp one); `start` says how
 * to start it (a sentence without its end, for "then ..." to follow); `key` which key it
 * takes, where it asks for one (none does unless it is set up to). */
export const SERVERS = [
  {
    id: 'ollama', name: 'Ollama', base: 'http://127.0.0.1:11434', kind: 'ollama',
    start: 'Open the Ollama app (or run `ollama serve`)',
    get: 'https://ollama.com/download',
    key: 'Ollama itself takes none, so it is the key of what stands in front of it (a proxy)',
  },
  {
    id: 'lmstudio', name: 'LM Studio', base: 'http://127.0.0.1:1234', kind: 'lmstudio',
    start: 'In LM Studio, open Developer and turn on Start server (or run `lms server start`)',
    get: 'https://lmstudio.ai',
    key: 'an API token made in LM Studio (Developer, Server Settings, Manage Tokens)',
  },
  {
    id: 'local', name: 'llama.cpp', base: 'http://127.0.0.1:8080', kind: 'openai',
    start: 'Start llama-server (`llama-server -m MODEL.gguf --jinja`, which listens on 127.0.0.1:8080)',
    get: 'https://github.com/ggml-org/llama.cpp',
    key: 'the one llama-server was started with (`--api-key` or `--api-key-file`)',
  },
];

/** The fewest tokens of context Spindle works in: its instructions and tools alone are
 * about 6K tokens (measured: 20 tools, 20 KB), before the conversation and the answer. A
 * model a thread would run with less is warned about (`thinContext`). */
export const MIN_CONTEXT = 16_384;

/** The warning for a model a thread would run with `tokens` of context, under
 * `MIN_CONTEXT` (null otherwise): `name` on `server` (one of SERVERS' ids; with no name,
 * its server's every model), as `how` says the count is known: `runs` (what the server
 * runs it with now), `ran` (what it ran with when last loaded) or `most` (the most it
 * takes: trained for, or its server's limit, as no setting raises). */
export function thinContext(server, name, tokens, how) {
  if (!(tokens < MIN_CONTEXT)) return null;
  const count = `${tokens.toLocaleString('en-US')} tokens of context`;
  const few = 'too few for Spindle, which needs 16K at the least (32K or more works well)';
  const who = name ?? 'The server';
  if (how === 'most') return { ...(name && { model: name }), context: true, text: `${who} takes at most ${count}, ${few}: pick a model made for more.` };
  const said = how === 'ran' ? `ran with ${count} when it was last loaded` : name && server === 'lmstudio' ? `is loaded with ${count}` : `runs with ${count}`;
  const fix = {
    ollama: "set Context length to 32K or more in Ollama's settings (or OLLAMA_CONTEXT_LENGTH=32768), then restart Ollama",
    lmstudio: 'load it with 32K or more (Context Length in LM Studio)',
  }[server] ?? 'start it with -c 32768 or more';
  return { ...(name && { model: name }), context: true, text: `${who} ${said}, ${few}: ${fix}.` };
}

/** A server's look (`seen`, from `lookAt`) with each model it lists that is not loaded
 * now taken to run with the context it ran with when last loaded (`ran`, by model id),
 * not a guess of 32K: Ollama lets an idle model go and loads it again as it ran. Such a
 * model's context warning says so (in place of one by what it takes at most). */
export function asItRan(server, seen, ran) {
  const models = seen.models.map((m) => (seen.ran?.[m.id] === undefined && ran[m.id] ? { ...m, context_window: ran[m.id] } : m));
  const warnings = [...seen.warnings];
  for (const m of seen.models) {
    if (seen.ran?.[m.id] !== undefined || !ran[m.id]) continue;
    const said = warnings.findIndex((warning) => warning.context && warning.model === m.id);
    if (said >= 0) warnings.splice(said, 1);
    const thin = thinContext(server, m.id, ran[m.id], 'ran');
    if (thin) warnings.push(thin);
  }
  return { models, warnings };
}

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
  if (facts.effort_levels?.length) entry.effort_levels = facts.effort_levels;
  return entry;
}

/** The efforts a model may take, lowest first. */
const EFFORTS = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max'];

/** The efforts the model llama-server runs takes, as its chat template has them (`caps`,
 * from `/props`; none where it says nothing of them: before October 2026, or a template
 * without efforts). It lists those that differ, the highest of any that are the same to it,
 * and those it refuses: one neither listed nor refused, below a listed one, may be the same
 * as that one, and is asked for by its own name. */
export function templateEfforts(caps) {
  const listed = rows(caps?.reasoning_effort_levels);
  const refused = Array.isArray(caps?.reasoning_effort_rejected) ? caps.reasoning_effort_rejected : EFFORTS;
  const highest = EFFORTS.findLastIndex((level) => listed.includes(level));
  return EFFORTS.filter((level, at) => listed.includes(level) || (at < highest && !refused.includes(level)));
}

/** `list` (a provider's own list) with the efforts its server on this computer was seen to
 * take for each model (`seen`, the models of a look at it). */
export function withEfforts(list, seen) {
  const efforts = new Map(rows(seen).filter((m) => m.effort_levels).map((m) => [m.id, m.effort_levels]));
  return efforts.size ? list.map((m) => (efforts.has(m.id) ? { ...m, effort_levels: efforts.get(m.id) } : m)) : list;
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

/** What to tell of a `server` that answered 401: which key it takes, that the one `sent`
 * is not it, or that the one saved cannot be read now (`locked`). */
export function keyAsked(server, { sent = false, locked = false } = {}) {
  if (locked) return `${server.name} asks for its key, and Spindle's keys are locked: unlock them.`;
  const which = server.key ?? 'the one it was set up with';
  return sent ? `${server.name} refused the key saved for it: change it. The key is ${which}.` : `${server.name} asks for a key: ${which}.`;
}

/** What `server` ({id, name, base, kind}) on this computer has now, asked with the `key`
 * saved for it, if any (`locked`: one is, and cannot be read now):
 * `{running, models: [model], warnings: [{text, model?, context?}], error, ran?, names?}`:
 * `context` marks a warning of too little context (for `model`, or every model without
 * one); `ran` (Ollama) the context each model loaded now runs with, by name; `names`
 * (llama.cpp, Ollama) every name its models go by, where it listed them all.
 * Not running: nothing answered (`slow`: not in time, though something may listen there).
 * Running with an `error`: something answered but gave no model list, or would take no
 * message (`refused`): it is not that server, or it refused Spindle, for want of the right
 * key where it `asks` for one. */
export async function lookAt(server, fetchImpl = fetch, { key = null, locked = false } = {}) {
  const base = server.base.replace(/\/+$/, '').replace(/\/v1$/, '');
  const asking = key === null ? fetchImpl : (url, init) => fetchImpl(url, { ...init, headers: { ...init.headers, authorization: `Bearer ${key}` } });
  // (A server Spindle knows takes no message then either; one of the user's own may only
  // keep its list to itself.)
  const asked = () => ({ ...(server.key && { refused: true }), asks: true, error: keyAsked(server, { sent: key !== null, locked }) });
  try {
    if (server.kind === 'ollama') return await ollama(base, asking);
    if (server.kind === 'lmstudio') return await lmStudio(base, asking);
    const { guarded, ...seen } = await openaiCompatible(base, asking);
    return guarded ? { ...seen, ...asked() } : seen;
  } catch (error) {
    const status = error?.status;
    if (status === 401) return { running: true, models: [], warnings: [], ...asked() };
    if (status === 403) {
      // Ollama refuses an extension's origin unless told otherwise (where the rule
      // taking it off Spindle's requests is not at work).
      const why = server.kind === 'ollama' ? ': set OLLAMA_ORIGINS=chrome-extension://* for Ollama, then restart it' : '';
      // (Ollama and LM Studio then refuse a message too; another server may only keep
      // its list to itself.)
      return { running: true, ...(server.kind !== 'openai' && { refused: true }), models: [], warnings: [], error: `${server.name} refused Spindle (HTTP ${status})${why}` };
    }
    // llama-server answers so to everything until its model is loaded (a minute or more
    // for a large one).
    if (status === 503 && server.kind === 'openai') {
      return { running: true, models: [], warnings: [], error: `${server.name} is not ready (HTTP 503): it may still be loading its model. Look again in a moment.` };
    }
    return {
      running: Boolean(status),
      ...(error?.name === 'TimeoutError' && { slow: true }),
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
  const all = rows(tags?.models).filter((m) => typeof m?.name === 'string' && VALID_ID.test(m.name));
  const listed = all.slice(0, 50);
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
    // On the window the thread would use: one not loaded now is warned about by what it
    // takes at most (the worker warns of one that ran with too little, `ran`).
    const thin = now ? thinContext('ollama', name, now, 'runs') : thinContext('ollama', name, trained, 'most');
    if (thin) warnings.push(thin);
  });
  if (toolless.length) {
    warnings.push({ text: `Not offered: ${toolless.join(', ')}. ${toolless.length === 1 ? 'It cannot' : 'They cannot'} call tools, and Spindle's threads always use them.` });
  }
  if (cloud.length) {
    warnings.push({ text: `${cloud.join(', ')}: ${cloud.length === 1 ? 'it runs' : 'they run'} in Ollama's cloud, so what a thread on ${cloud.length === 1 ? 'it' : 'them'} sends leaves this computer.` });
  }
  // Every model it has for a thread: the ones past those asked about here too (a thread may
  // be on one, its name typed in).
  const names = [...models.map((m) => m.id), ...all.slice(listed.length).map((m) => m.name)];
  return { running: true, models, warnings, error: null, ...(names.length && { names }), ...(loaded.size && { ran: Object.fromEntries(loaded) }) };
}

/** LM Studio: its REST API says each model's kind, whether it is loaded and its context;
 * an older one answers only the OpenAI-compatible list. */
async function lmStudio(base, fetchImpl) {
  let rest;
  try {
    rest = await json(fetchImpl, `${base}/api/v0/models`);
  } catch (error) {
    if (error?.status && error.status !== 401) {
      const { guarded, ...seen } = await openaiCompatible(base, fetchImpl, 'lmstudio');
      return seen;
    }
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
    const thin = now ? thinContext('lmstudio', m.id, now, 'runs') : thinContext('lmstudio', m.id, count(m.max_context_length), 'most');
    if (thin) warnings.push(thin);
  }
  return { running: true, models: models.slice(0, LIMIT), warnings, error: null };
}

/** An OpenAI-compatible server (llama.cpp's llama-server, vLLM, ...): `/v1/models`, and
 * llama.cpp's `/props` for the context it runs with and the efforts its model takes. `guarded`: it lists its models to
 * anyone, but asks for a key for the rest (llama-server until August 2026). */
async function openaiCompatible(base, fetchImpl, server = 'local') {
  let guarded = false;
  const [listed, props] = await Promise.all([
    json(fetchImpl, `${base}/v1/models`),
    json(fetchImpl, `${base}/props`, { ms: 1500 }).catch((error) => {
      guarded = error?.status === 401;
      return null;
    }),
  ]);
  const runtime = count(props?.default_generation_settings?.n_ctx);
  const warnings = [];
  const found = rows(listed?.data ?? listed)
    .filter((m) => typeof m?.id === 'string' && VALID_ID.test(m.id))
    .slice(0, LIMIT);
  const models = found.map((m) => model(m.id, {
    context_window: runtime ?? count(m.meta?.n_ctx_train) ?? count(m.max_model_len),
    // (`/props` is of the one model it runs.)
    effort_levels: found.length === 1 ? templateEfforts(props?.chat_template_caps) : undefined,
  }));
  // What it runs with, said for the server; without `/props`, each model's: the most it
  // was trained for, else what the server runs it with (`max_model_len`).
  const thin = runtime
    ? [thinContext(server, null, runtime, 'runs')]
    : found.map((m) => (count(m.meta?.n_ctx_train)
      ? thinContext(server, m.id, count(m.meta.n_ctx_train), 'most')
      : thinContext(server, m.id, count(m.max_model_len), 'runs')));
  warnings.push(...thin.filter(Boolean));
  // (llama-server answers as the model it runs whatever name it is asked by: the names
  // that are that model's are told, so no thread goes on under another's.)
  const names = found.length && found.every((m) => m.owned_by === 'llamacpp')
    ? [...new Set(found.flatMap((m) => [m.id, ...rows(m.aliases).filter((name) => typeof name === 'string')]))] : null;
  return { running: true, models, warnings, error: null, ...(names && { names }), ...(guarded && { guarded }) };
}

/** What to tell when a model server on this computer (one of `servers`) does not answer
 * a request, and what to do once it does (`then`); null for any other address. */
export function notRunning(url, servers = SERVERS, then = 'send again') {
  const at = urlOf(url);
  const known = at && servers.find((server) => sameServer(server.base, at));
  if (!known) return null;
  return `${known.name} is not running on this computer (nothing answers at ${at.host}). ${known.start ?? 'Start it'}, then ${then}.`;
}
