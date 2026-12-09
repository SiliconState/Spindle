// A fault raised in the wasm Linux's kernel never goes back into it (user.mjs `call`),
// with no image: a stand-in kernel enters a stand-in program the way the real one does
// (its `user.call` import; the program's syscalls are the kernel's exports, called
// straight from the program), so the stacks are V8's own. A trap in the program ends its
// process (`call` returns, as before); kernel code trapping, or an import it called
// throwing, ends the machine with where (a KernelFault out of the worker) instead of the
// kernel going on half way through something: a 2026-12-02 run hung 60 s after a trap
// in the 9p interrupt handler ("scheduling while atomic", then an RCU stall). Also the
// real stack of that trap, classified. Given an image (build-image.sh's dist, as
// wasm_linux_python.mjs takes it), also a real machine, one of whose tasks says the
// kernel faulted (task.mjs's message): the machine ends saying so, the command it cut
// off runs again on a fresh one, and cut off again it fails saying why.
//
// usage: node chrome/tests/wasm_linux_fault.mjs [DIST V86_WASM]
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { nodePlatform } from '../wasm-linux/machine.mjs';
import { WasmLinux } from '../wasm-linux/runner.mjs';
import { KernelFault, faultLine, kernelFault, userImports } from '../wasm-linux/user.mjs';
import { FS } from '../wasm-linux/v86/lib/filesystem.js';
import { contentSize, zstdDecoder } from '../wasm-linux/zstd.mjs';

// (module $kernel
//   (import "user" "call" (func $call))
//   (import "test" "throws" (func $throws))
//   (memory (export "memory") 1)
//   (func $fault_here (unreachable))
//   (func $syscall (export "syscall") (param $nr i32) (param i32 i32 i32 i32 i32 i32) (result i32)
//     (if (i32.eq (local.get $nr) (i32.const 1)) (then (call $fault_here)))
//     (if (i32.eq (local.get $nr) (i32.const 2)) (then (call $throws)))
//     (i32.const 0))
//   (func $get_thread_area (export "get_thread_area") (result i32) (i32.const 0))
//   (func $copy_siginfo (export "copy_siginfo") (param i32) (result i32) (i32.const 0))
//   (func $enter (export "enter") (call $call)))
const KERNEL = 'AGFzbQEAAAABGARgAABgB39/f39/f38Bf2AAAX9gAX8BfwIbAgR1c2VyBGNhbGwAAAR0ZXN0BnRocm93cwAAAwYFAAECAwAFAwEAAQc9BQZtZW1vcnkCAAdzeXNjYWxsAAMPZ2V0X3RocmVhZF9hcmVhAAQMY29weV9zaWdpbmZvAAUFZW50ZXIABgotBQMAAAsYACAAQQFGBEAQAgsgAEECRgRAEAELQQALBABBAAsEAEEACwQAEAALAG8EbmFtZQAHBmtlcm5lbAFKBwAEY2FsbAEGdGhyb3dzAgpmYXVsdF9oZXJlAwdzeXNjYWxsBA9nZXRfdGhyZWFkX2FyZWEFDGNvcHlfc2lnaW5mbwYFZW50ZXICEwcAAAEAAgADAQACbnIEAAUABgA=';
// (module $program
//   (import "env" "memory" (memory 1 1 shared))
//   (import "linux" "syscall" (func $syscall (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
//   (table (export "__indirect_function_table") 1 funcref)
//   (func $start (export "_start")
//     (if (i32.eqz (i32.load (i32.const 0))) (then (unreachable)))
//     (drop (call $syscall (i32.load (i32.const 0)) (i32.const 0) (i32.const 0) (i32.const 0)
//       (i32.const 0) (i32.const 0) (i32.const 0)))))
const PROGRAM = 'AGFzbQEAAAABDwJgB39/f39/f38Bf2AAAAIgAgNlbnYGbWVtb3J5AgMBAQVsaW51eAdzeXNjYWxsAAADAgEBBAQBcAABByYCGV9faW5kaXJlY3RfZnVuY3Rpb25fdGFibGUBAAZfc3RhcnQAAQoiASAAQQAoAgBFBEAAC0EAKAIAQQBBAEEAQQBBAEEAEAAaCwApBG5hbWUACAdwcm9ncmFtARECAAdzeXNjYWxsAQVzdGFydAIFAgAAAQA=';

const kernelModule = new WebAssembly.Module(Buffer.from(KERNEL, 'base64'));
const programModule = new WebAssembly.Module(Buffer.from(PROGRAM, 'base64'));

/** How many JS frames deep the stand-in kernel's import throws (`deep`). */
let depth = 0;
function deep(frames) {
  if (frames > 0) return deep(frames - 1) + 1;
  throw new TypeError('an import the kernel called failed');
}

/** A task whose program, entered by the kernel, does `mode` (the word at its address 0):
 * 0 traps in itself, 1 makes a syscall the kernel traps in, 2 one where an import the
 * kernel calls throws, 3 one that returns (then _start returns: no exit). Returns what
 * entering it did: 'returned' (the kernel goes on to end the process) or the error. */
function enter(mode) {
  const memory = new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true });
  new Int32Array(memory.buffer)[0] = mode;
  let kernel = null;
  const user = userImports(new WebAssembly.Memory({ initial: 1 }), () => kernel, { module: programModule, memory, maximum: 1 });
  kernel = new WebAssembly.Instance(kernelModule, {
    user: user.imports,
    test: { throws() { deep(depth); } },
  });
  user.prepare();
  try {
    kernel.exports.enter();
    return 'returned';
  } catch (error) {
    return error;
  }
}

// The program's own trap, and its _start returning: its process ends, the kernel goes on.
assert.equal(enter(0), 'returned');
assert.equal(enter(3), 'returned');
// Kernel code trapping under the program's syscall: out of the worker, saying where.
const trapped = enter(1);
assert.ok(trapped instanceof KernelFault, String(trapped?.stack ?? trapped));
assert.equal(trapped.message, 'the kernel faulted (RuntimeError: unreachable) in fault_here < syscall');
// An import the kernel called throwing (its frames are JS, the kernel's are next).
const thrown = enter(2);
assert.ok(thrown instanceof KernelFault, String(thrown?.stack ?? thrown));
assert.match(thrown.message, /^the kernel faulted \(TypeError: an import the kernel called failed\) in syscall, thrown at wasm_linux_fault\.mjs:\d+:\d+$/);
// One thrown 20 JS frames down, past the 10 V8 keeps unless told: still the kernel's.
Error.stackTraceLimit = 10;
depth = 20;
const deepFault = enter(2);
depth = 0;
assert.ok(deepFault instanceof KernelFault, `a deep import's throw is the kernel's: ${String(deepFault?.stack ?? deepFault)}`);
assert.match(deepFault.message, /^the kernel faulted \(TypeError: an import the kernel called failed\) in syscall, thrown at wasm_linux_fault\.mjs:\d+:\d+$/);

// The trap of 2026-12-02, as V8 gave it (the program `rg`; the 9p device's interrupt
// taken in its syscall), with the kernel's stack where it entered the program.
const incident = {
  name: 'RuntimeError',
  message: 'memory access out of bounds',
  stack: `RuntimeError: memory access out of bounds
    at vmlinux.o.autoremove_wake_function (wasm://wasm/vmlinux.o-01895292:wasm-function[2126]:0x7fa3a)
    at vmlinux.o.__wake_up_common (wasm://wasm/vmlinux.o-01895292:wasm-function[2153]:0x80563)
    at vmlinux.o.__wake_up_common_lock (wasm://wasm/vmlinux.o-01895292:wasm-function[2136]:0x7ff76)
    at vmlinux.o.__wake_up (wasm://wasm/vmlinux.o-01895292:wasm-function[2137]:0x7ff9a)
    at vmlinux.o.p9_client_cb (wasm://wasm/vmlinux.o-01895292:wasm-function[17862]:0x469429)
    at vmlinux.o.req_done (wasm://wasm/vmlinux.o-01895292:wasm-function[17948]:0x4700cb)
    at vmlinux.o.vring_interrupt (wasm://wasm/vmlinux.o-01895292:wasm-function[11141]:0x2ba12a)
    at vmlinux.o.__handle_irq_event_percpu (wasm://wasm/vmlinux.o-01895292:wasm-function[2562]:0x95c5d)
    at vmlinux.o.handle_irq_event_percpu (wasm://wasm/vmlinux.o-01895292:wasm-function[2565]:0x95e38)
    at vmlinux.o.handle_irq_event (wasm://wasm/vmlinux.o-01895292:wasm-function[2566]:0x95eba)`,
};
const kernelStack = `Error
    at Object.call (file:///spindle/chrome/wasm-linux/user.mjs:262:13)
    at vmlinux.o.task_entry_inner (wasm://wasm/vmlinux.o-01895292:wasm-function[1200]:0x5a1b2)`;
assert.equal(kernelFault(incident, kernelStack),
  'the kernel faulted (RuntimeError: memory access out of bounds) in autoremove_wake_function < __wake_up_common < __wake_up_common_lock');
// The same trap in the program's own code is the program's.
assert.equal(kernelFault({ ...incident, stack: incident.stack.replaceAll('vmlinux.o-01895292', 'rg-5a5a5a5a') }, kernelStack), null);
// The same trap in the kernel's own work (no program under it, a sh's task between
// its programs, 2026-12-02 too): out of task.mjs in the same line.
assert.equal(faultLine(incident),
  'the kernel faulted (RuntimeError: memory access out of bounds) in autoremove_wake_function < __wake_up_common < __wake_up_common_lock');
assert.equal(faultLine(new Error('a JavaScript failure')), null);
// In an import (a device's, the worker's): where in the extension's files it threw.
assert.equal(faultLine({ name: 'TypeError', message: 'x is undefined', stack: `TypeError: x is undefined
    at Object.notify (chrome-extension://abcdefghijklmnop/wasm-linux/virtio.mjs:120:7)
    at vmlinux.o.vm_notify (wasm://wasm/vmlinux.o-01895292:wasm-function[11140]:0x2ba000)
    at vmlinux.o.virtqueue_notify (wasm://wasm/vmlinux.o-01895292:wasm-function[11139]:0x2b9f00)` }),
  'the kernel faulted (TypeError: x is undefined) in vm_notify < virtqueue_notify, thrown at virtio.mjs:120:7');
// A frame with no function name (`at FILE:LINE:COLUMN`) says as much.
assert.match(faultLine({ name: 'Error', message: 'y', stack: `Error: y
    at chrome-extension://abcdefghijklmnop/wasm-linux/imports.mjs:33:9
    at vmlinux.o.f (wasm://wasm/vmlinux.o-01895292:wasm-function[1]:0x1)` }), /, thrown at imports\.mjs:33:9$/);
// A stack that does not say (another engine's format, or none): as before, the program's.
assert.equal(kernelFault(incident, 'Error\n    call@file:///user.mjs:262:13'), null);
assert.equal(kernelFault({ name: 'Error', message: 'x' }, kernelStack), null);

const done = 'a program\'s trap ends its process; a fault in the kernel (a trap, an import throwing) ends the machine, saying where';
if (!process.argv[2]) {
  console.log(`wasm-linux-fault passed: ${done}`);
  process.exit(0);
}

// A real machine. Its image's files as the extension's storage gives them.
const dist = resolve(process.argv[2]);
const decode = await zstdDecoder(readFileSync(resolve(process.argv[3] ?? new URL('../linux/dist/v86.wasm', import.meta.url).pathname)));
const unpack = (bytes, size) => new Uint8Array(decode(size ?? contentSize(bytes), bytes));
const held = new Map();
const root = new FS({
  async read(sha256, offset, count, size) {
    if (!held.has(sha256)) {
      const bytes = new Uint8Array(readFileSync(`${dist}/flat/${sha256}`));
      held.set(sha256, sha256.endsWith('.zst') ? unpack(bytes, size) : bytes);
    }
    return held.get(sha256).subarray(offset, offset + count);
  },
  async cache(sha256, data) {
    held.set(sha256, data);
  },
  uncache(sha256) {
    held.delete(sha256);
  },
});
root.load_from_json(JSON.parse(readFileSync(`${dist}/fs.json`, 'utf8')));
// The machine hears its tasks' workers here: the newest one's (a task the command
// started) is told what task.mjs tells it of a KernelFault.
const real = await nodePlatform();
const hearing = [];
const platform = {
  ...real,
  spawn(name) {
    const worker = real.spawn(name);
    return { ...worker, onMessage: (handle) => { hearing.push(handle); worker.onMessage(handle); } };
  },
};
const FAULT = 'the kernel faulted (RuntimeError: memory access out of bounds) in autoremove_wake_function < __wake_up_common < __wake_up_common_lock';
/** The machine's end for that: `task NAME (PID) failed: ` and the fault. */
const faultEnd = (prefix, suffix = '') => new RegExp(`^${prefix}task .+ \\(\\d+\\) failed: ${FAULT.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}${suffix}$`);
const statuses = [];
let log = '';
const linux = new WasmLinux({
  kernel: unpack(new Uint8Array(readFileSync(`${dist}/vmlinux.wasm.zst`))),
  platform,
  root,
  log: (text) => {
    log += text;
  },
  onStatus: (state, detail) => statuses.push({ state, detail }),
});
let next = 0;
const run = (command) => linux.run({ id: ++next, session: `f${next}`, command, timeoutS: 60, files: [], links: [], directories: [], stopped: false, sent: false }, async () => new Map());
const show = (result) => `${JSON.stringify(result)}\n${JSON.stringify(statuses)}\n--\n${log.slice(-1200)}`;
/** Runs `command`, its machine faulting (as above) once the command has had `after` ms,
 * `times` times over (each machine it runs on). */
async function faulted(command, times, after = 700) {
  let faults = 0;
  const booted = linux.boots;
  const result = run(command);
  const fault = async () => {
    await new Promise((resolve) => setTimeout(resolve, after));
    hearing.at(-1)({ type: 'error', message: FAULT });
  };
  await fault();
  faults += 1;
  while (faults < times) {
    // The fresh machine up (each fault boots one), and the command on it.
    while (linux.boots < booted + faults) await new Promise((resolve) => setTimeout(resolve, 20));
    await fault();
    faults += 1;
  }
  return result;
}

const first = await run('echo up');
assert.equal(first.output, 'up\n', show(first));
assert.equal(linux.boots, 1);
const started = Date.now();
const again = await faulted('sleep 2; echo ran', 1);
const againMs = Date.now() - started;
assert.ok(again.success, show(again));
assert.equal(again.output, 'ran\n', show(again));
assert.equal(linux.boots, 2, show(again));
// Its 2 s and a boot, not a stuck machine's minute.
assert.ok(againMs < 15_000, `${againMs} ms: ${show(again)}`);
const ended = statuses.filter(({ state }) => state === 'ended');
assert.equal(ended.length, 1, show(again));
assert.match(ended[0].detail, faultEnd(''), show(again));
const twice = await faulted('sleep 2; echo never', 2);
assert.equal(twice.success, false, show(twice));
assert.equal(twice.output, '', show(twice));
assert.match(twice.failure, faultEnd('the wasm Linux ended: ', '; it was restarted'), show(twice));
// It ran on the machine the first fault left and a fresh one; none since.
assert.equal(linux.boots, 3, show(twice));
// The next command runs as ever, on another fresh machine.
const after = await run('echo still');
assert.equal(after.output, 'still\n', show(after));
assert.equal(linux.boots, 4, show(after));
linux.restart('done');
console.log(`wasm-linux-fault passed: ${done}; a machine whose task faulted ended, its command ran again (${againMs} ms in all), and cut off twice said why`);
process.exit(0);
