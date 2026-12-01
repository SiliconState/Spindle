// The panel's first script, run before anything else of the page is there.
//
// With no engine running (as after the browser started), its document is opened at once:
// the engine takes longer to start than the panel, and panel.mjs could ask only once all
// its modules were fetched. What is asked for is shared.mjs `startEngine`'s, word for
// word; that one is what waits for it.
//
// With the engine running, the panel's modules are asked for together, now, not one
// round of imports after another as each is read (three rounds). Only then: while the
// engine starts, its own fetches are the ones that matter, and these would compete.
// The list is panel.mjs's imports, and theirs (tests/review_regressions.mjs holds both
// of this file's copies to what they copy).
chrome.runtime.getContexts({ contextTypes: ['OFFSCREEN_DOCUMENT'] }).then((open) => {
  if (!open.length) {
    return chrome.offscreen.createDocument({
      url: 'engine.html',
      reasons: ['WORKERS'],
      justification: 'Runs Spindle threads so they keep going while the panel is closed',
    });
  }
  for (const module of [
    'text.js', 'page-tools.mjs', 'clients/embedded.mjs', 'clients/common.mjs', 'clients/opfs.mjs', 'zip.mjs', 'host-moves.mjs',
    'page.mjs', 'documents.mjs', 'markdown.mjs', 'shared.mjs', 'signin.mjs', 'steps.mjs',
  ]) {
    document.head.append(Object.assign(document.createElement('link'), { rel: 'modulepreload', href: module }));
  }
}).catch(() => {});
