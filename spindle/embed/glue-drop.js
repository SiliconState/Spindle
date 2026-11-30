/** Lets go of this module's instance and the views of its memory (runtime.mjs `drop`: a
 * fresh copy of this module takes over, as an app that rested gives a grown instance's
 * memory back). Nothing in this module is used after. Appended to wasm-bindgen's web
 * glue by embed/glue.sh. */
export function __spindleDrop() {
    wasm = undefined;
    wasmInstance = undefined;
    wasmModule = undefined;
    cachedDataViewMemory0 = null;
    cachedUint8ArrayMemory0 = null;
}
