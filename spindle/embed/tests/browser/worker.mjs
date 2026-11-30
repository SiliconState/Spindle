// One worker's embedded client over OPFS, driven by the page: each message is an
// action, answered with its result (or the error's kind and message).
import { EmbeddedClient } from '../clients/embedded.mjs';
import { createRuntime } from '../clients/runtime.mjs';
import { openOpfsPool } from '../clients/opfs.mjs';
import { KEY, call, catalog, scriptedFetch, text } from '../scripted.mjs';

// The package, running: its glue, and its wasm beside it.
const { wasm } = await createRuntime({ glue: new URL('../glue/spindle_embed.js', import.meta.url) });
let client = null;
const fetch = scriptedFetch([]);
const open = () => {
  client ??= new EmbeddedClient({
    wasm, storage: 'opfs', pool: () => openOpfsPool({ slots: 24 }), catalog: catalog(),
    credentials: async () => ({ authorization: `Bearer ${KEY}` }), fetch,
  });
  return client;
};

const actions = {
  async create({ dir }) {
    const c = open();
    await c.create(dir, 'fake');
    fetch.replies = [call('write_file', { path: 'a.txt', content: 'hello from opfs' }), text('done')];
    return { head: (await c.prompt(dir, 'write a file')).head };
  },
  async status({ dir }) {
    const status = await open().status(dir);
    return { head: status.head, complete: status.complete };
  },
  async reopen({ dir }) {
    const c = open();
    for (let at = 0; at < 80; at++) {
      await c.closeSession(dir);
      const [status, files] = await Promise.all([c.status(dir), c.files(dir)]);
      if (!status.complete || !files.files.some((file) => file.path === 'a.txt')) throw new Error(`reopen ${at} lost the session`);
    }
    return { count: 80 };
  },
  async read({ dir, path }) { return { text: new TextDecoder().decode(await open().read(dir, path)) }; },
  async prompt({ dir }) {
    fetch.replies = [text('second turn')];
    return { head: (await open().prompt(dir, 'again')).head };
  },
  async export({ dir }) {
    const c = open();
    const bytes = await c.exportSession(dir);
    // A move in two steps: the bundle kept (handed to the page), then this copy sealed.
    await c.sealSession(dir, { expectedHead: c.checkBundle(bytes).head, expectedState: c.checkBundle(bytes).sourceState });
    let binary = '';
    for (const byte of bytes) binary += String.fromCharCode(byte);
    return { size: bytes.length, base64: btoa(binary) };
  },
  async import({ dir, base64 }) {
    const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
    const status = await open().importSession(dir, bytes);
    return { head: status.head, imported: status.imported };
  },
  // A session with free pages (made under Node beside the page, when it could be):
  // imported into OPFS, then compacted there, and still the same session.
  async compact({ dir }) {
    const found = await self.fetch(new URL('./fragmented.spindle', import.meta.url)).catch(() => null);
    if (!found?.ok) return { skipped: true };
    const c = open();
    const imported = await c.importSession(dir, new Uint8Array(await found.arrayBuffer()));
    const before = await c.files(dir);
    const compacted = await c.compactSession(dir);
    const status = await c.status(dir);
    const files = await c.files(dir);
    const again = await c.compactSession(dir);
    return {
      importedHead: imported.head, head: status.head, before: compacted.before, after: compacted.after, stores: compacted.stores,
      sameFiles: JSON.stringify(before.files) === JSON.stringify(files.files), againBefore: again.before, againAfter: again.after,
      text: new TextDecoder().decode(await c.read(dir, 'notes.md')),
    };
  },
  // The pool by itself: it grows past its opening count, removes a tree, and a later
  // opening finds every slot a grow added (with the files they hold).
  async pool({ phase }) {
    const writer = (pool) => (path, text) => {
      const fd = pool.openSync(path, 'w+');
      const bytes = new TextEncoder().encode(text);
      pool.writeSync(fd, bytes, 0, bytes.length, 0);
      pool.fsyncSync(fd);
    };
    // A pool kept small (no growth of its own): full says so, grows as asked.
    const pool = await openOpfsPool({ directory: 'pool-test', slots: 2, lowWater: 0 });
    try {
      const write = writer(pool);
      if (phase === 'reopen') return { free: pool.free, kept: pool.readFileSync('/keep/a'), gone: pool.existsSync('/t') };
      write('/keep/a', 'kept');
      write('/t/x', '1');
      let full = null;
      try { write('/t/y', '2'); } catch (error) { full = error.code; }
      await pool.grow(3);
      write('/t/y', '2');
      write('/t/z/w', '3');
      const before = pool.free;
      let notDir = null;
      try { pool.rmSync('/t'); } catch (error) { notDir = error.code; }
      pool.rmSync('/t', { recursive: true });
      // A pool left to itself grows in the real OPFS once its slots run low (between
      // the files a step names), ahead of the next file.
      const growing = await openOpfsPool({ directory: 'pool-grow', slots: 2 });
      let grew;
      try {
        const name = writer(growing);
        name('/a', '1');
        name('/b', '2');
        for (const until = Date.now() + 10_000; growing.free < 1 && Date.now() < until;) await new Promise((done) => setTimeout(done, 20));
        grew = growing.free;
        name('/c', '3');
      } finally {
        growing.close();
      }
      return { full, before, notDir, after: pool.free, gone: !pool.existsSync('/t'), kept: pool.readFileSync('/keep/a'), grew };
    } finally {
      pool.close();
    }
  },
  async close() {
    await client?.close();
    client = null;
    return {};
  },
};

self.onmessage = async ({ data }) => {
  try {
    self.postMessage({ id: data.id, ok: true, ...(await actions[data.action](data)) });
  } catch (error) {
    self.postMessage({ id: data.id, ok: false, kind: error.kind ?? error.name, message: String(error.message ?? error) });
  }
};
self.postMessage({ ready: true });
