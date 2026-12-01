// What the panel and the engine share: the channel they talk over and the extension's
// IndexedDB (provider keys, the provider catalog, the thread index, and the file each
// moved thread went into). Both belong to this extension's origin: no web page can
// reach them.
export const CHANNEL = 'spindle-engine';
/** Requests for the engine go on a channel only it listens to, and each page's answers
 * on one of that page's own: a large answer (an export, a file, a history) is copied to
 * the page that asked, not to every open panel and preview tab. Events stay on CHANNEL. */
export const REQUESTS = `${CHANNEL}:requests`;
export const answersFor = (page) => `${CHANNEL}:answers:${page}`;

/** The browser Linux's saved state for an image, in OPFS `linux/` (linux-worker.mjs saves
 * it and resumes from it; the background looks for it after an install or update). The
 * machine's devices are in its name: a state saved with others is not resumed. */
export const linuxStateName = (identity) => `state-${identity}-net1`;

/** Whether a secret (a key, a token, a sign-in code) may go to `url` (a URL): over
 * HTTPS, or to this computer's own addresses (127.0.0.0/8 and ::1, as URL writes them;
 * localhost), so no one on the network can read it. */
export const keepsSecrets = (url) => url.protocol === 'https:' || url.hostname === '[::1]'
  || /^127(\.\d+){3}$/.test(url.hostname) || url.hostname === 'localhost' || url.hostname.endsWith('.localhost');

const STORES = ['kv', 'keys', 'threads', 'bundles'];
let opening = null;

function database() {
  opening ??= new Promise((resolve, reject) => {
    const request = indexedDB.open('spindle', 2);
    request.onupgradeneeded = () => {
      for (const name of STORES) {
        if (!request.result.objectStoreNames.contains(name)) request.result.createObjectStore(name);
      }
    };
    request.onsuccess = () => {
      // A newer version of the extension asking to upgrade: let it.
      request.result.onversionchange = () => {
        request.result.close();
        opening = null;
      };
      resolve(request.result);
    };
    request.onerror = () => reject(request.error);
  }).catch((error) => {
    opening = null;
    throw error;
  });
  return opening;
}

/** `durability`: 'strict' for a write something is removed on the strength of (the
 * transaction completes once it is on disk); Chrome's default, relaxed, may complete
 * before that. */
async function run(store, mode, work, durability = null) {
  const db = await database();
  return new Promise((resolve, reject) => {
    const tx = durability ? db.transaction(store, mode, { durability }) : db.transaction(store, mode);
    const request = work(tx.objectStore(store));
    tx.oncomplete = () => resolve(request.result);
    tx.onerror = tx.onabort = () => reject(tx.error);
  });
}

export const read = (store, key) => run(store, 'readonly', (s) => s.get(key));
export const write = (store, key, value) => run(store, 'readwrite', (s) => s.put(value, key));
/** `write`, on disk once it resolves: for what a copy elsewhere is removed on the
 * strength of. Its commit also makes every earlier write to this database durable (they
 * go to disk through one log before it). */
export const writeDurably = (store, key, value) => run(store, 'readwrite', (s) => s.put(value, key), 'strict');
export const remove = (store, key) => run(store, 'readwrite', (s) => s.delete(key));
/** `remove`, on disk once it resolves: for a record whose return after a crash would
 * undo work done since (a finished reset's). */
export const removeDurably = (store, key) => run(store, 'readwrite', (s) => s.delete(key), 'strict');
export const keysOf = (store) => run(store, 'readonly', (s) => s.getAllKeys());
/** Whether `key` has a record, read without its value (a moved thread's file may be a
 * gigabyte). */
export const has = (store, key) => run(store, 'readonly', (s) => s.count(key)).then((count) => count > 0);
/** The keys that start with `prefix`, read by range (not every key of the store). */
export const keysWith = (store, prefix) => run(store, 'readonly', (s) => s.getAllKeys(IDBKeyRange.bound(prefix, `${prefix}\uffff`)));
export const valuesOf = (store) => run(store, 'readonly', (s) => s.getAll());
/** A store's records as [key, value] pairs, read in one transaction. */
export async function entriesOf(store) {
  const db = await database();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(store, 'readonly');
    const names = tx.objectStore(store).getAllKeys();
    const values = tx.objectStore(store).getAll();
    tx.oncomplete = () => resolve(names.result.map((name, index) => [name, values.result[index]]));
    tx.onerror = tx.onabort = () => reject(tx.error);
  });
}

/** Puts and deletes records of several stores in one transaction: all of them, or none.
 * `changes` are `[store, key, value]`; an undefined value deletes the record.
 * `durability` 'strict': on disk once it resolves (as `writeDurably`). */
export async function writeTogether(changes, durability = null) {
  const db = await database();
  const stores = [...new Set(changes.map(([store]) => store))];
  return new Promise((resolve, reject) => {
    const tx = durability ? db.transaction(stores, 'readwrite', { durability }) : db.transaction(stores, 'readwrite');
    tx.oncomplete = () => resolve();
    tx.onerror = tx.onabort = () => reject(tx.error);
    try {
      for (const [store, key, value] of changes) {
        if (value === undefined) tx.objectStore(store).delete(key);
        else tx.objectStore(store).put(value, key);
      }
    } catch (error) {
      // None of them, then: a change refused here would otherwise leave the others.
      tx.abort();
      reject(error);
    }
  });
}

/** Changes the record at `key` in one transaction (`change` gets it, returns the new
 * one): two changes never undo each other. Resolves with the new record, or undefined
 * when there was none. `changes` commit beside it, only if this record exists. */
export async function update(store, key, change, { changes = [], durability = null } = {}) {
  const db = await database();
  return new Promise((resolve, reject) => {
    const stores = [...new Set([store, ...changes.map(([name]) => name)])];
    const tx = durability ? db.transaction(stores, 'readwrite', { durability }) : db.transaction(stores, 'readwrite');
    const records = tx.objectStore(store);
    let next;
    const got = records.get(key);
    got.onsuccess = () => {
      if (got.result === undefined) return;
      try {
        next = change(got.result);
        records.put(next, key);
        for (const [name, otherKey, value] of changes) {
          if (value === undefined) tx.objectStore(name).delete(otherKey);
          else tx.objectStore(name).put(value, otherKey);
        }
      } catch (error) {
        tx.abort();
        reject(error);
      }
    };
    tx.oncomplete = () => resolve(next);
    tx.onerror = tx.onabort = () => reject(tx.error);
  });
}

/** Puts `value` at `key` in one transaction, combined with the record there if there is
 * one (`combine(value, old)`): two writers never lose each other's. */
export async function merge(store, key, value, combine, durability = null) {
  const db = await database();
  return new Promise((resolve, reject) => {
    const tx = durability ? db.transaction(store, 'readwrite', { durability }) : db.transaction(store, 'readwrite');
    const records = tx.objectStore(store);
    let next;
    const got = records.get(key);
    got.onsuccess = () => {
      try {
        next = got.result === undefined ? value : combine(value, got.result);
        records.put(next, key);
      } catch (error) {
        tx.abort();
        reject(error);
      }
    };
    tx.oncomplete = () => resolve(next);
    tx.onerror = tx.onabort = () => reject(tx.error);
  });
}

/** The record at `key`, removed in the same transaction (undefined when there is none):
 * whoever takes it is the only one who does. */
export async function take(store, key) {
  const db = await database();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(store, 'readwrite', { durability: 'strict' });
    const records = tx.objectStore(store);
    let taken;
    const got = records.get(key);
    got.onsuccess = () => {
      taken = got.result;
      if (taken !== undefined) records.delete(key);
    };
    tx.oncomplete = () => resolve(taken);
    tx.onerror = tx.onabort = () => reject(tx.error);
  });
}

/** What the user let a page a thread made do in its previews (`{version, scripts,
 * web}`: `web` lets it reach the web, `scripts` lets it run where previews cannot be
 * contained; null: nothing yet), kept per thread and path and gone with the thread. It
 * holds for the version it was made for only: page.mjs `pageOf` checks. */
export async function previewChoice(thread, path) {
  return (await read('kv', `preview:${thread}:${path}`).catch(() => null)) ?? null;
}

export function keepPreviewChoice(thread, path, version, { scripts = false, web = false }) {
  return write('kv', `preview:${thread}:${path}`, { version, scripts: Boolean(scripts || web), web: Boolean(web) });
}

/** The host permission pattern for a catalog provider (its base URL's origin). */
export function accessFor(profile) {
  const { origin } = new URL(profile.base_url);
  return `${origin}/*`;
}

/** Opens the engine's document (it runs every thread), unless it is open. */
export async function startEngine() {
  const open = await chrome.runtime.getContexts({ contextTypes: ['OFFSCREEN_DOCUMENT'] });
  if (open.length) return;
  try {
    await chrome.offscreen.createDocument({
      url: 'engine.html',
      reasons: ['WORKERS'],
      justification: 'Runs Spindle threads so they keep going while the panel is closed',
    });
  } catch (error) {
    // Another panel created it first.
    if (!/single offscreen|already/i.test(error.message)) throw error;
  }
}

/** The longer side, in pixels, of a picture as a model is shown it, and its most bytes
 * (what the engine keeps with a result or a message: its PICTURE_SIDE and
 * PICTURE_BYTES). */
const SHOWN_SIDE = 1568;
const SHOWN_BYTES = 1024 * 1024;

/** A picture (a screenshot's bytes, a file the user attached) as a model that takes
 * images is shown it: itself where it is a JPEG small enough, else drawn smaller on
 * white as one, {picture (base64), width}; null where no JPEG of it is small enough.
 * Throws for bytes Chrome cannot draw (no picture, or a kind it does not read). In a
 * worker or a page. */
export async function shownPicture(bytes) {
  const base64 = (bytes) => {
    let text = '';
    for (let at = 0; at < bytes.length; at += 0x8000) text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
    return btoa(text);
  };
  const bitmap = await createImageBitmap(new Blob([bytes]));
  try {
    const scale = Math.min(1, SHOWN_SIDE / Math.max(bitmap.width, bitmap.height));
    const jpeg = bytes[0] === 0xff && bytes[1] === 0xd8;
    if (jpeg && scale === 1 && bytes.length <= SHOWN_BYTES) return { picture: base64(bytes), width: bitmap.width };
    const canvas = new OffscreenCanvas(Math.max(1, Math.round(bitmap.width * scale)), Math.max(1, Math.round(bitmap.height * scale)));
    const context = canvas.getContext('2d');
    context.fillStyle = '#fff';
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.imageSmoothingQuality = 'high';
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    for (const quality of [0.8, 0.5]) {
      const drawn = new Uint8Array(await (await canvas.convertToBlob({ type: 'image/jpeg', quality })).arrayBuffer());
      if (drawn.length <= SHOWN_BYTES) return { picture: base64(drawn), width: canvas.width };
    }
    return null;
  } finally {
    bitmap.close();
  }
}

// ---- Model servers on this computer (models.mjs looks at them) --------------------

/** What Chrome is asked for to reach servers on this computer (any port). */
export const THIS_COMPUTER = ['http://127.0.0.1/*', 'http://localhost/*'];

/** The session rule (declarativeNetRequest) taking the Origin header off Spindle's own
 * requests to servers on this computer: Ollama refuses any request from an extension's
 * origin (403) unless its user lists it in OLLAMA_ORIGINS. Only requests Spindle itself
 * makes match (`initiatorDomains`): a web page's request to the same server keeps its
 * Origin, so no site gains anything. */
export const ORIGIN_RULE = 7101;
export const originRule = (extensionId) => ({
  id: ORIGIN_RULE,
  priority: 1,
  action: { type: 'modifyHeaders', requestHeaders: [{ header: 'origin', operation: 'remove' }] },
  condition: { requestDomains: ['127.0.0.1', 'localhost'], initiatorDomains: [extensionId], resourceTypes: ['xmlhttprequest', 'other'] },
});

/** Sets that rule while Chrome lets Spindle reach this computer (either address), and
 * takes it off when it does not; says whether it is set. A session rule (gone when the
 * browser closes or the extension is loaded anew): the background keeps it when either
 * happens and when that leave changes, and a panel sees to it once more before anything
 * is asked of a server on this computer (right after the leave is given, the background
 * may not have heard). Nothing is written when it is as it should be. (A browser
 * without the rules API sends Ollama its Origin: OLLAMA_ORIGINS then.) */
export async function keepOriginRule() {
  if (!chrome.declarativeNetRequest) return false;
  try {
    const [may, rules] = await Promise.all([
      Promise.all(THIS_COMPUTER.map((origin) => chrome.permissions.contains({ origins: [origin] }))),
      chrome.declarativeNetRequest.getSessionRules(),
    ]);
    const wanted = may.some(Boolean);
    if (wanted !== rules.some((rule) => rule.id === ORIGIN_RULE)) {
      await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: [ORIGIN_RULE], addRules: wanted ? [originRule(chrome.runtime.id)] : [] });
    }
    return wanted;
  } catch (error) {
    console.warn('Spindle: model servers on this computer may refuse it:', error);
    return false;
  }
}

/** Whether `url` (a URL or text) is on this computer: localhost or a loopback address
 * (as the engine counts a server local). */
export function onThisComputer(url) {
  let hostname;
  try {
    ({ hostname } = new URL(url));
  } catch {}
  return hostname === 'localhost' || hostname === '[::1]' || /^127(\.\d+){3}$/.test(hostname ?? '');
}
