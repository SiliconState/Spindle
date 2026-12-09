// A page a thread made, shown by view.html and the panel (page.mjs). This document is a
// sandboxed extension page (its own origin, no extension APIs), and Spindle's service
// worker serves it under a Connection-Allowlist (background.js), so where Chrome holds
// it to one the page's scripts run without reaching Spindle, its keys or the network.
// It tells its parent first whether it is so held (`contained`), then becomes the first
// page its parent sends it (one that may run only contained, only if it is), and tells
// the parent once that is written in (the parent times it). It prints when its parent
// asks (the file tab's Print), and on Ctrl+P (⌘P) once its parent says the key is its.
// A link the user follows, or a window the page opens on their click, it hands to its
// parent to open (a tab for a web address, the workspace's own file for one of those):
// this frame goes nowhere itself.

// Strict, and all of it in a block: the page is written into this same window, and its
// scripts would reach by name whatever a script declares at its top (the print kept from
// it, the key its links are told with), and through `caller` or a stack trace's call
// sites any function here that calls into what the page may have replaced (an event's
// own methods, say), to call it as they like. A strict function is given to neither.
'use strict';
{
  /** This frame's parent, as it was before any page (a page may give `parent` another
   * meaning: what is heard from "its parent" then would be the page's own word). */
  const up = parent;
  /** How this frame listens, stops listening and does a thing a moment later, as they
   * were before any page: asked for by name after a page is in, each could be the
   * page's, handed what listens here to call as it likes (or never to call). */
  const apply = Reflect.apply;
  const { addEventListener: listen, removeEventListener: unlisten } = EventTarget.prototype;
  const hear = (type, heard, capture = false) => apply(listen, globalThis, [type, heard, capture]);
  const later = setTimeout.bind(globalThis);
  /** What this frame reads of a click, a key, a message, an element and an address, as the
   * browser has them before any page. Each is found on a prototype the page shares: read
   * by name once a page is in, a click anywhere could be made to read as one on a link
   * of the page's choosing, opened behind the tab in view, and any message as its
   * parent's word to print. (Loops below go by index for the same reason: `for...of`
   * asks the array's iterator, which is the page's to replace.) */
  const reads = (holder, name) => {
    const { get } = Object.getOwnPropertyDescriptor(holder, name);
    return (of) => apply(get, of, []);
  };
  const does = (method) => (of, ...given) => apply(method, of, given);
  const own = Object.getOwnPropertyDescriptor;
  /** `name` of what its parent sent, when it is the message's own (not one the page gave
   * every object). */
  const said = (data, name) => (data !== null && typeof data === 'object' ? own(data, name)?.value : undefined);
  const typeOf = reads(Event.prototype, 'type');
  const pathOf = does(Event.prototype.composedPath);
  const stoppedOf = reads(Event.prototype, 'cancelBubble');
  const atOf = reads(Event.prototype, 'currentTarget');
  const phaseOf = reads(Event.prototype, 'eventPhase');
  const preventedOf = reads(Event.prototype, 'defaultPrevented');
  const prevent = does(Event.prototype.preventDefault);
  const buttonOf = reads(MouseEvent.prototype, 'button');
  const ctrlOf = reads(MouseEvent.prototype, 'ctrlKey');
  const metaOf = reads(MouseEvent.prototype, 'metaKey');
  const key = {
    code: reads(KeyboardEvent.prototype, 'keyCode'),
    alt: reads(KeyboardEvent.prototype, 'altKey'),
    shift: reads(KeyboardEvent.prototype, 'shiftKey'),
    ctrl: reads(KeyboardEvent.prototype, 'ctrlKey'),
    meta: reads(KeyboardEvent.prototype, 'metaKey'),
  };
  const dataOf = reads(MessageEvent.prototype, 'data');
  const sourceOf = reads(MessageEvent.prototype, 'source');
  const closest = does(Element.prototype.closest);
  const attribute = does(Element.prototype.getAttribute);
  const dropAttribute = does(Element.prototype.removeAttribute);
  const connectedOf = reads(Node.prototype, 'isConnected');
  const bodyOf = reads(Document.prototype, 'body');
  const trim = does(String.prototype.trim);
  const startsWith = does(String.prototype.startsWith);
  const slice = does(String.prototype.slice);
  const Address = URL;
  const protocolOf = reads(URL.prototype, 'protocol');
  const hrefOf = reads(URL.prototype, 'href');
  /** Whether a click or key of the user's is fresh (the page's own Print button). */
  const activation = navigator.userActivation ?? null;
  const active = activation ? reads(Object.getPrototypeOf(activation), 'isActive') : () => false;

  // The sandbox lets this frame print (allow-modals: Chrome counts printing as a modal),
  // which would let the page show alert, confirm, prompt and a "Leave site?" question too,
  // and print unasked (as it loads, say, in the panel). Those stay as they were without it:
  // alert shows nothing, confirm says no, prompt answers nothing, and the page's own print()
  // prints only while a click or key of the user's is fresh (its own Print button). The
  // page is written into this same window, so these hold for it (writing it keeps what is
  // set on the window and its prototypes); a frame it makes has its own window and may.
  const printing = globalThis.print;
  Object.assign(globalThis, {
    alert: () => {},
    confirm: () => false,
    prompt: () => null,
    print: () => {
      if (activation && active(activation)) printing();
    },
    // A window the page opens is a link followed (`leaving`), while a click of the
    // user's is being heard (its own "open" button), and one for that click, as a
    // browser allows a click one; else nothing, as the sandbox has it.
    open: (url) => {
      const to = acting && url != null ? leaving(`${url}`) : null;
      if (to == null) return null;
      acting = false;
      up.postMessage({ spindleLink: to, key: linkKey }, '*');
      return null;
    },
  });
  // No "Leave site?": a beforeunload listener can neither cancel the event nor give it
  // words, and no beforeunload handler is kept (one written as the body's attribute is
  // taken off once the page is in). Listeners here run in the order they were added, so a
  // listener of Spindle's added after the page could not come first.
  try {
    const unload = BeforeUnloadEvent.prototype;
    Object.defineProperty(unload, 'preventDefault', { value: () => {}, configurable: true });
    Object.defineProperty(unload, 'returnValue', { get: () => '', set: () => {}, configurable: true });
    for (const holder of [globalThis, HTMLBodyElement.prototype, HTMLFrameSetElement.prototype]) {
      Object.defineProperty(holder, 'onbeforeunload', { get: () => null, set: () => {}, configurable: true });
    }
  } catch (error) {
    console.warn('Spindle preview: a page here may ask "Leave site?"', error);
  }

  /** Whether Ctrl+P (⌘P) prints this page: its parent says so (the file tab does; in the
   * panel the key stays the browser's). */
  let keys = false;
  /** Ctrl+P (⌘P on a Mac), as Chrome prints on (keyCode: the P key on any layout). */
  const MAC = /Mac/i.test(navigator.userAgentData?.platform ?? navigator.platform);
  const printKey = (event) => key.code(event) === 80 && !key.alt(event) && !key.shift(event)
    && (MAC ? key.meta(event) && !key.ctrl(event) : key.ctrl(event) && !key.meta(event));

  /** Whether Chrome holds this document to a Connection-Allowlist: a connection made
   * under one is given none of its ICE servers, as under nothing else. Asking sends
   * nothing; without WebRTC there is no telling, so it is not. */
  const contained = (() => {
    try {
      const probe = new RTCPeerConnection({ iceServers: [{ urls: 'stun:127.0.0.1:9' }] });
      const held = probe.getConfiguration().iceServers.length === 0;
      probe.close();
      return held;
    } catch {
      return false;
    }
  })();

  /** What its parent knows a link the user followed by: told before the page (in a message
   * of its own: a page's scripts can read the message that wrote them in), kept from it. */
  let linkKey = null;
  /** How a link holds an outside address its parent kept from the browser (page.mjs,
   * `KEPT`): followed like any other. */
  const KEPT = '#spindle-link:';
  /** `ref` as this frame's parent opens it, when following it would take the frame to
   * the web or to another address of the workspace's (which the frame may not go to:
   * Chrome would show its "blocked" page in the page's place); else null: an address
   * within the page (`#part`), mail, a script's, which stay the page's. */
  const leaving = (ref) => {
    if (typeof ref !== 'string') return null;
    ref = trim(ref);
    if (startsWith(ref, KEPT)) ref = slice(ref, KEPT.length);
    else if (startsWith(ref, '#')) return null;
    try {
      const to = new Address(ref, location.href);
      const protocol = protocolOf(to);
      return protocol === 'https:' || protocol === 'http:' ? hrefOf(to) : protocol === location.protocol ? ref : null;
    } catch {
      return null;
    }
  };
  /** Whether a click of the user's is being heard (a window the page opens then is that
   * click's: `open`). */
  let acting = false;
  /** A click of the user's as it sets out (a middle click too): on a link that leaves,
   * it is told to the parent to open, not followed, unless the page's own script kept
   * it from being followed. That is known only to the last to hear the click, and a page
   * may stop one on its way (a menu's handler, say), so something listens at every node
   * it passes, both ways, after the page's own there: the one where it is stopped, or the
   * window's as it ends, is the last. A middle click, or one with Ctrl (⌘), opens behind,
   * as in a browser. What was clicked, and how, is read as the browser has it (`reads`):
   * a link is an `a` or `area` element in the page, by its own `href`. */
  const setOut = (event) => {
    if (!event.isTrusted) return;
    acting = true;
    later(() => { acting = false; });
    const type = typeOf(event);
    if (type === 'auxclick' && buttonOf(event) !== 1) return;
    const path = pathOf(event);
    if (path.length === 0) return;
    let link = null;
    try {
      link = closest(path[0], 'a, area');
    } catch {
      // (What was clicked is no element: no link.)
    }
    if (link === null || !connectedOf(link)) return;
    const ref = attribute(link, 'href') ?? attribute(link, 'xlink:href');
    const to = ref == null ? null : leaving(ref);
    if (to == null) return;
    const behind = type === 'auxclick' || ctrlOf(event) || metaOf(event);
    let settled = false;
    const settle = () => {
      // (Stopped here, or at the window on its way back: 1 is the phase on its way in.)
      const last = stoppedOf(event) || (atOf(event) === globalThis && phaseOf(event) !== 1);
      if (settled || !last) return;
      settled = true;
      if (preventedOf(event)) return;
      prevent(event);
      up.postMessage({ spindleLink: to, key: linkKey, behind }, '*');
    };
    const each = (method) => {
      for (let at = 0; at < path.length; at++) {
        apply(method, path[at], [type, settle, true]);
        apply(method, path[at], [type, settle, false]);
      }
    };
    each(listen);
    later(() => each(unlisten));
  };

  let shown = false;
  // (What its parent says: sent by it, not an event of that name a page makes up, which
  // may name any window as its source.)
  hear('message', ({ isTrusted, data, source }) => {
    if (!isTrusted || source !== up) return;
    if (data?.spindleKeys === true) keys = true;
    if (typeof data?.spindleLinks === 'string') linkKey = data.spindleLinks;
    if (shown || typeof data?.html !== 'string' || (data.contained && !contained)) return;
    shown = true;
    document.open();
    document.write(data.html);
    document.close();
    // (The page's scripts have run by now: from here on, what is read is read as the
    // browser has it, `reads`.)
    const body = bodyOf(document);
    if (body) dropAttribute(body, 'onbeforeunload');
    // Writing the page took every listener off this window (this one too): from here on
    // these are heard, for a page with no scripts of its own too (Print only now: before,
    // it would print the empty frame).
    hear('message', (event) => {
      if (!event.isTrusted || sourceOf(event) !== up) return;
      const data = dataOf(event);
      if (said(data, 'spindlePrint') === true) printing();
      if (said(data, 'spindleKeys') === true) keys = true;
    });
    hear('keydown', (event) => {
      // (The user's own key: one the page makes up prints nothing.)
      if (!event.isTrusted || !keys || !printKey(event)) return;
      prevent(event);
      printing();
    });
    hear('click', setOut, true);
    hear('auxclick', setOut, true);
    up.postMessage({ spindleShown: true }, '*');
  });
  up.postMessage({ spindleReady: true, contained }, '*');
}
