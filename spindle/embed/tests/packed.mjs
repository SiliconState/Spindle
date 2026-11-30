// The package as an app gets it: run in a project that installed the packed kit (`npm
// pack`, embed/tests/pack.sh) and nothing else, with no Rust toolchain on PATH. A session
// takes a turn, is reopened and takes another; its owner is killed with a request on its
// way, and the request stays unknown (reopening and resuming send nothing; a retry sends
// it once); the session moves out into a .spindle file and no longer opens here. With
// SPINDLE_BIN, a native spindle continues the bundle and moves it out again. The last
// bundle is left at OUT for the next host (Spindle for Browser:
// chrome/tests/bundle_in.mjs). One scripted model over loopback HTTP serves every host.
//
// usage: [SPINDLE_BIN=...] node packed.mjs OUT.spindle
//   (what each host was told and answered is in the bundle: "turn N" / "reply N")
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { nodeClient, nodeRuntime } from 'spindle-embed';
import { StdioClient } from 'spindle-embed/clients/spindle.mjs';
import { sse, text } from './scripted.mjs';

const PROVIDER = 'packed';
const catalogAt = (port) => ({
  version: 4, active_provider: PROVIDER, providers: [{
    id: PROVIDER, display_name: 'Packed', api_provider: 'openai',
    request_contract: 'openai-chat-completions', base_url: `http://127.0.0.1:${port}/v1`,
    default_model: 'packed-model', models: ['packed-model'], requires_api_key: false,
    model_specs: { 'packed-model': { context_window: 200000, max_output_tokens: 4096 } },
  }],
});
// The package's own glue and wasm, found by the package: one runtime for every client here.
const runtime = await nodeRuntime();
const client = (port) => nodeClient({ runtime, catalog: catalogAt(port), credentials: async () => ({}) });

// The owner that is killed: it sends the next turn's request and waits for a reply that
// never comes.
if (process.argv[2] === '--owner') {
  const [, , , dir, port] = process.argv;
  client(port).prompt(dir, 'turn three').catch(() => {});
  setInterval(() => {}, 1 << 30);
  await new Promise(() => {});
}

const out = process.argv[2];
if (!out) throw new Error('usage: node packed.mjs OUT.spindle');
for (const tool of ['cargo', 'rustc']) {
  assert.equal(spawnSync(tool, ['-V']).error?.code, 'ENOENT', `${tool} is on PATH: this runs with no Rust toolchain`);
}

// The model: replies in order; `held` keeps a request open, unanswered.
const replies = [];
const requests = [];
let arrived = () => {};
const model = http.createServer((request, response) => {
  let body = '';
  request.on('data', (chunk) => { body += chunk; });
  request.on('end', () => {
    requests.push(body);
    arrived();
    const reply = replies.shift() ?? text('(script ended)');
    if (reply === 'held') return;
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    response.end(sse(reply, requests.length));
  });
});
await new Promise((resolve) => model.listen(0, '127.0.0.1', resolve));
const { port } = model.address();
const root = fs.mkdtempSync(join(tmpdir(), 'spindle-packed-'));
const dir = join(root, 'session');

// A turn, then reopened by another client (the app started again) for the next.
let app = client(port);
await app.create(dir, PROVIDER);
replies.push(text('reply one'));
assert.equal((await app.prompt(dir, 'turn one')).stopped.complete, true);
await app.close();
app = client(port);
assert.ok((await app.status(dir)).head > 0, 'reopened with its history');
replies.push(text('reply two'));
assert.equal((await app.prompt(dir, 'turn two')).stopped.complete, true);
assert.match(requests.at(-1), /reply one/, 'the reopened session carries its conversation');
await app.close();

// An owner killed with its request on the way: whether the model took it is unknown.
replies.push('held');
const sent = new Promise((resolve) => { arrived = resolve; });
const owner = spawn(process.execPath, [fileURLToPath(import.meta.url), '--owner', dir, String(port)], { stdio: 'inherit' });
const ended = new Promise((resolve) => owner.once('exit', resolve));
// (An owner that ends by itself never sent: the test fails, not waits.)
await Promise.race([sent, ended.then((code) => { throw new Error(`the owner exited (${code}) before sending`); })]);
owner.kill('SIGKILL');
await ended;
// (A killed owner's lock is taken over where the platform proves the process gone: Linux.)
if (process.platform !== 'linux') fs.rmSync(join(dir, 'store', 'authority.sqlite.lock'), { force: true });
const asked = requests.length;
app = client(port);
await assert.rejects(app.resume(dir), (error) => error.kind === 'failed', 'resuming does not send an unknown request again');
assert.equal((await app.recover(dir)).wake.work, 'blocked');
assert.equal((await app.status(dir)).activity, 'blocked', 'an unknown outcome waits for a person');
assert.equal(requests.length, asked, 'nothing was sent by reopening or resuming');
replies.push(text('reply three'));
assert.equal((await app.retry(dir)).stopped.complete, true);
assert.equal(requests.length, asked + 1, 'a retry sends it once');

// Moved out: the bundle carries the session on; this copy no longer opens.
let bundle = join(root, 'from-package.spindle');
fs.writeFileSync(bundle, await app.exportSession(dir, { keep: false }));
const moved = requests.length;
await assert.rejects(app.prompt(dir, 'after the move'), /moved elsewhere/, 'a session moved out takes no turn here');
assert.equal(requests.length, moved, 'and sends nothing');
await app.close();
let hosts = 'the package';

// A native spindle continues it, and moves it out again.
if (process.env.SPINDLE_BIN) {
  const home = join(root, 'home');
  const env = { ...process.env, HOME: home, DEXT_HOME: join(home, '.dext') };
  fs.mkdirSync(env.DEXT_HOME, { recursive: true });
  fs.writeFileSync(join(env.DEXT_HOME, 'providers.json'), JSON.stringify(catalogAt(port)));
  const host = new StdioClient({ binary: process.env.SPINDLE_BIN, env, stderr: 'ignore' });
  const there = join(root, 'native');
  await host.importSession(there, bundle);
  replies.push(text('reply four'));
  assert.equal((await host.prompt(there, 'turn four')).stopped.complete, true);
  for (const said of ['turn one', 'reply one', 'turn two', 'reply two', 'turn three', 'reply three']) {
    assert.ok(requests.at(-1).includes(said), `the native host's request carries "${said}"`);
  }
  bundle = join(root, 'from-native.spindle');
  await host.exportSession(there, bundle);
  await host.close();
  hosts += ', then a native spindle';
}
fs.copyFileSync(bundle, out);
model.close();
fs.rmSync(root, { recursive: true, force: true });
console.log(`packed passed: installed from a tarball with no Rust toolchain, a session took turns across a reopening, kept an interrupted request unknown (resent only by a retry, once) and moved out through ${hosts}; its bundle is ${out}`);
process.exit(0);
