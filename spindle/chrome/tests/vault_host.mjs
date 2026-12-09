// The host's token in the vault (a Node test of vault.mjs, its IndexedDB records held in
// memory): kept sealed, never as text; listed apart from providers' credentials;
// unreadable while a passphrase vault is locked and readable again once unlocked;
// re-sealed with every other record when the passphrase changes; gone with a reset.
import assert from 'node:assert/strict';
import { register } from 'node:module';

// vault.mjs reads and writes through shared.mjs: here, maps in memory.
const stores = new Map();
globalThis.__vaultStores = stores;
const fake = `
const stores = globalThis.__vaultStores;
const store = (name) => { if (!stores.has(name)) stores.set(name, new Map()); return stores.get(name); };
export async function read(name, key) { return structuredClone(store(name).get(key)); }
export async function entriesOf(name) { return [...store(name)].map(([key, value]) => [key, structuredClone(value)]); }
export async function writeTogether(changes, durability = null) {
  for (const [name, key, value] of changes) {
    value === undefined ? store(name).delete(key) : store(name).set(key, value);
    globalThis.__vaultWrites.push({ name, key, durability });
  }
}`;
/** Each record written: its store, key and the durability it was written with. */
const writes = [];
globalThis.__vaultWrites = writes;
register(`data:text/javascript,${encodeURIComponent(`
export async function resolve(specifier, context, next) {
  if (specifier === './shared.mjs' && context.parentURL?.endsWith('/vault.mjs')) {
    return { url: 'data:text/javascript,' + encodeURIComponent(${JSON.stringify(fake)}), shortCircuit: true };
  }
  return next(specifier, context);
}`)}`);
const vault = await import('../vault.mjs');

const TOKEN = 'spindle-host-token-abc123';
const text = (value) => JSON.stringify(value, (key, item) => (ArrayBuffer.isView(item) || item instanceof ArrayBuffer ? [...new Uint8Array(item.buffer ?? item)] : item));
const plainAnywhere = () => [...stores.values()].some((records) => [...records.values()].some((record) => text(record).includes(TOKEN)));

await vault.keep('openai', { kind: 'key', key: 'sk-provider' });
await vault.keepHost(TOKEN, [['kv', 'host', { url: 'https://host.example' }]]);
assert.equal(await vault.hostToken(), TOKEN);
assert.deepEqual(stores.get('kv').get('host'), { url: 'https://host.example' }, 'the URL kept beside, readable');
assert.equal(plainAnywhere(), false, 'the token is never kept as text');
let state = await vault.state();
assert.deepEqual(state.kinds, { openai: 'key' }, 'not listed among providers');
assert.equal(state.host, true);

// A passphrase: the host's token re-sealed with the rest, and locked with them.
await vault.protect('correct horse battery', undefined);
assert.equal(await vault.hostToken(), TOKEN);
await vault.lock();
await assert.rejects(vault.hostToken(), (error) => error.kind === 'locked');
assert.equal(await vault.usableNow(), false);
await assert.rejects(vault.keepHost('other'), (error) => error.kind === 'locked', 'nothing kept while locked');
await vault.unlock('correct horse battery');
assert.equal(await vault.hostToken(), TOKEN);
assert.equal(plainAnywhere(), false);

// A record cannot be moved to another name: the host's opens only as the host's.
stores.get('keys').set('openai', stores.get('keys').get(':host'));
await assert.rejects(vault.secret('openai'), (error) => error.kind === 'damaged');
await vault.forget('openai');

// A sign-in kept, and its refresh token rotated: on disk before either is used (a power
// cut must not bring back a spent refresh token).
const durabilityOf = (key) => writes.filter((write) => write.name === 'keys' && write.key === key).at(-1)?.durability;
await vault.keep('chatgpt', { kind: 'signin', access: 'a1', refresh: 'r1' });
assert.equal(durabilityOf('chatgpt'), 'strict', 'a kept secret is written durably');
writes.length = 0;
const renewed = await vault.secret('chatgpt', async (held) => ({ ...held, access: 'a2', refresh: 'r2' }));
assert.equal(renewed.refresh, 'r2');
assert.equal(durabilityOf('chatgpt'), 'strict', 'a rotated refresh token is written durably');
assert.equal((await vault.secret('chatgpt')).refresh, 'r2');
await vault.forget('chatgpt');

const deferred = () => {
  let resolve;
  const promise = new Promise((done) => { resolve = done; });
  return { promise, resolve };
};
for (const changed of ['forgotten', 'replaced', 'unchanged']) {
  await vault.keep('chatgpt', { kind: 'signin', access: 'before', refresh: 'before-refresh' });
  const entered = deferred();
  const finish = deferred();
  const renewing = vault.secret('chatgpt', async (held) => {
    entered.resolve();
    await finish.promise;
    return changed === 'unchanged' ? null : { ...held, access: 'after', refresh: 'after-refresh' };
  });
  await entered.promise;
  if (changed === 'replaced') await vault.keep('chatgpt', { kind: 'key', key: 'replacement' });
  else await vault.forget('chatgpt');
  finish.resolve();
  const result = await renewing;
  assert.deepEqual(result, changed === 'replaced' ? { kind: 'key', key: 'replacement' } : undefined,
    'a pending refresh cannot return a forgotten or replaced credential, even with no update');
  assert.deepEqual(await vault.secret('chatgpt'), result);
}
for (const changed of ['identical', 'renew-failed', 'no-update', 'reset-identical']) {
  const original = { kind: 'signin', access: 'before', refresh: 'before-refresh' };
  await vault.keep('chatgpt', original);
  const entered = deferred();
  const finish = deferred();
  const pending = vault.secret('chatgpt', async (held) => {
    entered.resolve();
    await finish.promise;
    if (changed === 'renew-failed') throw new Error('old sign-in could not refresh');
    return changed === 'no-update' ? null : { ...held, access: 'after', refresh: 'after-refresh' };
  });
  await entered.promise;
  if (changed === 'reset-identical') await vault.reset();
  else await vault.forget('chatgpt');
  await vault.keep('chatgpt', original);
  finish.resolve();
  assert.deepEqual(await pending, original, 'a new save is not the old refresh, even with identical values');
  assert.deepEqual(await vault.secret('chatgpt'), original);
}
for (const changed of ['same-refresh', 'locked', 'reset']) {
  await vault.keep('chatgpt', { kind: 'signin', access: 'before', refresh: 'before-refresh' });
  const entered = deferred();
  const finish = deferred();
  const renewing = vault.secret('chatgpt', async (held) => {
    entered.resolve();
    await finish.promise;
    return { ...held, access: 'after', refresh: 'after-refresh' };
  });
  await entered.promise;
  if (changed === 'same-refresh') await vault.keep('chatgpt', { kind: 'signin', access: 'replacement', refresh: 'before-refresh' });
  else if (changed === 'locked') {
    await vault.protect('correct horse battery', 'correct horse battery');
    await vault.lock();
  } else await vault.reset();
  finish.resolve();
  if (changed === 'locked') {
    await assert.rejects(renewing, (error) => error.kind === 'locked');
    await vault.unlock('correct horse battery');
    await vault.unprotect('correct horse battery');
  } else assert.deepEqual(await renewing, changed === 'same-refresh'
    ? { kind: 'signin', access: 'replacement', refresh: 'before-refresh' } : undefined);
}
await vault.forget('chatgpt');

await vault.keep('chatgpt', { kind: 'signin', access: 'shared', refresh: 'shared-refresh' });
{
  const entered = deferred();
  const finish = deferred();
  let calls = 0;
  const renew = async (held) => {
    calls++;
    entered.resolve();
    await finish.promise;
    return { ...held, access: 'shared-after' };
  };
  const first = vault.secret('chatgpt', renew);
  const second = vault.secret('chatgpt', renew);
  await entered.promise;
  await vault.state();
  finish.resolve();
  assert.deepEqual(await first, await second, 'concurrent callers share the renewed record');
  assert.equal(calls, 1, 'only one refresh runs per provider');
  await assert.rejects(vault.secret('chatgpt', () => { throw new Error('refresh failed'); }), /refresh failed/);
  assert.equal((await vault.secret('chatgpt')).access, 'shared-after', 'a failed current refresh does not change storage');
}
await vault.forget('chatgpt');

// No provider is named as one of the vault's own records: a provider list from elsewhere
// with a provider called ":host" is not given the host's token as its key (a record opens
// under the name it was sealed for), nor may it write over or forget that record.
{
  await vault.keepHost(TOKEN);
  for (const name of [':host', ':site:billing', '', null]) {
    await assert.rejects(vault.secret(name), (error) => error.kind === 'invalid', `${name} read`);
    await assert.rejects(vault.keep(name, { kind: 'key', key: 'sk-x' }), (error) => error.kind === 'invalid', `${name} kept`);
    await assert.rejects(vault.forget(name), (error) => error.kind === 'invalid', `${name} forgotten`);
    await assert.rejects(vault.rebind(name, {}, {}), (error) => error.kind === 'invalid', `${name} changed`);
  }
  assert.equal(await vault.hostToken(), TOKEN, 'the host\'s token is as it was');
}

// A backup's keys: every saved secret but the host's token, sealed under a passphrase of
// the backup's own (as JSON: it goes into a file), nothing of them readable in it; taken
// into a vault again only with that passphrase, in place of what the vault held under each
// name; a wrong passphrase, or a file that is not one, changes nothing.
{
  await vault.keep('deepseek', { kind: 'key', key: 'sk-backed-up' });
  await vault.keepSite('billing', { header: 'x-token', value: 'site-secret-1' });
  await vault.keepHost(TOKEN);
  await assert.rejects(vault.exportSealed('short'), (error) => error.kind === 'invalid', 'a backup passphrase is held to the vault\'s own rule');
  const sealed = await vault.exportSealed('a backup passphrase');
  const file = JSON.stringify(sealed);
  assert.deepEqual(Object.keys(sealed.records).sort(), [':site:billing', 'deepseek', 'openai'].filter((name) => stores.get('keys').has(name)).sort(), 'every secret but the host\'s token');
  assert.ok(!Object.keys(sealed.records).includes(':host'));
  for (const plain of ['sk-backed-up', 'site-secret-1', TOKEN, 'a backup passphrase']) assert.ok(!file.includes(plain), `${plain} is not in the file`);
  assert.equal(sealed.records.deepseek.kind, 'key');
  // Into a vault that holds other things under those names.
  await vault.keep('deepseek', { kind: 'key', key: 'sk-newer' });
  await vault.forgetSite('billing');
  const before = text([...stores.get('keys')]);
  await assert.rejects(vault.importSealed(JSON.parse(file), 'not the passphrase'), (error) => error.kind === 'denied');
  await assert.rejects(vault.importSealed({ ...JSON.parse(file), rounds: 1 }, 'a backup passphrase'), (error) => error.kind === 'invalid');
  await assert.rejects(vault.importSealed({}, 'a backup passphrase'), (error) => error.kind === 'invalid');
  // (A file changed by hand: what is no base64, or no record, is said to be unreadable
  // in the vault's own words, before anything is opened or changed.)
  for (const damaged of [{ salt: '***' }, { wrapped: 'not base64!' }, { records: { openai: null } }, { records: 'none' }]) {
    await assert.rejects(vault.importSealed({ ...JSON.parse(file), ...damaged }, 'a backup passphrase'), (error) => error.kind === 'invalid' && /not in a form Spindle reads/.test(error.message), JSON.stringify(damaged));
  }
  assert.equal(text([...stores.get('keys')]), before, 'refused: nothing changed');
  const taken = await vault.importSealed(JSON.parse(file), 'a backup passphrase');
  assert.deepEqual(taken.sort(), Object.keys(sealed.records).sort());
  assert.equal((await vault.secret('deepseek')).key, 'sk-backed-up', 'the backup\'s key in place of the one held');
  assert.deepEqual(await vault.siteSecret('billing'), { kind: 'site', header: 'x-token', value: 'site-secret-1' });
  assert.equal(await vault.hostToken(), TOKEN, 'the host\'s token is neither taken out nor put in');
  assert.equal(plainAnywhere(), false);
  // A record of the backup cannot be moved to another name in it.
  const swapped = JSON.parse(file);
  swapped.records.openai = swapped.records.deepseek;
  await assert.rejects(vault.importSealed(swapped, 'a backup passphrase'), (error) => error.kind === 'damaged');
  await vault.forget('deepseek');
  await vault.forgetSite('billing');
}

// Forgotten and reset: gone.
await vault.forgetHost([['kv', 'host', undefined]]);
assert.equal(await vault.hostToken(), undefined);
assert.equal(stores.get('kv').has('host'), false);
await vault.keepHost(TOKEN);
await vault.reset();
assert.equal(await vault.hostToken(), undefined, 'a reset takes the host token with the keys');
assert.equal((await vault.state()).host, false);

console.log('vault-host passed: the host token sealed (never text), listed apart, locked and unlocked with the keys, re-sealed by a new passphrase, bound to its name, gone with a reset; a backup\'s keys sealed under its own passphrase and taken in again only with it; kept and rotated sign-ins written durably');
