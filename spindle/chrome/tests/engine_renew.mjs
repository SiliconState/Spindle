// A grown wasm instance gives its memory back, again and again (a Node test of the
// renewal the engine worker does, engine-worker.mjs `renewEngine`, on the runtime both
// share: clients/js/runtime.mjs). One session in a directory goes through every round:
// a client on the current runtime takes a turn of it, the instance is grown by 64 MiB it
// touched, the client closes, a fresh runtime of the same compiled module takes over and
// the old one is dropped. Each time the old instance's memory goes back (the process's
// resident memory falls by more than 48 MiB), the fresh instance starts small, and after
// the last round nothing of the earlier runtimes is still held; the session has every
// turn, in order.
//
// usage: node --expose-gc chrome/tests/engine_renew.mjs GLUE_DIR
//   (GLUE_DIR: a build's web/, or embed/glue.sh's output for the package's wasm)
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { nodeClient, nodeRuntime } from '../../clients/js/embedded-node.mjs';
import { catalog, scriptedFetch, text } from '../../embed/tests/scripted.mjs';

const from = process.argv[2];
if (!from || !global.gc) throw new Error('usage: node --expose-gc engine_renew.mjs GLUE_DIR');
const glue = join(from, 'spindle_embed.js');
const root = fs.mkdtempSync(join(tmpdir(), 'spindle-renew-'));
const dir = join(root, 'session');
const ROUNDS = 4;
const GROWN = 64 * 1024 * 1024;
const MiB = (bytes) => Math.round(bytes / 1048576);

const resident = () => process.memoryUsage().rss;
async function settle() {
  for (let i = 0; i < 10; i++) {
    global.gc();
    await new Promise((done) => setTimeout(done, 30));
  }
}

/** One round on `runtime`: a turn of the session, the instance grown and touched, the
 * client closed. Returns how large the instance grew. */
async function turnAndGrow(runtime, round) {
  const client = nodeClient({ runtime, catalog: catalog(), fetch: scriptedFetch([text(`reply ${round}`)]), credentials: async () => ({}) });
  if (round === 0) await client.create(dir, 'fake');
  assert.equal((await client.prompt(dir, `turn ${round}`)).stopped.complete, true);
  runtime.memory.grow(GROWN / 65536);
  new Uint8Array(runtime.memory.buffer).fill(1, runtime.memory.buffer.byteLength - GROWN);
  const grown = runtime.memory.buffer.byteLength;
  await client.close();
  return grown;
}

let runtime = await nodeRuntime(glue);
const { module } = runtime;
let largest = 0;
const rested = [];
let report = '';
for (let round = 0; round < ROUNDS; round++) {
  const before = resident();
  const grown = await turnAndGrow(runtime, round);
  largest = Math.max(largest, grown);
  await settle();
  const peak = resident();
  assert.ok(peak - before > 48 * 1024 * 1024, `round ${round}: the instance holds its memory (${MiB(peak - before)} MiB)`);
  // Renewed as the engine does it: the fresh one first, then the old one let go.
  const fresh = await nodeRuntime(glue, { module });
  runtime.drop();
  assert.equal(runtime.memory, null, 'a dropped runtime holds no memory');
  runtime = fresh;
  await settle();
  const after = resident();
  assert.ok(peak - after > 48 * 1024 * 1024, `round ${round}: its memory went back: ${MiB(peak)} MiB, then ${MiB(after)} MiB`);
  assert.ok(runtime.memory.buffer.byteLength < grown, `round ${round}: the fresh instance starts small`);
  rested.push(after);
  report += `${round ? ', ' : ''}${MiB(peak)} -> ${MiB(after)}`;
}
// Nothing of the earlier runtimes is kept: at rest after the last round much as after the
// first (three kept instances would be some 190 MiB more).
assert.ok(rested.at(-1) - rested[0] < 48 * 1024 * 1024, `no runtime is retained: at rest ${rested.map(MiB).join(', ')} MiB`);
assert.equal(runtime.module, module, 'every runtime is of the one compiled module');

// The session went through every renewal whole.
const last = nodeClient({ runtime, catalog: catalog(), fetch: scriptedFetch([]), credentials: async () => ({}) });
const said = (await last.history(dir)).messages.flatMap((message) => message.content ?? []).map((block) => block.text).filter(Boolean);
assert.deepEqual(said, Array.from({ length: ROUNDS }, (_, round) => [`turn ${round}`, `reply ${round}`]).flat());
await last.close();
fs.rmSync(root, { recursive: true, force: true });
console.log(`engine-renew passed: ${ROUNDS} renewals of a ${MiB(largest)} MiB instance (resident memory ${report} MiB), fresh ones at ${MiB(runtime.memory.buffer.byteLength)} MiB, one session kept through all of them`);
