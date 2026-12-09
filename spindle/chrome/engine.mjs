// The engine's document. Chrome keeps it open while panels come and go; its worker
// runs every thread. This page only starts the worker and carries page tool calls to
// the background (a worker has no chrome.runtime).
const worker = new Worker(new URL('engine-worker.mjs', import.meta.url), { type: 'module' });

// The package's wasm is fetched and compiled here while the worker's own modules load
// (the worker could begin only once they all had): it takes the compiled module, or
// compiles it itself when there is none to give (null).
const compiled = fetch(new URL('web/spindle_embed_bg.wasm', import.meta.url))
  .then((response) => (response.ok ? response.arrayBuffer() : Promise.reject(new Error(`HTTP ${response.status}`))))
  .then((bytes) => WebAssembly.compile(bytes))
  .catch(() => null);
const give = (module) => {
  try {
    worker.postMessage({ type: 'wasm', module });
  } catch {
    worker.postMessage({ type: 'wasm', module: null });
  }
};
// Given as soon as it is there, so the worker finds it waiting once its modules have
// loaded, and again when the worker asks (`wasm_wanted`, below): a message posted before
// a worker listens is kept for it only while none of its modules awaits at top level.
compiled.then(give);

// (Beside the worker, not before it: only a page tool's lost answer needs these.)
const tools = import('./page-tools.mjs');

worker.onmessage = async ({ data }) => {
  if (data?.type === 'wasm_wanted') {
    give(await compiled);
    return;
  }
  if (data?.type === 'page_tool_cancel') {
    chrome.runtime.sendMessage({ type: data.type, call: data.call }).catch(() => {});
    return;
  }
  if (data?.type === 'tabs_done') {
    chrome.runtime.sendMessage({ type: data.type, thread: data.thread, tasks: data.tasks }).catch(() => {});
    return;
  }
  // (A turn began: the service worker's minute's look for a stopped engine follows it.)
  if (data?.type === 'carry_on') {
    chrome.runtime.sendMessage({ type: data.type }).catch(() => {});
    return;
  }
  if (data?.type === 'cycle') {
    chrome.runtime.sendMessage({ type: data.type, thread: data.thread, path: data.path }).catch(() => {});
    return;
  }
  if (data?.type !== 'page_tool') return;
  let answer;
  try {
    answer = await chrome.runtime.sendMessage({ type: 'page_tool', call: data.call, name: data.name, input: data.input, allowed: data.allowed, thread: data.thread, task: data.task, path: data.path });
  } catch (error) {
    const { BROWSER, uncertain } = await tools;
    answer = uncertain(data.name, `${BROWSER}'s answer to the page tool was lost: ${error.message}`);
  }
  if (!answer) {
    const { BROWSER, uncertain } = await tools;
    answer = uncertain(data.name, `${BROWSER} gave no answer`);
  }
  worker.postMessage({ type: 'page_tool_answer', call: data.call, answer });
};
worker.onerror = (event) => {
  // The panel learns of it over the channel (no answer, or the worker's own report).
  console.error('Spindle engine worker failed:', event.message);
};
