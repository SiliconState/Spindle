// Types for runtime.mjs.

/** A running copy of the embedded package: its glue over an instance of its wasm. */
export interface Runtime {
  /** What EmbeddedClient takes as `wasm`. */
  readonly wasm: unknown;
  /** The package's wasm, compiled: a fresh runtime of it compiles nothing again. */
  readonly module: WebAssembly.Module;
  /** The instance's memory (null once dropped). */
  readonly memory: WebAssembly.Memory | null;
  /** Lets go of the instance; nothing made of this runtime may be used after (close
   * its clients first). */
  drop(): void;
}

/** A runtime of the package: `glue` is the address of its spindle_embed.js (absolute),
 * `module` its wasm compiled, or a promise of that (default: the spindle_embed_bg.wasm
 * beside the glue, fetched and compiled; in Node, use embedded-node.mjs `nodeRuntime`). */
export declare function createRuntime(options: {
  glue: URL | string;
  module?: WebAssembly.Module | Promise<WebAssembly.Module>;
}): Promise<Runtime>;
