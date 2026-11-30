import type { EmbeddedClient, SpindleEvent } from '../../clients/js/embedded.mjs';
import { nodeClient, nodeRuntime } from '../../clients/js/embedded-node.mjs';
import type { Runtime } from '../../clients/js/runtime.mjs';

declare const client: EmbeddedClient;
const resting: Promise<{ session: string; rested: boolean }> = client.restSession('/session');
void resting;
client.status('/session');
client.status('/session', {});
client.status('/session', { history: {} });
client.status('/session', { history: { from: 4 } });
// @ts-expect-error history.from is a message index, not a string
client.status('/session', { history: { from: '4' } });
// @ts-expect-error resting takes a session path
client.restSession(4);
client.on('event', (event: SpindleEvent) => {
  if (event.type === 'compacted') {
    const cleared: boolean = event.cleared;
    const before: number = event.before;
    void [cleared, before];
  }
});

// The package started: a runtime in Node, and a client on it.
const runtime: Runtime = await nodeRuntime('/kit/web/spindle_embed.js');
const again: Promise<Runtime> = nodeRuntime('/kit/web/spindle_embed.js', { module: runtime.module });
void again;
const onNode: EmbeddedClient = nodeClient({ runtime, credentials: async () => ({ key: 'k' }) });
void onNode;
// @ts-expect-error a client needs the runtime, not a path
nodeClient({ glue: '/kit/web/spindle_embed.js' });
runtime.drop();
