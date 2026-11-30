// The embedded client in Node or Electron, with sessions in directories: makes a
// runtime of the package's glue (the one browsers run, runtime.mjs), gives its storage
// node:fs and resolves `dir`s as StdioClient resolves them.
import fs from 'node:fs';
import { hostname } from 'node:os';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { EmbeddedClient } from './embedded.mjs';
import { createRuntime } from './runtime.mjs';

export { EmbeddedClient, bundleFacts, remoteRunner, SpindleError } from './embedded.mjs';
export { createRuntime } from './runtime.mjs';

function started(pid) {
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    return stat.slice(stat.lastIndexOf(')') + 2).split(/\s+/)[19];
  } catch { return null; }
}

function ownerNote() {
  if (process.platform === 'linux') {
    try {
      const boot = fs.readFileSync('/proc/sys/kernel/random/boot_id', 'utf8').trim();
      const namespace = fs.readlinkSync('/proc/self/ns/pid');
      const start = started(process.pid);
      if (boot && namespace && start) return `pid ${process.pid} on ${hostname()} boot ${boot} ns ${namespace} start ${start}`;
    } catch { /* Without a namespace identity, lock takeover stays disabled. */ }
  }
  return `pid ${process.pid} on ${hostname()}`;
}

/** A missing process or a reused PID proves this exact owner is gone. */
function alive(pid, start) {
  try {
    process.kill(pid, 0);
    const now = started(pid);
    return !now || now === start;
  } catch (error) {
    return error?.code !== 'ESRCH';
  }
}

/** A runtime of the package in Node: `glue` is the path of its spindle_embed.js, its
 * wasm (spindle_embed_bg.wasm) beside it (default: the package's own, which a kit or an
 * installed package keeps in web/ beside these clients). One runtime serves any number
 * of clients; `module` (another runtime's) spares compiling the wasm again. */
export async function nodeRuntime(glue = fileURLToPath(new URL('../web/spindle_embed.js', import.meta.url)), { module } = {}) {
  const path = resolve(glue);
  return createRuntime({
    glue: pathToFileURL(path),
    module: module ?? WebAssembly.compile(fs.readFileSync(path.replace(/\.js$/, '_bg.wasm'))),
  });
}

/** An EmbeddedClient over directories (`storage: 'node'`) on `runtime` (`nodeRuntime`);
 * other options as its own.
 * Linux lock notes bind boot, PID namespace and process start time for safe stale-owner
 * takeover. Ambiguous owners and platforms without that evidence remain refused. */
export function nodeClient({ runtime, journal = 'wal', ...options }) {
  const { wasm } = runtime;
  wasm.setProcessCheck?.(alive);
  return new EmbeddedClient({
    wasm,
    storage: 'node',
    storageOptions: { journal, note: ownerNote() },
    fs,
    platform: process.platform,
    resolveDir: (dir) => resolve(dir),
    ...options,
  });
}
