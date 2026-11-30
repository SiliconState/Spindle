// A running copy of the embedded package: its wasm-bindgen glue (`--target web`, the one
// module browsers, Node and Electron run; embed/glue.sh makes it) over an instance of its
// wasm. The glue keeps one instance to itself and a module is never unloaded, so each
// runtime takes a copy of the glue of its own (the same file under an address of its
// own). Wasm memory only grows: an app whose sessions rest gives a grown instance's
// memory back by making a fresh runtime of the same compiled module and dropping the
// old one (sessions are in storage, so nothing is lost).

// Counted once for the whole realm, whichever copy of this module asks (an app may hold
// two): two runtimes under one address would be one instance, and dropping either would
// take the other's with it.
const copies = (globalThis[Symbol.for('spindle.runtime.copies')] ??= { made: 0 });

/** A runtime of the package. `glue`: the address of its spindle_embed.js (a URL, or an
 * absolute one's text). `module`: its wasm compiled (a WebAssembly.Module, or a promise
 * of one); every runtime made of it shares the compiled code. Without one, the wasm
 * beside the glue (spindle_embed_bg.wasm) is fetched and compiled, while the glue loads
 * (a browser; Node's fetch reads no files: embedded-node.mjs `nodeRuntime` reads it).
 * Returns `{wasm, module, memory, drop()}`: `wasm` is what EmbeddedClient takes;
 * `memory` the instance's (null once dropped); `drop()` lets go of the instance, after
 * which nothing made of this runtime may be used (close its clients first). */
export async function createRuntime({ glue, module }) {
  const address = new URL(glue);
  if (!module) {
    // Beside the glue, under the same query (an app's version mark, say).
    const beside = new URL(address);
    beside.pathname = beside.pathname.replace(/\.js$/, '_bg.wasm');
    module = fetch(beside).then((response) => {
      if (!response.ok) throw new Error(`${beside} answered ${response.status}: the package's wasm belongs beside its glue`);
      return response.arrayBuffer();
    }, (error) => {
      throw new Error(`the package's wasm at ${beside} could not be fetched (${error.message}); in Node, nodeRuntime (embedded-node.mjs) reads it`, { cause: error });
    }).then((bytes) => WebAssembly.compile(bytes));
  }
  address.searchParams.set('runtime', String(++copies.made));
  const [wasm, compiled] = await Promise.all([import(address.href), module]);
  // Instantiated at once: the module is compiled already, and where the package runs (a
  // worker, Node) nothing forbids it; Node takes some 25 ms longer over the async way.
  let { memory } = wasm.initSync({ module: compiled });
  return {
    wasm,
    module: compiled,
    get memory() { return memory; },
    drop() {
      memory = null;
      wasm.__spindleDrop();
    },
  };
}
