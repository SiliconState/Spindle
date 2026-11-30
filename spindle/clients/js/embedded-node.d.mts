// Types for embedded-node.mjs.
import type { EmbeddedClient, EmbeddedOptions } from './embedded.mjs';
import type { Runtime } from './runtime.mjs';

export { EmbeddedClient, bundleFacts, remoteRunner, SpindleError } from './embedded.mjs';
export { createRuntime } from './runtime.mjs';
export type { Runtime } from './runtime.mjs';

/** A runtime of the package in Node: `glue` is the path of its spindle_embed.js, its
 * wasm beside it (default: the package's own); `module` (another runtime's) spares
 * compiling it again. */
export declare function nodeRuntime(glue?: string, options?: { module?: WebAssembly.Module }): Promise<Runtime>;

/** An EmbeddedClient over directories, on `runtime`. */
export declare function nodeClient(
  options: Omit<EmbeddedOptions, 'wasm' | 'storage' | 'storageOptions' | 'fs' | 'platform' | 'resolveDir'> & {
    runtime: Runtime;
    journal?: 'wal' | 'delete';
  },
): EmbeddedClient;
