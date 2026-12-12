// The panel through a long agent run, in real Chrome against a scripted provider: one
// turn of 34 steps (browser steps, files written and edited, commands in the browser
// Linux; some failing, one failing and done again), a message sent while it runs, a
// report written as a page and an answer with a table. Run once in each theme (Paper,
// Light (plain), Dim, Dark, Auto in a light and in a dark system), it checks what the
// panel shows of it:
//
//   - steps in groups: the running turn's group open, its running step spinning and
//     timed; every group shut once the turn ends, its summary counting steps, failures
//     and retries (a failure done again later shows "failed → retried ✓"), its time
//     never more than the turn ran;
//   - steps in plain words in their tense ("Running build_report.py", "Ran …"), browser
//     steps with the page's icon and name, the full command (with a copy button) inside;
//   - the message sent while it ran as a bubble of its own; a panel grown shorter kept at
//     the running turn's end; "Latest" while scrolled up;
//     Send as Stop while the turn runs; a copy button on the answer; short table cells
//     on one line; the composer's chip without the provider;
//   - the workspace: folders shut until opened (saying what is new in them), new/edited
//     badges, scratch files hidden until asked for, and
//     its own page in the panel, a file open there with its preview, back and forth;
//   - small labels (SPINDLE, timestamps, the groups' times) at WCAG AA contrast;
//   - nothing on the panel's console.
//
// Screenshots (each theme, 380 and 620 px wide; mid-run and after) go to SHOTS_DIR.
//
//   SPINDLE_BROWSER=/path/to/chrome node chrome/tests/panel_long_run.mjs DIST [SHOTS_DIR]
//
// DIST is chrome/build.sh's output (with SPINDLE_WASM_LINUX the commands run in the wasm
// Linux, in seconds; without it on v86, which boots first).
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { launch, open } from './cdp.mjs';

const [distArg, shotsArg] = process.argv.slice(2);
const browserBinary = process.env.SPINDLE_BROWSER;
if (!distArg || !browserBinary) throw new Error('usage: SPINDLE_BROWSER=... node chrome/tests/panel_long_run.mjs DIST [SHOTS_DIR]');
const work = fs.mkdtempSync(join(tmpdir(), 'spindle-long-'));
let browser = null;
process.on('exit', () => {
  browser?.child.kill('SIGKILL');
  fs.rmSync(work, { recursive: true, force: true });
});
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(130));
const shots = resolve(shotsArg ?? join(work, 'shots'));
fs.mkdirSync(shots, { recursive: true });
const key = `sk-scripted-${randomBytes(8).toString('hex')}`;

// ---- The page the thread reads and the scripted provider.

const replies = [];
let seen = 0;
/** The body of the newest request to the provider. */
let lastAsked = '';
const server = http.createServer(async (request, response) => {
  if (request.method === 'GET' && request.url === '/page.html') {
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    response.end('<!doctype html><title>Field notes</title><h1>Field notes</h1><label>Search <input id="q"></label> <button>Go</button><p>Tickers: NVDA, TSM, ASML.</p>');
    return;
  }
  if (request.method === 'POST' && request.url === '/v1/chat/completions') {
    const parts = [];
    for await (const part of request) parts.push(part);
    seen += 1;
    lastAsked = Buffer.concat(parts).toString();
    let reply = replies.shift() ?? { content: '(script ended)' };
    if (reply.after) {
      await reply.after;
      reply = reply.then;
    }
    // A step acting on a part of the page: its ref from what page_elements gave back.
    if (reply.needs === 'refs') {
      const told = JSON.stringify(JSON.parse(Buffer.concat(parts).toString()).messages ?? []);
      reply = reply.make({ search: /textbox \\"Search\\"[^\]]*\[(\w+)\]/.exec(told)?.[1] ?? 'x1', go: /button \\"Go\\"[^\]]*\[(\w+)\]/.exec(told)?.[1] ?? 'x2' });
    }
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    response.end(sse(reply));
    return;
  }
  response.writeHead(404).end();
});
const port = await new Promise((done) => server.listen(0, '127.0.0.1', () => done(server.address().port)));
const pageUrl = `http://127.0.0.1:${port}/page.html`;

function sse(reply) {
  const deltas = [
    // Reasoning first, as a local server streams it (kept only by a thread that shows thinking).
    ...(reply.thought ? [{ reasoning_content: reply.thought }] : []),
    ...(reply.content != null ? [{ content: reply.content }] : []),
    ...(reply.call ? [{ tool_calls: [{ index: 0, id: `call_${seen}`, type: 'function', function: { name: reply.call[0], arguments: JSON.stringify(reply.call[1]) } }] }] : []),
  ];
  const chunks = [
    ...deltas.map((delta) => ({ id: 'c', object: 'chat.completion.chunk', choices: [{ index: 0, delta, finish_reason: null }] })),
    { id: 'c', object: 'chat.completion.chunk', choices: [{ index: 0, delta: {}, finish_reason: reply.call ? 'tool_calls' : 'stop' }] },
    // (What the provider counted: little, unless the reply says its own.)
    { id: 'c', object: 'chat.completion.chunk', choices: [], usage: reply.usage ?? { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 } },
  ];
  return `${chunks.map((chunk) => `data: ${JSON.stringify(chunk)}\n\n`).join('')}data: [DONE]\n\n`;
}
const call = (name, input, content) => ({ call: [name, input], ...(content ? { content } : {}) });

const catalogFile = join(work, 'providers.json');
fs.writeFileSync(catalogFile, JSON.stringify({
  version: 4, active_provider: 'scripted', providers: [{
    id: 'scripted', display_name: 'Scripted', api_provider: 'openai', request_contract: 'openai-chat-completions',
    base_url: `http://127.0.0.1:${port}/v1`, default_model: 'deepseek-flash', models: ['deepseek-flash'], requires_api_key: true,
    model_specs: { 'deepseek-flash': { context_window: 400000, max_output_tokens: 4096 } },
  }],
}));

// The extension, Chrome's access to sites given up front (a prompt cannot be clicked
// headless; the Pages switches are clicked as the user does).
const dist = join(work, 'extension');
fs.cpSync(resolve(distArg), dist, { recursive: true });
const manifest = JSON.parse(fs.readFileSync(join(dist, 'manifest.json'), 'utf8'));
fs.writeFileSync(join(dist, 'manifest.json'), JSON.stringify({ ...manifest, host_permissions: manifest.optional_host_permissions }, null, 2));

// ---- The run a thread makes.

const REPORT = `<!doctype html><html><head><meta charset="utf-8"><title>Chip report</title>
<style>body{font:15px/1.5 system-ui;margin:24px;color:#222}table{border-collapse:collapse}td,th{border:1px solid #ccc;padding:4px 8px}</style></head>
<body><h1>Chip report</h1><p>Three tickers, from the page and the data.</p>
<table><tr><th>Ticker</th><th>Close</th><th>Change</th></tr><tr><td>NVDA</td><td>131.20</td><td>+2.4%</td></tr><tr><td>TSM</td><td>188.05</td><td>-0.7%</td></tr><tr><td>ASML</td><td>702.10</td><td>+1.1%</td></tr></table></body></html>`;
const SCRIPT = "import csv\nrows = list(csv.DictReader(open('data/table.csv')))\nprint(len(rows), 'rows;', ', '.join(row['ticker'] for row in rows))\n";
const ANSWER = `Done. The report is in **report.html** (open it from the workspace), built from the page and \`data/table.csv\`.

| Ticker | Handle | Close | Change | Note |
| --- | --- | --- | --- | --- |
| NVDA | @nvidia | 131.20 | +2.4% | Led the group on data-center demand, again this week |
| TSM | @tsmc | 188.05 | -0.7% | Flat after the monthly sales figures |
| ASML | @asml | 702.10 | +1.1% | Orders recovered |

One step failed and was done again (the script ran before it existed); \`exit 3\` failed on purpose.`;

/** The turn's replies: 34 steps in three runs, the reply after `held` waiting for
 * `gate` (the panel is looked at mid-run), and a `sleep` step to see one running. */
function script(tab, gate) {
  return [
    call('list_tabs', {}, 'Looking at your tabs first.'),
    call('read_page', { tab }),
    call('page_elements', { tab }),
    { needs: 'refs', make: (refs) => call('type', { tab, ref: refs.search, text: 'chips' }) },
    { needs: 'refs', make: (refs) => call('click', { tab, ref: refs.go }) },
    call('read_page', { tab: 999999 }),
    call('navigate', { url: 'https://www.example.com/markets/chips', new_tab: false, tab: 999999 }),
    call('page_html', { tab }),
    { content: 'Now the data, in the workspace.', call: ['bash', { command: 'ls -la' }] },
    call('read_file', { path: 'missing.txt' }),
    call('bash', { command: 'python3 build_report.py' }),
    call('write_file', { path: 'data/table.csv', content: 'ticker,close,change\nNVDA,131.20,2.4\nTSM,188.05,-0.7\nASML,702.10,1.1\n' }),
    call('write_file', { path: 'build_report.py', content: SCRIPT }),
    call('bash', { command: 'python3 build_report.py' }),
    call('bash', { command: 'cat data/table.csv | head -3' }),
    call('edit_file', { path: 'build_report.py', old_string: "'rows;'", new_string: "'rows:'" }),
    call('bash', { command: 'python3 build_report.py && wc -l data/table.csv' }),
    call('bash', { command: 'grep -c , data/table.csv' }),
    call('write_file', { path: 'notes.txt', content: 'NVDA leads; TSM flat; ASML recovering.\n' }),
    call('write_file', { path: 'tests/test_report.py', content: "assert open('data/table.csv').read().count('\\n') == 4\nprint('ok')\n" }),
    call('bash', { command: 'python3 tests/test_report.py' }),
    { after: gate, then: call('bash', { command: 'sleep 4; echo slept' }) },
    call('bash', { command: 'mkdir -p out && echo ready > out/status.txt' }),
    call('bash', { command: 'uname -m' }),
    call('bash', { command: 'exit 3' }),
    { content: 'Writing the report.', call: ['write_file', { path: 'report.html', content: REPORT }] },
    call('read_file', { path: 'report.html' }),
    call('bash', { command: 'python3 -c "print(sum(range(10)))"' }),
    call('bash', { command: 'find . -name "*.csv"' }),
    call('write_file', { path: 'summary.md', content: '# Summary\n\n| Ticker | Close |\n| --- | --- |\n| NVDA | 131.20 |\n| TSM | 188.05 |\n' }),
    call('bash', { command: 'ls out data' }),
    call('bash', { command: 'cat out/status.txt' }),
    call('bash', { command: 'du -sh .' }),
    call('bash', { command: 'echo finished >> notes.txt' }),
    { content: ANSWER },
  ];
}

// ---- Driving Chrome.

const results = [];
function check(name, run) {
  try {
    run();
    results.push([name, true]);
    console.log(`ok   ${name}`);
  } catch (error) {
    results.push([name, false]);
    console.log(`FAIL ${name}\n     ${error.message.split('\n').join('\n     ')}`);
  }
}
const panelSaid = [];
/** Where the run is (said as it goes, for a run that stalls). */
const say = (text) => console.log(`...  ${text}`);

say('Chrome');
browser = await launch(browserBinary, { profile: join(work, 'profile'), downloads: join(work, 'downloads') });
const extensionId = (await browser.send('Extensions.loadUnpacked', { path: dist })).id;
const page = await open(browser, pageUrl, { newWindow: true });
await page.until(`document.title === 'Field notes'`);
const panel = await open(browser, `chrome-extension://${extensionId}/panel.html`, { newWindow: true });
browser.on(({ method, params, sessionId }) => {
  if (sessionId !== panel.sessionId) return;
  if (method === 'Runtime.consoleAPICalled' && ['error', 'warning'].includes(params.type)) panelSaid.push(`${params.type}: ${params.args.map((arg) => arg.value ?? arg.description ?? '').join(' ')}`);
  else if (method === 'Runtime.exceptionThrown') panelSaid.push(`exception: ${params.exceptionDetails.exception?.description ?? params.exceptionDetails.text}`);
});
const send = (method, params = {}) => browser.send(method, params, panel.sessionId);
await panel.size(420, 900);
await panel.until('globalThis.spindlePanel?.engine', { timeout: 60_000, what: 'the engine' });

// A first run: no provider is set up, so the welcome text offers the ways to give Spindle
// a model, each the one Settings has (a sign-in where the catalog has one, a model on
// this computer, a key), and no starters yet.
const firstRun = await panel.until(`(() => { const start = document.querySelector('#start'); return start && !start.hidden ? { ways: [...start.querySelectorAll('button')].filter((button) => !button.hidden).map((button) => button.id), signin: document.querySelector('#start-signin-label').textContent, starters: !document.querySelector('#starters').hidden } : null; })()`, { what: 'the first run\'s ways in' });
await panel.screenshot(join(shots, 'first-run.png'));
await panel.click('#start-restore');
await panel.until(`document.querySelector('#settings-dialog').open && document.querySelector('[data-fold="storage"]').open && document.activeElement.id === 'backup-passphrase'`, { what: 'the first-run shortcut to Storage' });
const restoreWay = await panel.eval(`document.querySelector('#backup-restore').offsetParent && document.querySelector('#backup-restore').textContent`);
check('a new install can reach Restore before setting up a provider', () => assert.equal(restoreWay, 'Restore…'));
await panel.click('#settings-dialog [data-close]');
await panel.click('#start-key');
const keyWay = await panel.until(`document.querySelector('#settings-dialog').open ? { note: document.querySelector('#settings-note').textContent, providers: document.querySelector('[data-fold="providers"]').open } : null`, { what: 'Settings from the first run' });
await panel.click('#settings-dialog [data-close]');

// The provider, its key, page reading and actions, as the user sets them.
say('the panel is up; the provider');
await panel.files('#catalog-file', [catalogFile]);
await panel.until(`spindlePanel.engine.catalog.providers.some((p) => p.id === 'scripted') && spindlePanel.engine.catalogSaved`, { what: 'the catalog' });
await panel.eval(`document.querySelector('#settings-dialog').open || document.querySelector('#settings').click()`);
const row = '.provider[data-provider="scripted"]';
await panel.click(`${row} .provider-actions button`);
await panel.type(`${row} input`, key);
await panel.click(`${row} button.primary`);
await panel.until(`document.querySelector('${row} .provider-state')?.textContent === 'key saved'`, { what: 'the key' });
await panel.eval(`document.querySelector('[data-fold="pages"]').open = true`);
await panel.click('#page-reading');
await panel.until(`document.querySelector('#page-reading').getAttribute('aria-checked') === 'true'`, { what: 'page reading on' });
await panel.click('#page-actions');
await panel.until(`document.querySelector('#page-actions').getAttribute('aria-checked') === 'true'`, { what: 'page actions on' });
await panel.click('#settings-dialog [data-close]');
await panel.click('#model-chip');
await panel.click('#model-provider .picker-field');
await panel.click('#model-provider [role="option"][data-value="scripted"]');
await panel.click('#model-apply');

// Set up: the ways in give place to things to try, each put in the box to change or send.
const starters = await panel.until(`(() => { const box = document.querySelector('#starters'); return !box.hidden && document.querySelector('#start').hidden ? [...box.querySelectorAll('.starter')].map((button) => button.textContent) : null; })()`, { what: 'the starters once a provider is set up' });
await panel.click('#starters .starter');
const started = await panel.eval(`({ box: document.querySelector('#prompt').value, focused: document.activeElement?.id })`);
await panel.screenshot(join(shots, 'first-run-starters.png'));
await panel.eval(`(() => { const box = document.querySelector('#prompt'); box.value = ''; box.dispatchEvent(new Event('input', { bubbles: true })); })()`);
check('a first run offers the ways to give it a model (each the one Settings has), then things to try that go in the box', () => {
  assert.deepEqual(firstRun.ways.filter((id) => id !== 'start-signin'), ['start-local', 'start-key', 'start-restore']);
  if (firstRun.ways.includes('start-signin')) assert.match(firstRun.signin, /^Sign in (with ChatGPT|to .+)$/);
  assert.equal(firstRun.starters, false, 'nothing to try before a model is there');
  assert.deepEqual(keyWay, { note: "Add a provider's key, or sign in, to begin.", providers: true });
  assert.equal(starters.length, 3);
  assert.match(started.box, /^Write a Python script/);
  assert.equal(started.focused, 'prompt');
});

say('set up');
const tab = await panel.eval(`chrome.tabs.query({ url: ${JSON.stringify(pageUrl)} }).then((tabs) => tabs[0]?.id)`);
assert.ok(tab, 'the test page is open in a tab');

const THEMES = [
  { name: 'paper', mode: 'paper', texture: 'textured', scheme: 'light' },
  { name: 'light', mode: 'light', texture: 'plain', scheme: 'light' },
  { name: 'dim', mode: 'dim', texture: 'textured', scheme: 'light' },
  { name: 'dark', mode: 'dark', texture: 'textured', scheme: 'light' },
  { name: 'auto-light', mode: 'system', texture: 'textured', scheme: 'light' },
  { name: 'auto-dark', mode: 'system', texture: 'textured', scheme: 'dark' },
];
const shot = async (name, width = 420) => {
  await panel.size(width, 900);
  await new Promise((done) => setTimeout(done, 250));
  await panel.screenshot(join(shots, `${name}.png`));
};

/** The contrast of the small labels against what is behind them (WCAG: 4.5 for text). */
const CONTRAST = `(() => {
  const rgb = (text) => (text.match(/[\\d.]+/g) ?? []).map(Number);
  const lum = ([r, g, b]) => { const c = [r, g, b].map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }); return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]; };
  const behind = (node) => { for (let at = node; at; at = at.parentElement) { const color = rgb(getComputedStyle(at).backgroundColor); if (color.length === 3 || (color.length === 4 && color[3] > 0.5)) return color.slice(0, 3); } return rgb(getComputedStyle(document.body).backgroundColor).slice(0, 3); };
  const worst = [];
  for (const selector of ['.role-label', '.group-time', '.tool-time', '#phase', '.file-meta', '.file-row small', '.ws-folder-name', '.thread-meta', 'time', '.note']) {
    for (const node of [...document.querySelectorAll(selector)].filter((n) => n.offsetParent && n.textContent.trim()).slice(0, 6)) {
      const a = lum(rgb(getComputedStyle(node).color).slice(0, 3)), b = lum(behind(node));
      const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      if (ratio < 4.5) worst.push(selector + ' ' + ratio.toFixed(2) + ' "' + node.textContent.trim().slice(0, 20) + '"');
    }
  }
  return worst;
})()`;

for (const theme of THEMES) {
  const name = theme.name;
  await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: theme.scheme }] });
  await panel.eval(`spindleTheme.set(${JSON.stringify(theme.mode)}); spindleTheme.setTexture(${JSON.stringify(theme.texture)}); document.querySelector('#home').click()`);
  await panel.until(`document.body.dataset.view === 'home' || null`, { what: 'home' });
  let release;
  const gate = new Promise((done) => { release = done; });
  const steps = script(tab, gate);
  replies.length = 0;
  replies.push(...steps);
  say(`${name}: the turn`);
  const before = await panel.eval('spindlePanel.current');
  await panel.type('#prompt', 'Look at the Field notes page, build a chip report from it and data/table.csv, and tell me what you found.');
  const turnStarted = Date.now();
  await panel.click('#send');
  const thread = await panel.until(`spindlePanel.current !== ${JSON.stringify(before)} && spindlePanel.current`, { what: 'the thread' });
  // Held mid-run: the panel as a running turn shows it.
  say(`${name}: started`);
  await panel.until(`document.querySelectorAll('#history .tool').length >= 21 && !document.querySelector('#history .tool.running') || null`, { timeout: 180_000, what: '21 steps' });
  const midRun = await panel.eval(`(() => {
    const groups = [...document.querySelectorAll('#history > .steps')];
    const last = groups.at(-1);
    return {
      groups: groups.length,
      lastOpen: last?.group.open ?? null,
      earlierShut: groups.slice(0, -1).every((g) => !g.group.open || g.classList.contains('single')),
      send: document.querySelector('#send').dataset.mode,
      sendLabel: document.querySelector('#send').getAttribute('aria-label'),
      stopInBar: Boolean(document.querySelector('#stop')),
      chip: document.querySelector('#model-chip').textContent,
      pageFits: document.scrollingElement.scrollHeight <= innerHeight + 1,
    };
  })()`);
  say(`${name}: held mid-run`);
  await shot(`${name}-1-mid-run`);
  // A message while it runs: Send turns from Stop to "send to the running turn".
  await panel.type('#prompt', 'Also note which ticker moved most, and say whether the move came from the page or from the table, with the size of the move in percent, so the report and the answer agree on it.');
  const steerMode = await panel.eval(`document.querySelector('#send').dataset.mode`);
  await panel.click('#send');
  await new Promise((done) => setTimeout(done, 400));
  release();
  // A step running: its spinner and its time.
  await panel.until(`[...document.querySelectorAll('#history .tool.running')].some((c) => /sleep/.test(c.input?.command ?? '')) || null`, { timeout: 60_000, what: 'the sleep step running' });
  await new Promise((done) => setTimeout(done, 1600));
  const running = await panel.eval(`(() => { const card = document.querySelector('#history .tool.running'); return { label: card.querySelector('.tool-label').textContent, time: card.querySelector('.tool-time').textContent, group: card.closest('.steps').querySelector('.group-label').textContent, spinning: getComputedStyle(card.querySelector('.tool-icon svg')).animationName, phase: document.querySelector('#phase').textContent, elapsed: document.querySelector('#elapsed').textContent }; })()`);
  await shot(`${name}-2-step-running`);
  // Scrolled up while it runs: "Latest" shows. The conversation so far fits a tall panel,
  // with nowhere to scroll up to (the panel goes on following it then): in a panel short
  // enough that it reaches 320 px past the bottom, kept at its end as it grew shorter.
  const fit = await panel.eval(`(() => { const main = document.querySelector('#main'); return { content: document.querySelector('#history').getBoundingClientRect().height, around: innerHeight - main.clientHeight }; })()`);
  await panel.size(420, Math.max(200, Math.round(fit.content + 28 - 320 + fit.around)));
  const keptAtEnd = await panel.until(`(() => { const main = document.querySelector('#main'); return main.scrollHeight - main.clientHeight > 250 && main.scrollHeight - main.scrollTop - main.clientHeight < 2; })() || null`, { timeout: 5000, what: 'a short panel kept at the end' }).catch(() => false);
  await panel.eval(`document.querySelector('#main').scrollTop = 0; document.querySelector('#main').dispatchEvent(new Event('scroll'))`);
  const jump = await panel.until(`!document.querySelector('#jump').hidden || null`, { timeout: 5000, what: 'Latest' }).catch(() => false);
  await panel.screenshot(join(shots, `${name}-3-scrolled-up.png`));
  // Latest takes the conversation to its end (the turn may have ended meanwhile, and
  // Latest with it).
  if (jump && await panel.eval(`!document.querySelector('#jump').hidden`)) await panel.eval(`document.querySelector('#jump').click()`);
  say(`${name}: waiting for the end`);
  const state = await panel.until(`(() => { const s = spindlePanel.threads.get(${JSON.stringify(thread)})?.state; return s && s !== 'running' ? s : null; })()`, { timeout: 180_000, what: 'the turn to end' });
  const turnMs = Date.now() - turnStarted;
  await panel.until(`document.querySelector('#history .workspace-card .ws-tree') || null`, { timeout: 30_000, what: 'the workspace card' });
  await new Promise((done) => setTimeout(done, 500));
  const after = await panel.eval(`(() => {
    const groups = [...document.querySelectorAll('#history > .steps')];
    const cards = [...document.querySelectorAll('#history .tool')];
    return {
      steps: cards.length,
      groups: groups.map((g) => ({ open: g.group.open, single: g.classList.contains('single'), label: g.querySelector('.group-label').textContent, counts: [...g.querySelectorAll('.group-counts .count')].map((c) => c.getAttribute('aria-label')).join(', '), time: g.querySelector('.group-time').textContent })),
      failed: cards.filter((c) => c.classList.contains('failed')).map((c) => c.querySelector('.tool-label').textContent + ' = ' + c.querySelector('.tool-state').textContent),
      labels: cards.map((c) => c.querySelector('.tool-label').textContent),
      times: cards.filter((c) => c.querySelector('.tool-time').textContent).length,
      favicons: cards.filter((c) => c.querySelector('.tool-icon img.favicon, .tool-icon svg')).length,
      pageTips: cards.filter((c) => c.querySelector('.tool-icon img.favicon')).map((c) => c.querySelector('summary').title),
      redBorder: cards.filter((c) => c.classList.contains('failed') && getComputedStyle(c).borderLeftColor === getComputedStyle(document.documentElement).getPropertyValue('--error').trim()).length,
      steer: (() => { const node = document.querySelector('#history .message-wrap.steer'); if (!node) return null; const r = node.querySelector('.message').getBoundingClientRect(), box = document.querySelector('#history').getBoundingClientRect(); return { label: node.querySelector('.role-label').textContent, right: Math.round(box.right - r.right), left: Math.round(r.left - box.left) }; })(),
      copyAnswer: Boolean([...document.querySelectorAll('#history .message-wrap.assistant')].at(-1)?.querySelector('.role-label .copy')),
      nowrap: [...document.querySelectorAll('#history .message.assistant td.nowrap')].map((td) => td.textContent),
      wrapped: [...document.querySelectorAll('#history .message.assistant td.nowrap')].filter((td) => td.getClientRects().length > 1 || td.scrollHeight > td.clientHeight + 4 && td.offsetHeight > 40).length,
      inputs: cards.filter((c) => c.querySelector('.tool-input pre.input') && c.querySelector('.tool-input .copy')).length,
      tree: [...document.querySelectorAll('#history .workspace-card .file-row')].map((r) => (r.closest('[hidden]') ? '-' : '+') + r.dataset.path + (r.querySelector('.badge') ? ':' + r.querySelector('.badge').textContent : '')),
      folders: [...document.querySelectorAll('#history .workspace-card .ws-folder-head')].map((h) => [h.querySelector('.ws-folder-name').textContent, h.getAttribute('aria-expanded'), ...[...h.querySelectorAll('.badge')].map((b) => b.textContent)].join(' ')),
      cardHidden: document.querySelector('#history .workspace-card .ws-hidden')?.textContent ?? null,
      // Files the steps wrote: pages and Markdown in sight below their run, text files
      // inside it (under their step), one card a file.
      outside: [...document.querySelectorAll('#history > .steps > .file-card')].map((c) => c.dataset.path),
      inside: [...document.querySelectorAll('#history .group-list > .file-card')].map((c) => c.dataset.path),
      jump: !document.querySelector('#jump').hidden,
      send: document.querySelector('#send').dataset.mode,
      pageFits: document.scrollingElement.scrollHeight <= innerHeight + 1 && document.scrollingElement.scrollTop === 0,
    };
  })()`);
  const contrast = await panel.eval(CONTRAST);
  await panel.eval(`document.querySelector('#main').scrollTop = 0`);
  await shot(`${name}-4-after-top`);
  await panel.eval(`document.querySelector('#main').scrollTop = document.querySelector('#main').scrollHeight`);
  await shot(`${name}-5-after-end`);
  await shot(`${name}-5-after-end-380`, 380);
  await shot(`${name}-5-after-end-620`, 620);
  // A group opened: rows, a failed one, retried.
  await panel.eval(`(() => { const g = [...document.querySelectorAll('#history > .steps')].find((s) => s.classList.contains('has-failed') || s.querySelector('.tool.retried')); g.group.open = true; g.scrollIntoView({ block: 'start' }); })()`);
  await shot(`${name}-6-group-open`);
  await shot(`${name}-6-group-open-380`, 380);
  // A step opened: its command and what it gave back.
  await panel.eval(`(() => { const c = [...document.querySelectorAll('#history .tool')].find((c) => c.classList.contains('retried')); c.closest('.steps').group.open = true; c.open = true; c.scrollIntoView({ block: 'start' }); })()`);
  await shot(`${name}-7-step-open`);
  // The workspace page: the list (scratch hidden), then a file open.
  say(`${name}: the workspace page`);
  // The card is folded until opened, as the user opens it.
  const closed = await panel.eval(`!document.querySelector('#history .workspace-card').open`);
  if (!closed) throw new Error('the workspace card opened by itself');
  await panel.click('#history .workspace-card > summary');
  await panel.click('#history .workspace-card .ws-tools .link-like');
  await panel.until(`document.body.dataset.view === 'workspace' && document.querySelector('#file-list .file-row') || null`, { what: 'the workspace page' });
  const page1 = await panel.eval(`({ rows: [...document.querySelectorAll('#file-list .file-row')].filter((r) => !r.hidden).map((r) => r.dataset.path), hiddenNote: document.querySelector('#file-list .ws-hidden')?.textContent ?? null, heading: document.querySelector('#ws-heading').textContent, back: document.querySelector('#ws-done').getAttribute('aria-label') })`);
  await shot(`${name}-8-workspace`);
  await shot(`${name}-8-workspace-620`, 620);
  await panel.click('#file-list .file-row[data-path="report.html"] .file-open');
  await panel.until(`!document.querySelector('#ws-file').hidden && document.querySelector('#ws-preview iframe, #ws-preview .file-frame') || null`, { what: 'report.html open' });
  await new Promise((done) => setTimeout(done, 800));
  const filePage = await panel.eval(`({ path: document.querySelector('#ws-path').textContent, prev: !document.querySelector('#ws-prev').disabled, next: !document.querySelector('#ws-next').disabled, actions: [...document.querySelectorAll('#ws-actions button')].map((b) => b.getAttribute('aria-label')) })`);
  await shot(`${name}-9-workspace-file`);
  await panel.eval(`document.querySelector('#ws-next').click()`);
  await new Promise((done) => setTimeout(done, 400));
  const nextPath = await panel.eval(`document.querySelector('#ws-path').textContent`);
  await panel.eval(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`);
  const backToList = await panel.until(`!document.querySelector('#ws-list').hidden || null`, { timeout: 3000, what: 'the list again' }).catch(() => false);
  await panel.click('#ws-done');
  const backHome = await panel.until(`document.body.dataset.view === 'thread' || null`, { timeout: 3000, what: 'the conversation again' }).catch(() => false);

  check(`${name}: 34 steps in groups, the running one open, earlier ones shut; Send is Stop while it runs; no stop in the bar; the chip without the provider`, () => {
    assert.equal(state, 'idle', `state ${state}`);
    assert.equal(after.steps, 34, `steps ${after.steps}`);
    assert.ok(midRun.groups >= 2 && midRun.lastOpen === true && midRun.earlierShut, JSON.stringify(midRun));
    assert.equal(midRun.send, 'stop', JSON.stringify(midRun));
    assert.equal(midRun.sendLabel, 'Stop this turn');
    assert.equal(midRun.stopInBar, false);
    assert.equal(steerMode, 'steer');
    assert.match(midRun.chip, /^deepseek-flash/);
    assert.ok(!/Scripted/.test(midRun.chip), midRun.chip);
    assert.ok(midRun.pageFits && after.pageFits, 'the panel itself never scrolls (only the conversation does)');
  });
  check(`${name}: a running step spins and counts its time, in the present tense; its group says which step it is`, () => {
    assert.match(running.label, /^Running a command|^Running sleep|^Running/, JSON.stringify(running));
    assert.match(running.time, /^\d+:\d\d$/, JSON.stringify(running));
    assert.match(running.group, /^Step \d+ of \d+$/, JSON.stringify(running));
    assert.notEqual(running.spinning, 'none', JSON.stringify(running));
    // The composer's top row: Working, and how long the turn has run.
    assert.ok(running.phase === 'Working' && /^\d+:\d\d$/.test(running.elapsed), JSON.stringify(running));
  });
  check(`${name}: after the turn every group is shut with its count, failures and retries, its time within the turn's; labels in the past tense; times; browser steps with an icon; the command with a copy button`, () => {
    assert.ok(after.groups.length >= 3, JSON.stringify(after.groups));
    assert.ok(after.groups.every((g) => !g.open || g.single), JSON.stringify(after.groups));
    assert.ok(after.groups.some((g) => /^Ran \d+ steps$/.test(g.label) && /^1 retried, \d+ failed$/.test(g.counts)), JSON.stringify(after.groups));
    assert.ok(after.groups.every((g) => g.single || /^Ran \d+ steps/.test(g.label)), JSON.stringify(after.groups));
    // The groups' times are time on the clock: together never more than the turn ran
    // (each shown time rounded, so a second of slack a group).
    const shownMs = (text) => /^\d+(:\d\d)+$/.test(text) ? text.split(':').reduce((sum, part) => sum * 60 + Number(part), 0) * 1000
      : [...text.matchAll(/([\d.]+)(ms|s)\b/g)].reduce((sum, [, n, unit]) => sum + Number(n) * { ms: 1, s: 1000 }[unit], 0);
    const groupsMs = after.groups.reduce((sum, g) => sum + shownMs(g.time), 0);
    assert.ok(groupsMs > 0 && groupsMs <= turnMs + 1000 * after.groups.length, `groups ${groupsMs} ms, turn ${turnMs} ms: ${JSON.stringify(after.groups)}`);
    assert.ok(after.failed.some((f) => /failed → retried ✓$/.test(f) && /build_report\.py/.test(f)), JSON.stringify(after.failed));
    assert.ok(after.failed.some((f) => / = failed$/.test(f)), JSON.stringify(after.failed));
    // Page steps without their page (the site's icon shows it, the address on hover).
    for (const want of ['Listed open tabs', 'Read page', 'Read parts', 'Typed into “Search”', 'Clicked “Go”', 'Ran build_report.py', 'Wrote report.html', 'Edited build_report.py', 'Read table.csv', 'Wrote notes.txt', 'Searched for “,”', 'Made folder out']) {
      assert.ok(after.labels.includes(want), `no "${want}" in ${JSON.stringify(after.labels)}`);
    }
    assert.ok(after.pageTips.length >= 4 && after.pageTips.every((tip) => /127\.0\.0\.1/.test(tip)), JSON.stringify(after.pageTips));
    assert.ok(after.times >= 30, `times on ${after.times} rows`);
    assert.ok(after.favicons >= 8, `icons on ${after.favicons} browser rows`);
    assert.equal(after.redBorder, 0, 'no red border on failed rows');
    assert.ok(after.inputs >= 30, `copyable inputs on ${after.inputs} rows`);
  });
  check(`${name}: the message sent mid-run is a bubble at the right; the answer has a copy button; short table cells stay on one line; Latest showed while scrolled up`, () => {
    assert.ok(after.steer && after.steer.label === 'YOU · WHILE IT RAN' && after.steer.right < after.steer.left, JSON.stringify(after.steer));
    assert.ok(after.copyAnswer);
    assert.ok(after.nowrap.includes('@nvidia') && after.nowrap.includes('+2.4%'), JSON.stringify(after.nowrap));
    assert.equal(after.wrapped, 0);
    assert.ok(keptAtEnd, 'a panel grown shorter kept the running turn\'s end in sight');
    assert.ok(jump, 'Latest showed while scrolled up');
    assert.equal(after.jump, false, 'Latest gone once the turn ended');
    assert.equal(after.send, 'send');
  });
  check(`${name}: the workspace by folder, new files marked, scratch files hidden; its own page, a file open there with its preview, next, Escape, back`, () => {
    // Folders shut (only the user opens one), each saying what the turn made in it; folders
    // of scratch files only (out/status.txt, tests/) out of sight with them.
    assert.deepEqual(after.folders, ['data false 1 new'], JSON.stringify(after.folders));
    assert.deepEqual(after.outside.sort(), ['report.html', 'summary.md'], JSON.stringify(after.outside));
    assert.deepEqual(after.inside.sort(), ['build_report.py', 'data/table.csv', 'notes.txt', 'tests/test_report.py'], JSON.stringify(after.inside));
    assert.ok(after.tree.includes('+report.html:new') && after.tree.includes('+summary.md:new') && after.tree.every((r) => r.startsWith('+') && !r.includes('/')), JSON.stringify(after.tree));
    assert.match(after.cardHidden ?? '', /^\d+ scratch files hidden/, JSON.stringify(after.cardHidden));
    assert.ok(page1.rows.includes('report.html') && !page1.rows.includes('notes.txt') && /scratch files? hidden/.test(page1.hiddenNote ?? ''), JSON.stringify(page1));
    assert.equal(page1.back, 'Back to the conversation');
    assert.match(filePage.path, /report\.html/);
    assert.ok(filePage.actions.includes('Copy its path') && filePage.actions.includes('Download report.html') && filePage.actions.includes('Open report.html in a tab'), JSON.stringify(filePage));
    assert.ok(nextPath && nextPath !== filePage.path, `next: ${nextPath}`);
    assert.ok(backToList, 'Escape goes back to the list');
    assert.ok(backHome, 'the back button goes to the conversation');
  });
  check(`${name}: small labels at WCAG AA contrast`, () => {
    assert.deepEqual(contrast, []);
  });
}
// A thread with a long message sent mid-run opens without a ResizeObserver loop (a page
// error, not a console line), its bubble three lines and an arrow for the rest.
const longThread = await panel.eval('spindlePanel.current');
await panel.eval(`globalThis.pageErrors = []; addEventListener('error', (event) => pageErrors.push(event.message))`);
for (const width of [620, 420, 380]) {
  await panel.size(width, 900);
  await panel.click('#home');
  await panel.click(`#threads .thread-row[data-id="${longThread}"]`);
  await panel.until(`document.querySelector('#history .message-wrap.steer') || null`, { what: 'the thread with its bubble' });
  await new Promise((done) => setTimeout(done, 500));
}
const reopened = await panel.eval(`({ errors: pageErrors, arrow: Boolean(document.querySelector('#history .message-wrap.steer.long .steer-more')) })`);
check('a thread with a long message sent mid-run reopens without a ResizeObserver loop; at 380px its bubble shows three lines and an arrow', () => {
  assert.deepEqual(reopened.errors, []);
  assert.ok(reopened.arrow, 'the long bubble has its arrow');
});
// Settings, Commands: both Linuxes' states (the wasm Linux's when the build carries it).
await panel.click('#settings');
await panel.eval(`document.querySelector('[data-fold="commands"]').open = true`);
const linuxFacts = await panel.until(`(() => { const row = document.querySelector('#wasm-linux-row'); return row && !row.hidden ? { v86: document.querySelector('#linux-state').textContent, wasm: document.querySelector('#wasm-linux-state').textContent } : null; })()`, { timeout: 10_000, what: "the wasm Linux's state" }).catch(() => null);
await shot('settings-commands');
await panel.click('#settings-dialog [data-close]');
const carriesWasm = fs.existsSync(join(dist, 'wasm-linux/identity'));
check("Settings shows the wasm Linux's state beside v86's", () => {
  if (!carriesWasm) return;
  assert.ok(linuxFacts, 'the wasm Linux row shows');
  assert.match(linuxFacts.wasm, /^running/, JSON.stringify(linuxFacts));
});
// A turn pauses after as many model requests as its thread says: 1,000 unless the thread
// says another number, or none. The number is folded under the spend limit on the model
// page (for new threads here: 30). At the pause the panel says it is one (nothing failed)
// and offers Continue, and Continue without pausing again; no Retry (there is no request
// to send again) and no Take back (it would undo the turn). Its row under "Needs you"
// says so. Continued without pausing again, the turn goes past where it paused to its
// end, and the thread's number is then none.
{
  await panel.click('#home');
  await panel.until(`document.body.dataset.view === 'home' || null`, { what: 'home' });
  await panel.click('#model-chip');
  await panel.until(`document.querySelector('#model-dialog').open && !document.querySelector('#steps-fold').hidden || null`, { what: 'the model page for new threads' });
  const folded = await panel.eval(`({ open: document.querySelector('#steps-fold').open, says: document.querySelector('#steps-summary').textContent, field: document.querySelector('#model-steps').value })`);
  await panel.click('#steps-summary');
  await panel.eval(`(() => { const field = document.querySelector('#model-steps'); field.value = '30'; field.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  const typed = await panel.eval(`({ open: document.querySelector('#steps-fold').open, says: document.querySelector('#steps-summary').textContent })`);
  await panel.eval(`document.querySelector('#budget-field').scrollIntoView({ block: 'center' })`);
  await shot('step-limit-field');
  await panel.click('#model-apply');
  await panel.until(`!document.querySelector('#model-dialog').open || null`, { what: 'the model page saved' });
  replies.length = 0;
  for (let n = 0; n < 200; n++) replies.push(call('read_file', { path: `notes/${n}.txt` }));
  const before = await panel.eval('spindlePanel.current');
  const seenBefore = seen;
  await panel.type('#prompt', 'Read every note, one at a time.');
  await panel.click('#send');
  const thread = await panel.until(`spindlePanel.current !== ${JSON.stringify(before)} && spindlePanel.current`, { what: 'the long thread' });
  const stateOf = `spindlePanel.threads.get(${JSON.stringify(thread)})?.state`;
  await panel.until(`${stateOf} === 'running' || null`, { timeout: 30_000 }).catch(() => {});
  const stopped = await panel.until(`${stateOf} !== 'running' ? ${stateOf} : null`, { timeout: 300_000, what: 'the turn to reach its step limit' });
  const made = seen - seenBefore;
  const paused = await panel.until(`(() => {
    const notice = document.querySelector('#notice');
    if (notice.hidden) return null;
    return {
      note: spindlePanel.threads.get(${JSON.stringify(thread)}).note,
      phase: document.querySelector('#phase').textContent,
      notice: notice.textContent,
      warning: notice.classList.contains('warning'),
      resume: !document.querySelector('#resume').hidden,
      free: !document.querySelector('#resume-free').hidden,
      retry: !document.querySelector('#retry').hidden,
      takeback: !document.querySelector('#takeback').hidden,
    };
  })()`, { timeout: 15_000, what: 'the notice of the pause' });
  await shot('step-limit-paused');
  await panel.click('#home');
  const row = await panel.until(`(() => { const row = document.querySelector('#threads .thread-row[data-id="${thread}"]'); return row ? row.textContent : null; })()`, { what: "the paused thread's row" });
  await panel.click(`#threads .thread-row[data-id="${thread}"]`);
  await panel.until(`spindlePanel.current === ${JSON.stringify(thread)} && !document.querySelector('#resume-free').hidden || null`, { what: 'the paused thread open again' });
  // Continued without pausing again: 80 more requests (past another 30, and another), then its answer.
  replies.length = 0;
  for (let n = 0; n < 80; n++) replies.push(call('read_file', { path: `more/${n}.txt` }));
  replies.push({ content: 'Read them all.' });
  await panel.click('#resume-free');
  await panel.until(`${stateOf} === 'running' || null`, { timeout: 30_000 }).catch(() => {});
  const ended = await panel.until(`${stateOf} !== 'running' ? ${stateOf} : null`, { timeout: 300_000, what: 'the continued turn to end' });
  const answer = await panel.eval(`[...document.querySelectorAll('#history .message.assistant')].at(-1)?.innerText ?? ''`);
  // The thread's own number now, as its model page has it.
  await panel.click('#model-chip');
  const after = await panel.until(`(() => { const fold = document.querySelector('#steps-fold'); return document.querySelector('#model-dialog').open && !fold.hidden ? { says: document.querySelector('#steps-summary').textContent, field: document.querySelector('#model-steps').value } : null; })()`, { what: "the thread's model page" });
  await panel.click('#model-dialog [data-close]');
  // New threads pause where threads do again (the choice made above taken back).
  await panel.click('#home');
  await panel.until(`document.body.dataset.view === 'home' || null`, { what: 'home' });
  await panel.click('#model-chip');
  await panel.until(`document.querySelector('#model-dialog').open && !document.querySelector('#steps-fold').hidden || null`, { what: 'the model page for new threads' });
  await panel.eval(`(() => { const field = document.querySelector('#model-steps'); field.value = ''; field.dispatchEvent(new Event('input', { bubbles: true })); })()`);
  const cleared = await panel.eval(`document.querySelector('#steps-summary').textContent`);
  await panel.click('#model-apply');
  await panel.until(`!document.querySelector('#model-dialog').open || null`, { what: 'the model page saved' });
  const kept = await panel.eval(`JSON.parse(localStorage.getItem('spindle-new') || '{}').max_steps ?? null`);
  check('a turn pauses at its thread\'s step limit (1,000 unless set, folded under the spend limit): said as a pause with Continue and Continue without pausing again, its row under Needs you says so, and continued so it runs to its end with the thread\'s number then none', () => {
    assert.deepEqual(folded, { open: false, says: 'A turn pauses after 1,000 model requests', field: '1000' }, 'new threads: a thousand, folded away');
    assert.deepEqual(typed, { open: true, says: 'A turn pauses after 30 model requests' });
    assert.equal(stopped, 'stopped');
    assert.equal(made, 30, 'one turn made its limit of model requests, no more');
    assert.match(paused.note ?? '', /^stopped: step limit reached \(the turn pauses every 30 model requests; nothing failed, and continuing it goes on\)$/);
    assert.equal(paused.phase, 'Paused at its step limit');
    assert.match(paused.notice, /^Nothing failed: this turn paused for you to look, as it does every 30 model requests, since [\s\S]*Continue gives it 30 more; or it goes on without pausing again\. The number is this thread’s, under Spend limit on the model page\.$/, paused.notice);
    assert.equal(paused.warning, false, 'not said as a failure');
    assert.deepEqual([paused.resume, paused.free, paused.retry, paused.takeback], [true, true, false, false], 'Continue, and Continue without pausing again');
    assert.match(row, /Paused at its step limit: continue/, row);
    assert.equal(ended, 'idle', `after Continue: ${ended}`);
    assert.match(answer, /Read them all\./);
    assert.equal(seen - seenBefore, 30 + 81, 'it went on to its end without another pause');
    assert.deepEqual(after, { says: 'A turn never pauses, however many model requests it makes', field: '0' }, "the thread's number is none now");
    assert.equal(cleared, 'A turn pauses after 1,000 model requests');
    assert.equal(kept, null, "the engine's own number is not kept as a choice");
  });
}
// The model's thinking shows only in a thread that asks for it (its menu, "Show thinking";
// off unless turned on). Off, a reply that reasoned draws nothing more and nothing of the
// reasoning is kept. On, a reply has a quiet "Thought" line that opens above it, a step's
// card shows what led to it when opened (as it runs too, and all of it with its full input
// and output), and what a reply reasoned before the switch stays unseen: it was not
// kept. "Save the transcript" gives the thread whole as a Markdown file, the thinking with
// what it led to. Turned off again, nothing of it is drawn.
{
  await panel.click('#home');
  await panel.until(`document.body.dataset.view === 'home' || null`, { what: 'home' });
  replies.length = 0;
  replies.push({ thought: 'Unseen: this thread does not show thinking yet.', content: 'First answer.' });
  const before = await panel.eval('spindlePanel.current');
  await panel.type('#prompt', 'Say something first.');
  await panel.click('#send');
  const thread = await panel.until(`spindlePanel.current !== ${JSON.stringify(before)} && spindlePanel.current`, { what: 'the thinking thread' });
  const stateOf = `spindlePanel.threads.get(${JSON.stringify(thread)})?.state`;
  const idle = (what) => panel.until(`${stateOf} === 'idle' && [...document.querySelectorAll('#history .message.assistant')].at(-1)?.innerText || null`, { timeout: 120_000, what });
  await idle('its first answer');
  const drawn = `document.querySelectorAll('#history .thought, #history .tool-thought').length`;
  const off = await panel.eval(drawn);
  // (From its first reply the gauge says what the thread holds, quietly while it has room.)
  const gaugeBefore = await panel.until(`(() => { const chip = document.querySelector('#context-chip'); return chip.hidden ? null : { words: chip.textContent, near: chip.classList.contains('near') }; })()`, { timeout: 15_000, what: 'the context gauge after the first reply' });
  const menu = async () => {
    await panel.click('#title-button');
    return panel.until(`document.querySelector('#thread-dialog').open ? { label: document.querySelector('#menu-thinking-label').textContent, pressed: document.querySelector('#menu-thinking').getAttribute('aria-pressed'), hidden: document.querySelector('#menu-thinking').hidden, transcript: !document.querySelector('#menu-transcript').hidden } : null`, { what: 'the thread menu' });
  };
  const toastOf = (words) => panel.until(`(() => { const toast = document.querySelector('#toast'); return !toast.hidden && toast.textContent.includes(${JSON.stringify(words)}) ? toast.textContent : null; })()`, { what: `the toast "${words}"` });
  const menuOff = await menu();
  await panel.click('#menu-thinking');
  const saidOn = await toastOf('Thinking shows');
  const stillNone = await panel.until(`${stateOf} === 'idle' && document.querySelector('#history .message.assistant') ? { n: ${drawn} } : null`, { what: 'the thread drawn again' });
  // A turn with a step and an answer; the answer held back, so the step shows while it runs.
  let release;
  const gate = new Promise((done) => { release = done; });
  replies.push({ thought: 'I should read the notes first.\nThen say what they hold.', call: ['read_file', { path: 'notes.txt' }] });
  // (Its request counted as nine tenths of the model's window: the gauge beside the model shows.)
  replies.push({ after: gate, then: { thought: 'No such file. Say so.', content: 'There are no notes.', usage: { prompt_tokens: 350_000, completion_tokens: 10_000, total_tokens: 360_000 } } });
  await panel.type('#prompt', 'Read the notes.');
  await panel.click('#send');
  // As it runs: the step's card, opened, has the thought that led to it.
  const cardOf = `[...document.querySelectorAll('#history .tool[data-tool="read_file"]')].at(-1)`;
  await panel.until(`${cardOf}?.thought ? (${cardOf}.open = true) : null`, { timeout: 60_000, what: 'the running step with its thought' });
  const live = await panel.until(`(() => { const card = ${cardOf}; const line = card.querySelector('.tool-thought'); return line ? { line: line.textContent, eye: card.querySelector('.tool-actions [aria-expanded]').title, running: ${stateOf} } : null; })()`, { what: "the live step's thought" });
  release();
  await idle('the answer after the step');
  // Ended and drawn from its history: the same card, and the reply's own line.
  await panel.until(`${cardOf} && !${cardOf}.classList.contains('running') ? (${cardOf}.open = true) : null`, { what: 'the step, settled' });
  await panel.until(`${cardOf}.querySelector('.tool-thought') || null`, { what: "the settled step's thought" });
  await panel.eval(`${cardOf}.querySelector('.tool-actions [aria-expanded]').click()`);
  const step = await panel.eval(`(() => { const card = ${cardOf}; return { line: card.querySelector('.tool-thought').textContent, all: card.querySelector('.tool-full .thought-full pre.thought')?.textContent, first: card.querySelector('.tool-full').firstElementChild.className, eye: card.querySelector('.tool-actions [aria-expanded]').title }; })()`);
  const replyOf = `[...document.querySelectorAll('#history .message-wrap.assistant')].at(-1)`;
  const folded = await panel.eval(`(() => { const thought = ${replyOf}.querySelector('details.thought'); return thought ? { open: thought.open, head: thought.querySelector('summary').textContent, filled: Boolean(thought.querySelector('.thought-text')), above: thought.nextElementSibling?.classList.contains('message') } : null; })()`);
  await panel.click(`#history .message-wrap.assistant:last-of-type details.thought > summary`).catch(() => panel.eval(`${replyOf}.querySelector('details.thought > summary').click()`));
  const opened = await panel.until(`${replyOf}.querySelector('details.thought .thought-text')?.textContent || null`, { what: "the reply's thought, opened" });
  const shown = await panel.eval(`({ thoughts: document.querySelectorAll('#history details.thought').length, first: document.querySelector('#history .message-wrap.assistant').querySelector('.thought') !== null })`);
  const gauge = await panel.until(`(() => { const chip = document.querySelector('#context-chip'); return chip.hidden ? null : { words: chip.textContent, near: chip.classList.contains('near'), said: chip.getAttribute('aria-label') }; })()`, { timeout: 15_000, what: 'the context gauge' });
  await shot('thinking-shown');
  // The gauge asks before it compacts; said yes, a thread with this little to fold is
  // told so and left as it was (the model page has the same, as a line).
  await panel.click('#context-chip');
  const gaugeAsks = await panel.until(`document.querySelector('#confirm-dialog').open ? { title: document.querySelector('#confirm-title').textContent, yes: document.querySelector('#confirm-yes').textContent } : null`, { what: 'the question before compacting' });
  const gaugeSays = await panel.eval(`document.querySelector('#confirm-dialog').innerText`);
  await panel.click('#confirm-yes');
  const tooLittle = await toastOf('too little history to compact');
  const stateAfter = await panel.eval(stateOf);
  await panel.click('#model-chip');
  // The model page says the same in words, the link after them: in the line, and not
  // stretched across the row with its words in the middle (as it first was).
  const compactLine = await panel.until(`(() => {
    const line = document.querySelector('#context-line');
    const link = document.querySelector('#compact-now');
    const now = document.querySelector('#context-now');
    if (!document.querySelector('#model-dialog').open || line.hidden || !now.textContent) return null;
    line.scrollIntoView({ block: 'center' });
    const [row, said, at] = [line, now, link].map((part) => part.getBoundingClientRect());
    return { hidden: link.hidden, words: link.textContent, now: now.textContent, near: line.classList.contains('near'), ring: line.querySelector('.context-ring').getBoundingClientRect().left - row.left < 2, within: at.left >= row.left - 1 && at.right <= row.right + 1 && at.top >= said.top - 1, narrow: at.width < row.width / 2 };
  })()`, { what: 'the model page with what the thread holds' });
  await shot('model-page-context');
  await panel.click('#model-dialog [data-close]');
  // The thread whole, as a file.
  const menuOn = await menu();
  const saved = browser.nextDownload();
  await panel.click('#menu-transcript');
  const file = await saved;
  const transcript = fs.readFileSync(file.path, 'utf8');
  await toastOf('Saved the transcript');
  // Off again: nothing of it drawn.
  await menu();
  await panel.click('#menu-thinking');
  const saidOff = await toastOf('Thinking is hidden');
  const hidden = await panel.until(`${stateOf} === 'idle' && document.querySelector('#history .message.assistant') ? { n: ${drawn}, answers: document.querySelectorAll('#history .message.assistant').length } : null`, { what: 'the thread drawn without thinking' });
  const menuAgain = await menu();
  await panel.click('#thread-dialog [data-close]');
  check("thinking shows only in a thread that asks for it: off, nothing of it is drawn or kept; on, a reply's quiet Thought line and a step's thought when opened (live too); the transcript saves the thread whole", () => {
    assert.equal(off, 0, 'off: a reply that reasoned draws nothing more');
    assert.deepEqual(menuOff, { label: 'Show thinking', pressed: 'false', hidden: false, transcript: true });
    assert.match(saidOn, /Thinking shows above replies and in opened steps\..*your own server.*kept with the thread/);
    assert.equal(stillNone.n, 0, 'what was reasoned before the switch was not kept');
    assert.equal(live.line, 'ThoughtI should read the notes first.', 'the running step shows the first line of its thought');
    assert.equal(live.eye, 'Show all of its thinking, input and output');
    assert.equal(live.running, 'running', 'seen while the turn ran');
    assert.equal(step.line, 'ThoughtI should read the notes first.');
    assert.equal(step.all, 'I should read the notes first.\nThen say what they hold.');
    assert.match(step.first, /thought-full/, 'all of it comes first among its full input and output');
    assert.equal(step.eye, 'Hide its full thinking, input and output');
    assert.deepEqual(folded, { open: false, head: 'Thought', filled: false, above: true }, 'a quiet line above the reply, shut and empty until opened');
    assert.equal(opened, 'No such file. Say so.');
    assert.deepEqual(shown, { thoughts: 1, first: false }, 'only the reply made while thinking was shown has one');
    assert.deepEqual(menuOn, { label: 'Hide thinking', pressed: 'true', hidden: false, transcript: true });
    assert.match(file.name ?? '', /\.md$/);
    assert.match(transcript, /^# .+\n/);
    for (const part of ['## You\n\nSay something first.', 'First answer.', '## You\n\nRead the notes.', '> **Thought**\n>\n> I should read the notes first.\n> Then say what they hold.', '**Step: read_file**\n\n```json\n{"path":"notes.txt"}\n```', '*Result of read_file, failed', '> No such file. Say so.', 'There are no notes.']) {
      assert.ok(transcript.includes(part), `the transcript holds ${JSON.stringify(part)}:\n${transcript}`);
    }
    assert.ok(!transcript.includes('Unseen'), 'thinking from before the switch is not in the thread');
    assert.ok(transcript.indexOf('I should read the notes first.') < transcript.indexOf('**Step: read_file**'), 'a thought comes before what it led to');
    assert.match(saidOff, /Thinking is hidden/);
    assert.deepEqual(hidden, { n: 0, answers: 2 }, 'off again: its answers, and nothing of the thinking');
    assert.deepEqual(menuAgain, { label: 'Show thinking', pressed: 'false', hidden: false, transcript: true });
  });
  check('a gauge beside the model shows what the context holds from the first turn, in the danger colour near full, saying what was counted; clicked, it asks before compacting with the same said, and a thread with too little to fold is told so and left as it was; the model page says it in a line, the link after the words', () => {
    assert.match(gaugeBefore.words, /^\d{1,2}%$/, 'room to spare: a small share');
    assert.ok(Number.parseInt(gaugeBefore.words, 10) >= 1 && Number.parseInt(gaugeBefore.words, 10) < 50, gaugeBefore.words);
    assert.equal(gaugeBefore.near, false);
    assert.equal(gauge.words, '90%');
    assert.equal(gauge.near, true);
    assert.match(gauge.said, /^Context 90% full: at its last reply the provider counted 360K tokens of the model's 400K; its history is at \d+% of where it compacts$/);
    assert.deepEqual(gaugeAsks, { title: 'Compact the history now?', yes: 'Compact now' });
    assert.match(gaugeSays, /Context 90% full: at its last reply the provider counted 360K tokens of the model's 400K; its history is at \d+% of where it compacts\. Long tool results of earlier steps are cleared where that alone makes room; otherwise earlier messages are folded into a summary the model writes/);
    assert.match(tooLittle, /there is too little history to compact/);
    assert.equal(stateAfter, 'idle', 'refused, the thread is as it was');
    assert.match(compactLine.now, /^Now 360K of 400K tokens at its last reply, \d+% of the way to compacting\.$/);
    assert.deepEqual({ ...compactLine, now: null }, { hidden: false, words: 'Compact now', now: null, near: true, ring: true, within: true, narrow: true });
  });
}
// Compacting on request: a thread at rest, far from full, is compacted when its user asks
// (the model page's "Compact now"; the gauge's click asks the same question).
// One request goes to the model, for the summary; the thread shows it working and then
// the summary in the earlier messages' place, which still open above it; the next message
// goes on from the summary.
{
  await panel.click('#home');
  await panel.until(`document.body.dataset.view === 'home' || null`, { what: 'home' });
  replies.length = 0;
  const long = (tag) => `${tag} part. ${'lorem ipsum dolor sit amet '.repeat(1200)}`;
  // (The fourth reply's request counted at over half the model's window: the gauge says
  // so, and must not go on saying so once the history it counted is compacted.)
  for (const tag of ['First', 'Second', 'Third', 'Fourth']) replies.push({ content: long(tag), ...(tag === 'Fourth' && { usage: { prompt_tokens: 200_000, completion_tokens: 10_000, total_tokens: 210_000 } }) });
  const before = await panel.eval('spindlePanel.current');
  await panel.type('#prompt', 'Tell me part one.');
  await panel.click('#send');
  const thread = await panel.until(`spindlePanel.current !== ${JSON.stringify(before)} && spindlePanel.current`, { what: 'the thread to compact' });
  const stateOf = `spindlePanel.threads.get(${JSON.stringify(thread)})?.state`;
  const answers = (n) => panel.until(`${stateOf} === 'idle' && document.querySelectorAll('#history .message.assistant').length >= ${n} || null`, { timeout: 120_000, what: `answer ${n}` });
  await answers(1);
  for (const [n, part] of [[2, 'two'], [3, 'three'], [4, 'four']]) {
    await panel.type('#prompt', `Tell me part ${part}.`);
    await panel.click('#send');
    await answers(n);
  }
  const seenBefore = seen;
  const gaugeOf = `(() => { const chip = document.querySelector('#context-chip'); return chip.hidden ? null : { percent: Number.parseInt(chip.textContent, 10), said: chip.getAttribute('aria-label') }; })()`;
  const gaugeFull = await panel.until(`(() => { const gauge = ${gaugeOf}; return gauge && /provider counted 210K/.test(gauge.said) ? gauge : null; })()`, { timeout: 15_000, what: 'the gauge with the fourth reply counted' });
  replies.push({ content: 'SUMMARY: four long parts were told, one for each message.' });
  await panel.click('#model-chip');
  await panel.until(`document.querySelector('#model-dialog').open && !document.querySelector('#compact-now').hidden || null`, { what: 'the model page with its compact line' });
  await panel.click('#compact-now');
  const asks = await panel.until(`document.querySelector('#confirm-dialog').open ? { title: document.querySelector('#confirm-title').textContent, model: document.querySelector('#model-dialog').open } : null`, { what: 'the question before compacting' });
  await panel.click('#confirm-yes');
  const told = await panel.until(`(() => { const toast = document.querySelector('#toast'); return !toast.hidden && toast.textContent.includes('History compacted') ? toast.textContent : null; })()`, { timeout: 120_000, what: 'the compaction said' });
  const compacted = await panel.until(`(() => {
    const notice = document.querySelector('#history .notice.compacted');
    if (${stateOf} !== 'idle' || !notice) return null;
    return { summary: notice.querySelector('.summary-text')?.textContent ?? '', earlier: [...notice.querySelectorAll('button')].some((button) => /Show the earlier messages/.test(button.textContent)), first: document.querySelector('#history').firstElementChild === notice || document.querySelector('#history').firstElementChild.contains(notice) };
  })()`, { timeout: 30_000, what: 'the thread drawn from its summary' });
  const requests = seen - seenBefore;
  const summaryAsked = /You summarize the earlier part/.test(lastAsked) && lastAsked.includes('First part.');
  // The gauge at once: the count of the reply before the compaction is not shown as
  // what the thread holds now; its history's share alone is, and it is less.
  const gaugeAfter = await panel.until(`(() => { const gauge = ${gaugeOf}; return gauge && !/provider counted/.test(gauge.said) ? gauge : null; })()`, { timeout: 15_000, what: 'the gauge after the compaction' });
  await shot('compacted-on-request');
  // The next message goes on from the summary: its request holds it, not the first part.
  replies.push({ content: 'Going on from the summary.' });
  await panel.type('#prompt', 'And now?');
  await panel.click('#send');
  await panel.until(`${stateOf} === 'idle' && [...document.querySelectorAll('#history .message.assistant')].at(-1)?.innerText.includes('Going on from the summary') || null`, { timeout: 120_000, what: 'the answer after the compaction' });
  // (A summary this short keeps a plain record of what it replaced beside it, which
  // quotes each part's opening words: the part itself, whole, is what must be gone.)
  const next = { summary: lastAsked.includes('SUMMARY: four long parts'), first: lastAsked.includes(long('First').trim()), newest: lastAsked.includes(long('Fourth').trim()) };
  check('a thread at rest compacts when asked: one request for the summary, the summary in the earlier messages\' place (they still open above it), the gauge at once showing less (never the count from before), and the next message goes on from it', () => {
    assert.deepEqual(asks, { title: 'Compact the history now?', model: false });
    assert.match(told, /History compacted\. The thread says what was cleared or folded\./);
    assert.equal(requests, 1, 'one request to the model: the summary');
    assert.ok(summaryAsked, 'it asked for a summary of the history, the first part in it');
    assert.match(compacted.summary, /SUMMARY: four long parts were told/);
    assert.equal(compacted.earlier, true, 'the earlier messages still open');
    assert.match(gaugeFull.said, /^Context \d+% full: at its last reply the provider counted 210K tokens of the model's 400K; its history is at \d+% of where it compacts$/);
    assert.ok(gaugeFull.percent >= 53, `over half by the provider's count: ${gaugeFull.percent}%`);
    assert.match(gaugeAfter.said, /^Context \d+% full: its history is at \d+% of where it compacts$/, 'compacted: no count from before it');
    assert.ok(gaugeAfter.percent < gaugeFull.percent, `${gaugeFull.percent}% then ${gaugeAfter.percent}%`);
    assert.deepEqual(next, { summary: true, first: false, newest: true }, 'the next request reads the summary and the newest part, not what the summary took the place of');
  });
}
// A reply as it streams is drawn from its first part that changed, the parts before it
// left on the page: at every step it must read as the whole drawn fresh would. (A long
// document of every kind of block, in pieces of uneven size; some of what arrives turns
// what came before into something else: a table's second row, a list going on, a fence
// closing.)
{
  const unit = '# Title\n\nA paragraph with **bold**, `code` and a [link](https://example.com).\n\n- one\n- two\n  - nested\n\n1. first\n2. second\n\n```js\nconst a = 1 < 2;\n```\n\n| a | b |\n| --- | ---: |\n| 1 | 2 |\n| 3 | 4 |\n\n> quoted\n> twice\n\n---\n\nLast words.\n\n';
  const drawn = await panel.eval(`(async () => {
    const { markdown } = await import('./text.js');
    const { mdNodes, mdRedraw } = await import('./markdown.mjs');
    const unit = ${JSON.stringify(unit)};
    const text = unit.repeat(6);
    const live = document.createElement('div');
    let parts;
    let seed = 12345;
    const next = (below) => (seed = (seed * 1103515245 + 12345) % 2147483648) % below;
    let wrong = null;
    let steps = 0;
    let kept = 0;
    for (let at = 0; at < text.length && !wrong;) {
      at = Math.min(text.length, at + 1 + next(40));
      const before = [...live.childNodes];
      parts = mdRedraw(live, markdown(text.slice(0, at)), parts);
      kept += before.filter((node, k) => live.childNodes[k] === node).length;
      const fresh = mdNodes(document.createElement('div'), markdown(text.slice(0, at)));
      if (live.innerHTML !== fresh.innerHTML) wrong = { at, live: live.innerHTML.slice(-300), fresh: fresh.innerHTML.slice(-300) };
      steps += 1;
    }
    // Taken back whole (a reply withdrawn), then drawn again.
    parts = mdRedraw(live, markdown(''), parts);
    const emptied = live.childNodes.length;
    parts = mdRedraw(live, markdown(text), parts);
    const again = live.innerHTML === mdNodes(document.createElement('div'), markdown(text)).innerHTML;
    return { wrong, steps, kept, blocks: live.childNodes.length, emptied, again };
  })()`);
  check('a streaming reply is drawn from its first part that changed, and reads at every step as the whole drawn fresh', () => {
    assert.equal(drawn.wrong, null, JSON.stringify(drawn.wrong));
    assert.ok(drawn.steps > 80 && drawn.blocks > 40, JSON.stringify(drawn));
    assert.ok(drawn.kept > drawn.steps * 10, `most of what was on the page stayed there from step to step: ${JSON.stringify(drawn)}`);
    assert.equal(drawn.emptied, 0);
    assert.equal(drawn.again, true);
  });
}
check('nothing on the panel\'s console', () => {
  assert.deepEqual(panelSaid.filter((line) => !/favicon|ResizeObserver/.test(line)), []);
});

const failed = results.filter(([, ok]) => !ok);
console.log(`${failed.length ? 'panel-long-run FAILED' : 'panel-long-run passed'}: ${results.length - failed.length}/${results.length} checks; screenshots in ${shots}`);
process.exit(failed.length ? 1 : 0);
