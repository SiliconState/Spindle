//! Static-site previews. `GET /api/preview/TOKEN/PATH` serves the files of one thread
//! revision, so a workspace's multi-file site (HTML with sibling CSS, scripts, images
//! and fonts) renders in the Files dialog and in its own tab.
//!
//! A preview document must never act with the host's authority. Every preview response
//! carries a policy that sandboxes it (never `allow-same-origin`): it runs in an opaque
//! origin, without the host's cookies, storage or service worker, and cannot navigate
//! or frame the host. Its fetch directives name only the token's own prefix, so scripts
//! can load sibling files and nothing else by default. A policy cannot keep a script from
//! sending what the page shows out through WebRTC, a resource hint or a navigation (the
//! browser looks the host up before refusing it), so every response also carries a
//! Connection-Allowlist (`allowlist`) naming the token's prefix (and GitHub, for a GitHub
//! grant; nothing at all without a grant, and for `check`): Chrome (152 and later) makes
//! no connection for the page, its frames or its workers, of any kind, that the list does
//! not name. Its scripts run only under a token minted to let them
//! (`allow-scripts allow-forms allow-modals`): the UI asks for one without the user where
//! the browser holds a preview to its allowlist (it asks `check`), and otherwise only
//! once the user lets that version of the page run. Without one the page shows as it is
//! without scripts (its `<noscript>` too), and its meta refreshes are taken out. An
//! explicit paired-host grant may add GitHub API connections and avatars for that token
//! only (letting scripts run too); this can disclose page data to those sites. No host
//! API path is granted, and forms never submit anywhere.
//!
//! A sandboxed document's requests carry no SameSite cookie, so each one is authorized
//! by a token in its path instead: 256 random bits, bound to one thread and revision,
//! read-only, valid for `TTL`, at most `MAX_GRANTS` outstanding, held only in memory
//! (a restart revokes them all) and dropped with its thread. Minting one takes a paired
//! device and the same-origin header like every other POST. Through the public origin
//! the Cloudflare Access check still applies to every preview request: the edge passes
//! a sandboxed document's subrequests only if they carry the `CF_Authorization` cookie,
//! which a browser sends from an opaque origin when the Access application's cookie is
//! SameSite=None (Cloudflare's default); see README.
use super::{Host, Refused, err, http, lock, random};
use sha2::{Digest, Sha256};
use spindle_store::view::View;
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::net::TcpStream;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) const PREFIX: &str = "/api/preview/";
/// How long a token reads its revision; the Files dialog asks for a new one after.
const TTL: Duration = Duration::from_secs(30 * 60);
/// Tokens outstanding at once; minting another retires the oldest.
const MAX_GRANTS: usize = 32;

struct Grant {
    /// SHA-256 of the token: the token itself is never kept.
    key: [u8; 32],
    session: String,
    revision: u64,
    expires: Instant,
    reach: Reach,
}

/// What a token's pages may do: run their scripts (on the one page the user let, or on
/// every page of the revision), and reach GitHub too. A `contained` grant runs them only
/// where the browser keeps a running page offline (the UI asks for one where `check` says
/// so): its pages carry `GUARD`, and nothing but its pages runs scripts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Reach {
    pub(super) scripts: Scripts,
    pub(super) github: bool,
    pub(super) contained: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Scripts {
    #[default]
    None,
    /// That page only: a page it frames or links to shows without its scripts.
    Page(String),
    All,
}

impl Reach {
    /// Whether `page` (a path of the revision) runs its scripts under this grant.
    fn runs(&self, page: &str) -> bool {
        let named = match &self.scripts {
            Scripts::None => false,
            Scripts::Page(only) => only == page,
            Scripts::All => true,
        };
        named && (!self.contained || mime(page).starts_with("text/html"))
    }
}

#[derive(Default)]
pub(super) struct Grants(Mutex<VecDeque<Grant>>);

fn key(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn token_ok(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Grants {
    /// A fresh token for `revision` of `session`, and how long it lasts.
    pub(super) fn mint(
        &self,
        session: &str,
        revision: u64,
        reach: Reach,
    ) -> super::Result<(String, Duration)> {
        let token = random()?;
        let now = Instant::now();
        let mut grants = lock(&self.0);
        grants.retain(|grant| grant.expires > now);
        while grants.len() >= MAX_GRANTS {
            grants.pop_front();
        }
        grants.push_back(Grant {
            key: key(&token),
            session: session.into(),
            revision,
            expires: now + TTL,
            reach,
        });
        Ok((token, TTL))
    }

    /// The thread and revision a live token grants, and what its pages may do.
    fn resolve(&self, token: &str) -> Option<(String, u64, Reach)> {
        if !token_ok(token) {
            return None;
        }
        let wanted = key(token);
        let now = Instant::now();
        let mut grants = lock(&self.0);
        grants.retain(|grant| grant.expires > now);
        grants
            .iter()
            .find(|grant| grant.key == wanted)
            .map(|grant| (grant.session.clone(), grant.revision, grant.reach.clone()))
    }

    /// Retires every token of a deleted thread.
    pub(super) fn forget(&self, session: &str) {
        lock(&self.0).retain(|grant| grant.session != session);
    }

    #[cfg(all(test, unix))]
    pub(super) fn age(&self, by: Duration) {
        for grant in lock(&self.0).iter_mut() {
            grant.expires = grant.expires.checked_sub(by).unwrap_or_else(Instant::now);
        }
    }
}

/// The content type a preview serves a path as (by extension; unknown types are
/// `application/octet-stream`, which `nosniff` keeps from running as a script or style).
pub(super) fn mime(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

/// Whether `mime` is a type a browser reads as an XML document: an SVG, or any other
/// XML. Sent to a tab or a frame as it is, it is a document nothing here cleans, and a
/// hint written in it in HTML's own namespace (`<link
/// xmlns="http://www.w3.org/1999/xhtml" rel="preconnect" ...>`) reaches its host as a
/// page's does (seen in Chrome 153, under a preview's policy and with DNS prefetch off).
pub(super) fn xml_document(mime: &str) -> bool {
    matches!(mime, "image/svg+xml" | "application/xml")
}

/// Whether a request asks for a document to show, a tab's or a frame's, by what the
/// browser says of it: its `Sec-Fetch-Dest` where it sends one, else an `Accept` that
/// asks for a page (every browser's navigation names `text/html`; no request for an
/// image, a stylesheet or a script does). A page without scripts can change neither.
pub(super) fn navigated(headers: &BTreeMap<String, String>) -> bool {
    match headers.get("sec-fetch-dest") {
        Some(to) => matches!(
            to.trim().to_ascii_lowercase().as_str(),
            "document" | "iframe" | "frame" | "embed" | "object" | "fencedframe"
        ),
        None => headers
            .get("accept")
            .is_some_and(|accept| accept.to_ascii_lowercase().contains("text/html")),
    }
}

/// What a browser is given where it would show an SVG or XML file as a document (its
/// type and bytes): an SVG as a page that shows it as an image, which loads and runs
/// nothing and in which no hint is read (seen in Chrome 153); any other XML as its text.
pub(super) fn inert(mime: &str, bytes: &[u8]) -> (&'static str, Vec<u8>) {
    if mime == "image/svg+xml" {
        (
            "text/html; charset=utf-8",
            format!(
                "<!doctype html><meta charset=\"utf-8\"><style>html,body{{margin:0}}\
                 img{{display:block;max-width:100%}}</style>\
                 <img alt=\"\" src=\"data:image/svg+xml;base64,{}\">",
                super::base64(bytes)
            )
            .into_bytes(),
        )
    } else {
        ("text/plain; charset=utf-8", bytes.to_vec())
    }
}

/// Every preview response's policy. `origin` is the host page's origin (the only page
/// that may frame a preview) and `token` the grant whose prefix bounds every load;
/// `scripts`: this response's page may run them (and with `github`, reach GitHub).
pub(super) fn policy(origin: &str, token: &str, scripts: bool, github: bool) -> String {
    let own = format!("{origin}{PREFIX}{token}/");
    if !scripts {
        return format!(
            "sandbox; default-src 'none'; script-src 'none'; style-src {own} 'unsafe-inline'; img-src {own} data: blob:; font-src {own} data:; media-src {own} data: blob:; connect-src 'none'; frame-src {own}; child-src {own}; worker-src 'none'; manifest-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors {origin}"
        );
    }
    let connect = if github {
        " https://api.github.com"
    } else {
        ""
    };
    let images = if github {
        " https://avatars.githubusercontent.com"
    } else {
        ""
    };
    format!(
        "sandbox allow-scripts allow-forms allow-modals; default-src 'none'; script-src {own} 'unsafe-inline'; style-src {own} 'unsafe-inline'; img-src {own} data: blob:{images}; font-src {own} data:; media-src {own} data: blob:; connect-src {own}{connect}; frame-src {own}; child-src {own}; worker-src 'none'; manifest-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors {origin}"
    )
}

/// What a token's pages may connect to (their Connection-Allowlist): the token's own
/// files, and with `github`, GitHub's API and avatars. Chrome (152 and later) holds every
/// connection a page makes to it, those its policy cannot reach included (WebRTC,
/// resource hints, navigations), in every frame and worker it opens; other browsers
/// ignore it. `origin` and `token` are checked plain (`serve`).
pub(super) fn allowlist(origin: &str, token: &str, github: bool) -> String {
    let github = if github {
        r#" "https://api.github.com/*" "https://avatars.githubusercontent.com/*""#
    } else {
        ""
    };
    format!(r#"("{origin}{PREFIX}{token}/*"{github})"#)
}

/// Script that sets `held`: whether the browser holds this document to its
/// Connection-Allowlist. A connection made under one is given none of its ICE servers, as
/// under nothing else (Spindle for Browser's preview.js checks the same); asking sends
/// nothing, and without WebRTC there is no telling.
macro_rules! held {
    () => {
        "let held=false;try{const probe=new RTCPeerConnection({iceServers:[{urls:'stun:127.0.0.1:9'}]});held=probe.getConfiguration().iceServers.length===0;probe.close()}catch{}"
    };
}

/// `GET /api/preview/check`: a page that tells the page framing it whether this browser
/// holds a preview to its Connection-Allowlist, so that the UI runs a page's scripts in
/// its preview without asking only where it does. It holds and reads nothing.
pub(super) const CHECK: &str = "check";
const CHECK_PAGE: &str = concat!(
    "<!doctype html><meta charset=utf-8><title>Spindle preview check</title><script>",
    held!(),
    "parent.postMessage({spindleContained:held},'*')</script>"
);

/// Runs before anything else in a page of a `contained` grant: where the browser does not
/// keep it offline (a link opened in another browser, say), the rest of the page is taken
/// as text, so nothing in it runs, and the page says why.
const GUARD: &str = concat!(
    "<script>(()=>{",
    held!(),
    "if(!held)document.write('<p>This page runs only where the browser keeps it offline, which this one cannot.</p><plaintext hidden>')})();</script>"
);

/// Percent-encodes a workspace path for a Location header (`/` kept).
fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// What a preview path names in the revision.
enum Found {
    File(Vec<u8>),
    /// A directory with an index.html, asked for without its trailing slash.
    Directory,
    Missing,
}

/// What `path` names at `revision`, read through `view` (one per request: a page and
/// every file it inlines share it).
fn find(view: &mut View, revision: u64, path: &str) -> super::Result<Found> {
    view.read(|view| {
        let Some((_, Some(root))) = view.at(revision)? else {
            return Ok(Found::Missing);
        };
        // The manifest alone (decoded once for a page's assets), never every size.
        if let Some(entry) = view.entry(&root, path)? {
            return view.object(&entry.object).map(Found::File);
        }
        Ok(
            if view.entry(&root, &format!("{path}/index.html"))?.is_some() {
                Found::Directory
            } else {
                Found::Missing
            },
        )
    })
    .map_err(err)
}

/// Serves `GET /api/preview/TOKEN/PATH`. No device cookie is read: the token is the
/// whole authority, and an unknown, expired or forged one reads nothing.
pub(super) fn serve(
    host: &Host,
    stream: &mut TcpStream,
    request: &http::Request,
    origin: &str,
) -> std::result::Result<(), Refused> {
    let rest = request.path.strip_prefix(PREFIX).unwrap_or_default();
    let (token, path) = rest.split_once('/').unwrap_or((rest, ""));
    // The origin goes into the policy: only a plain scheme://host[:port].
    let plain = origin.split_once("://").is_some_and(|(scheme, authority)| {
        matches!(scheme, "http" | "https")
            && !authority.is_empty()
            && authority
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':')
    });
    if rest == CHECK && plain && request.method == "GET" {
        let policy = format!(
            "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; frame-ancestors {origin}"
        );
        return http::preview_headers(
            stream,
            200,
            "text/html; charset=utf-8",
            "",
            Some(CHECK_PAGE.len()),
            &policy,
            http::NOWHERE,
        )
        .and_then(|()| stream.write_all(CHECK_PAGE.as_bytes()))
        .map_err(|e| Refused(500, err(e)));
    }
    let grant = host.previews.resolve(token).filter(|_| plain);
    // What the path names (a directory's own index.html), and whether its scripts run:
    // on the page the grant lets them on only.
    let wanted = if path.is_empty() || path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path.to_string()
    };
    let scripts = grant
        .as_ref()
        .is_some_and(|(_, _, reach)| reach.runs(&wanted));
    let (policy, allowlist) = if let Some((_, _, reach)) = &grant {
        (
            policy(origin, token, scripts, reach.github),
            allowlist(origin, token, reach.github),
        )
    } else {
        (
            "sandbox; default-src 'none'; frame-ancestors 'none'".to_string(),
            http::NOWHERE.to_string(),
        )
    };
    let reply = |stream: &mut TcpStream, status: u16, mime: &str, body: &[u8], extra: &str| {
        http::preview_headers(
            stream,
            status,
            mime,
            extra,
            Some(body.len()),
            &policy,
            &allowlist,
        )
        .and_then(|()| stream.write_all(body))
        .map_err(|e| Refused(500, err(e)))
    };
    let missing = |stream: &mut TcpStream| {
        reply(
            stream,
            404,
            "text/plain; charset=utf-8",
            b"Not found. A preview link lasts 30 minutes and ends when the host restarts; open the file again from Files.",
            "",
        )
    };
    if request.method != "GET" {
        return reply(
            stream,
            405,
            "text/plain; charset=utf-8",
            b"Previews are read-only.",
            "",
        );
    }
    let Some((session, revision, grant_reach)) = grant else {
        return missing(stream);
    };
    if host.live(&session).is_err() {
        return missing(stream);
    }
    // The token alone: its directory, so relative URLs resolve under it.
    if !rest.contains('/') {
        let location = format!("Location: {PREFIX}{token}/\r\n");
        return reply(stream, 308, "text/plain; charset=utf-8", b"", &location);
    }
    if !spindle_store::workspace::valid_path(&wanted) {
        return missing(stream);
    }
    let view = std::cell::RefCell::new(
        View::open(&host.dir(&session).join("store")).map_err(|e| Refused(500, err(e)))?,
    );
    let found = find(&mut view.borrow_mut(), revision, &wanted).map_err(|e| Refused(500, e))?;
    match found {
        // A page arrives whole (its own stylesheets, scripts and images inlined) with
        // a storage shim: see `bundle`.
        Found::File(bytes) if mime(&wanted).starts_with("text/html") => {
            let html = String::from_utf8_lossy(&bytes);
            let read = |path: &str| match find(&mut view.borrow_mut(), revision, path) {
                Ok(Found::File(bytes)) => Some(bytes),
                _ => None,
            };
            let contained = grant_reach.contained;
            let page = bundle(
                &html,
                &wanted,
                &format!("{PREFIX}{token}/"),
                read,
                scripts,
                contained,
            );
            reply(
                stream,
                200,
                mime(&wanted),
                page.as_bytes(),
                "Content-Disposition: inline\r\n",
            )
        }
        // An SVG or XML file asked for as a document (a frame's `src`, a link followed,
        // the file opened in a tab) comes as what shows it and can do nothing; asked
        // for as an image (a page's `<img>`, a stylesheet's `url()`), as it is.
        Found::File(bytes) if xml_document(mime(&wanted)) && navigated(&request.headers) => {
            let (kind, shown) = inert(mime(&wanted), &bytes);
            reply(stream, 200, kind, &shown, "Content-Disposition: inline\r\n")
        }
        Found::File(bytes) => reply(
            stream,
            200,
            mime(&wanted),
            &bytes,
            "Content-Disposition: inline\r\n",
        ),
        Found::Directory => {
            let location = format!("Location: {PREFIX}{token}/{}/\r\n", encode(&wanted));
            reply(stream, 308, "text/plain; charset=utf-8", b"", &location)
        }
        Found::Missing => missing(stream),
    }
}

/// Runs first in every previewed page. A sandboxed document has an opaque origin, where
/// `localStorage`, `sessionStorage` and `document.cookie` throw a SecurityError; pages
/// that save progress (most generated apps) would die at startup. Stand-ins keep them
/// in memory for the page's life instead. Nothing leaves the sandbox.
const SHIM: &str = "<script>(()=>{const mem=()=>{const m=new Map();return{getItem:k=>m.has(String(k))?m.get(String(k)):null,setItem:(k,v)=>{m.set(String(k),String(v))},removeItem:k=>{m.delete(String(k))},clear:()=>m.clear(),key:i=>[...m.keys()][i]??null,get length(){return m.size}}};for(const name of['localStorage','sessionStorage']){try{window[name].getItem('')}catch{try{Object.defineProperty(window,name,{value:mem(),configurable:true})}catch{}}}try{void document.cookie}catch{let c='';try{Object.defineProperty(document,'cookie',{get:()=>c,set:v=>{c=String(v).split(';')[0]},configurable:true})}catch{}}})();</script>";
/// The most a page's inlined files add, and the most one file may be.
const INLINED: usize = 16 * 1024 * 1024;
const INLINED_FILE: usize = 4 * 1024 * 1024;

/// A previewed page made whole: the shim first, then the page with its own stylesheets
/// (`<link rel=stylesheet href>`), classic scripts (`<script src>` without
/// async/defer/module) and images (`<img src>`) of this revision inlined; with
/// `scripts` and `contained`, `GUARD` before all of it (right after a doctype). Without
/// `scripts` (its scripts may not run) there is no shim and no script, read or kept;
/// meta refreshes go either way (a page in a preview does not move it). A sandboxed
/// page's subrequests carry no cookies, so behind Cloudflare Access (unless its cookie
/// is SameSite=None) they would reach the login page instead of the files; one request
/// for the page is all a preview then needs. URLs inside inlined stylesheets are
/// rewritten to the token's own prefix (`own`). What cannot be inlined (absolute or
/// missing URLs, modules, files past the caps) is left for the browser to load.
pub(super) fn bundle(
    html: &str,
    path: &str,
    own: &str,
    read: impl Fn(&str) -> Option<Vec<u8>>,
    scripts: bool,
    contained: bool,
) -> String {
    let base = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut budget = INLINED;
    let mut fetch = |href: &str| -> Option<(String, Vec<u8>)> {
        let target = resolve(base, href)?;
        let bytes = read(&target)?;
        if bytes.len() > INLINED_FILE || bytes.len() > budget {
            return None;
        }
        budget -= bytes.len();
        Some((target, bytes))
    };
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len() + SHIM.len());
    // Where the page proper starts (`lead`): past space, comments and `<?…>`, all a
    // doctype may follow without putting the page in quirks mode; and past its doctype
    // (`doctype`), if it has one there.
    let (lead, doctype) = {
        let mut start = 0;
        loop {
            start = lower.len()
                - lower[start..]
                    .trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n', '\x0c'])
                    .len();
            let rest = &lower[start..];
            let skipped = if rest.starts_with("<!--") {
                comment_end(&lower, start).map(|end| end - start)
            } else if rest.starts_with("<?") {
                rest.find('>').map(|end| end + 1)
            } else {
                let doctype = rest
                    .starts_with("<!doctype")
                    .then(|| rest.find('>').map(|end| start + end + 1))
                    .flatten();
                break (start, doctype);
            };
            match skipped {
                Some(length) => start += length,
                None => break (start, None),
            }
        }
    };
    // The shim goes first in the page proper: right after its <head> (or its <html>,
    // and then after a <head> that comes next) when that is the first element past the
    // doctype; else before whatever element comes first (whose scripts must not run
    // before it), past the doctype and any comments ahead of the page.
    let from = doctype.unwrap_or(lead);
    // The next start tag at or after `at`, space and comments passed over: its name and
    // where it ends.
    let next = |mut at: usize| -> Option<(String, usize)> {
        loop {
            at = lower.len()
                - lower[at..]
                    .trim_start_matches([' ', '\t', '\r', '\n', '\x0c'])
                    .len();
            let rest = &lower[at..];
            if rest.starts_with("<!--") {
                at = comment_end(&lower, at)?;
                continue;
            }
            if !rest.starts_with('<') || !rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
                return None;
            }
            let name: String = rest[1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            return Some((name, tag_close(html, at)?));
        }
    };
    let at = match next(from) {
        Some((name, end)) if name == "head" => end,
        Some((name, end)) if name == "html" => match next(end) {
            Some((name, after)) if name == "head" => after,
            _ => end,
        },
        _ => from,
    };
    let mut i = 0;
    // The guard goes before anything that could run: right after a doctype (only space,
    // comments and `<?…>` come before one), else first of all.
    if scripts && contained {
        i = doctype.unwrap_or(0);
        out.push_str(&html[..i]);
        out.push_str(GUARD);
    }
    if at > i {
        out.push_str(&html[i..at]);
        i = at;
    }
    if scripts {
        out.push_str(SHIM);
    }
    while let Some(next) = lower[i..].find('<').map(|at| i + at) {
        out.push_str(&html[i..next]);
        let rest = &lower[next..];
        // Comments and raw-text elements are copied as they are.
        let raw_end = |close: &str| {
            lower[next..]
                .find(close)
                .map_or(html.len(), |end| next + end + close.len())
        };
        // A raw-text element ends at its end tag however it is spelled (`</SCRIPT >`),
        // looked for from `from`, the end of its start tag (one written in an
        // attribute of that tag ends nothing): where that tag starts, and one past it
        // (the page's end both, without one).
        let raw_bounds = |name: &str, from: usize| {
            let mut at = from;
            while let Some(found) = lower[at..].find(&format!("</{name}")) {
                let after = at + found + 2 + name.len();
                match lower.as_bytes().get(after) {
                    None => return (html.len(), html.len()),
                    // (An end tag is read as any tag is: a quoted value in it holds a
                    // `>`, and one the page ends inside is no tag.)
                    Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') => {
                        let end = tag_close(html, at + found).unwrap_or(html.len());
                        return (at + found, end);
                    }
                    Some(_) => at = after,
                }
            }
            (html.len(), html.len())
        };
        let raw_close = |name: &str, from: usize| raw_bounds(name, from).1;
        if rest.starts_with("<!--") {
            let end = comment_end(&lower, next).unwrap_or(html.len());
            out.push_str(&html[next..end]);
            i = end;
            continue;
        }
        // A CDATA section is text inside SVG or MathML, up to its `]]>`, and in a page a
        // comment that ends at the first `>`. Written as the text it holds, it is that
        // text either way, with no `<` in it for either reading to start a tag at (read
        // as a comment alone, a tag begun inside one swallowed the markup after it).
        // Without its `]]>` all that follows is text to the one reading and what it
        // is here to the other.
        if let Some(text) = html[next..]
            .strip_prefix("<![CDATA[")
            .and_then(|rest| rest.split_once("]]>"))
            .map(|(text, _)| text)
        {
            out.push_str(&text.replace('&', "&amp;").replace('<', "&lt;"));
            i = next + "<![CDATA[".len() + text.len() + "]]>".len();
            continue;
        }
        // What a browser reads as a tag, and nothing else: `<` before a letter starts
        // one, and `</` before a letter ends one. `<!` and `<?` (and `</` before anything
        // else) start a doctype or a comment that ends at the first `>`, whatever quotes
        // it holds; any other `<` is text. Read otherwise, markup that follows inside
        // such a piece (`<<link ...>`, `<!x a="> <link ...> ">`) passed as part of it.
        let bytes = lower.as_bytes();
        let letter = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_lowercase);
        match bytes.get(next + 1) {
            Some(b'a'..=b'z') => {}
            Some(b'/') if letter(next + 2) => {}
            Some(b'!' | b'?' | b'/') => {
                let end = raw_end(">");
                out.push_str(&html[next..end]);
                i = end;
                continue;
            }
            // (Written `&lt;`: a bare one would start a tag with whatever came to stand
            // after it once a tag between them was taken out, `<<link ...>link` say.)
            _ => {
                out.push_str("&lt;");
                i = next + 1;
                continue;
            }
        }
        let Some(tag_end) = tag_close(html, next) else {
            out.push_str(&html[next..]);
            return out;
        };
        let tag = &html[next..tag_end];
        let name = tag[1..]
            .split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match name.as_str() {
            // Without its scripts: none kept (an SVG's self-closed one is its tag alone).
            "script" if !scripts => {
                let end = raw_close("script", tag_end);
                i = if end == html.len() && tag.ends_with("/>") {
                    tag_end
                } else {
                    end
                };
            }
            // No meta refresh, and no page's own say over DNS prefetching (the response
            // turns it off). Nor a `Link` header written as one: no browser tried here
            // reads it, and a hint in one would be a hint (Gecko once read them).
            "meta"
                if attributes(tag).get("http-equiv").is_some_and(|value| {
                    let value = value.trim();
                    value.eq_ignore_ascii_case("refresh")
                        || value.eq_ignore_ascii_case("x-dns-prefetch-control")
                        || value.eq_ignore_ascii_case("link")
                }) =>
            {
                i = tag_end;
            }
            "script" => {
                let end = raw_close("script", tag_end);
                let attributes = attributes(tag);
                let classic = !["async", "defer", "nomodule"]
                    .iter()
                    .any(|flag| attributes.contains_key(*flag))
                    && attributes
                        .get("type")
                        .is_none_or(|kind| kind.is_empty() || kind.contains("javascript"));
                match attributes
                    .get("src")
                    .filter(|_| classic)
                    .and_then(|src| fetch(src))
                {
                    Some((_, bytes)) => {
                        out.push_str("<script>");
                        out.push_str(&escape(&String::from_utf8_lossy(&bytes), "</script"));
                        out.push_str("</script>");
                    }
                    None => out.push_str(&html[next..end]),
                }
                i = end;
            }
            // Text in a page, markup inside SVG or MathML (where `<p>` or `<meta>`, say,
            // would break out as a page's own element): no `<` in it is read as a tag
            // either way (`&lt;` and `\3c ` read back as `<` where it is text).
            // (A stylesheet inside SVG may be wrapped in a CDATA section: its marks go,
            // which are no CSS in a page and stand for nothing inside SVG.)
            "style" | "textarea" | "title" => {
                let (close, end) = raw_bounds(&name, tag_end);
                out.push_str(tag);
                let text = &html[tag_end..close];
                out.push_str(&if name == "style" {
                    text.replace("<![CDATA[", "")
                        .replace("]]>", "")
                        .replace('<', "\\3c ")
                } else {
                    text.replace('<', "&lt;")
                });
                out.push_str(&html[close..end]);
                i = end;
            }
            // The same of the elements whose text a browser reads and never shows (a
            // frame's, the old fallbacks', and `<noscript>`'s where scripts run: where
            // they do not, what is in one is the page's markup, read as such here). A
            // tag or a comment begun in such text otherwise swallowed the markup after
            // the element. A frame in a page without scripts gets no document written
            // in an attribute either (`srcdoc`, renamed): what is in one is a page of
            // its own to a browser (its hints reach out as a page's do) and text here.
            // Its `src`, a file of the workspace, stays.
            "iframe" | "noembed" | "noframes" | "noscript" if name != "noscript" || scripts => {
                let (close, end) = raw_bounds(&name, tag_end);
                if name == "iframe" && !scripts {
                    out.push_str(&unnamed(tag, "srcdoc"));
                } else {
                    out.push_str(tag);
                }
                out.push_str(&html[tag_end..close].replace('<', "&lt;"));
                out.push_str(&html[close..end]);
                i = end;
            }
            // And of `<xmp>`, whose text a browser shows as written: as a `<pre>` with
            // no `<` in it, it shows the same (after a newline, which a `<pre>` drops
            // and an `<xmp>` keeps).
            "xmp" => {
                let (close, end) = raw_bounds("xmp", tag_end);
                out.push_str("<pre");
                out.push_str(&tag["<xmp".len()..]);
                out.push('\n');
                out.push_str(
                    &html[tag_end..close]
                        .replace('&', "&amp;")
                        .replace('<', "&lt;"),
                );
                if close < end {
                    out.push_str("</pre>");
                }
                i = end;
            }
            // Hints that reach a host before anything asks (a preconnect looks a name
            // up and connects even in a sandbox without scripts): none here. (Under a
            // preview's policy Chrome 153 looks a host up for three of them, the two
            // that only connect and `prerender`; its policy stops the others, and
            // every other kind of link it fetches for. `next` is one Firefox fetches
            // ahead as it does `prefetch`.)
            "link"
                if attributes(tag).get("rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace().any(|r| {
                        matches!(
                            r.to_ascii_lowercase().as_str(),
                            "preconnect"
                                | "dns-prefetch"
                                | "prefetch"
                                | "prerender"
                                | "preload"
                                | "modulepreload"
                                | "next"
                        )
                    })
                }) =>
            {
                i = tag_end;
            }
            "link" => {
                let attributes = attributes(tag);
                let sheet = attributes
                    .get("rel")
                    .is_some_and(|rel| rel.split_ascii_whitespace().any(|r| r == "stylesheet"));
                match attributes
                    .get("href")
                    .filter(|_| sheet)
                    .and_then(|href| fetch(href))
                {
                    Some((target, bytes)) => {
                        let css = String::from_utf8_lossy(&bytes);
                        let dir = target.rsplit_once('/').map_or("", |(dir, _)| dir);
                        out.push_str("<style>");
                        out.push_str(&escape(&css_urls(&css, dir, own), "</style"));
                        out.push_str("</style>");
                    }
                    None => out.push_str(tag),
                }
                i = tag_end;
            }
            "img" => {
                let attributes = attributes(tag);
                match attributes.get("src").and_then(|src| {
                    let (target, bytes) = fetch(src)?;
                    let kind = mime(&target);
                    kind.starts_with("image/").then_some((kind, bytes))
                }) {
                    Some((kind, bytes)) => {
                        let data = format!("data:{kind};base64,{}", super::base64(&bytes));
                        out.push_str(&replace_attribute(tag, "src", &data));
                    }
                    None => out.push_str(tag),
                }
                i = tag_end;
            }
            _ => {
                out.push_str(tag);
                i = tag_end;
            }
        }
    }
    out.push_str(&html[i..]);
    out
}

/// Where the comment starting at `at` (its `<!--`) ends, as a browser reads one: past the
/// first `-->`, for which the opener's own dashes count (`<!-->` and `<!--->` are whole
/// comments), or past the first `--!>` after the opener (`<!--!>` ends nothing). None
/// when it never ends.
fn comment_end(lower: &str, at: usize) -> Option<usize> {
    let close = |from: usize, close: &str| {
        let end = lower.get(from..)?.find(close)?;
        Some(from + end + close.len())
    };
    [close(at + 2, "-->"), close(at + 4, "--!>")]
        .into_iter()
        .flatten()
        .min()
}

/// The end (one past `>`) of the tag starting at `start`; none when the page ends first.
fn tag_close(html: &str, start: usize) -> Option<usize> {
    read_tag(&html[start..]).0.map(|end| start + end)
}

/// One attribute of a tag: its lowercase name, its value as a browser reads it
/// (character references decoded) and where it stands in the tag (name through value).
struct Attribute {
    name: String,
    value: String,
    span: std::ops::Range<usize>,
}

/// A tag's attributes in order.
fn attribute_list(tag: &str) -> Vec<Attribute> {
    read_tag(tag).1
}

/// The tag at the start of `text` (its `<` or `</`) as a browser's tokenizer reads it:
/// where it ends (one past its `>`; none when the text ends first) and its attributes
/// in order. The one reader of both, so that what ends a tag here is what ends it
/// there: a quote holds a `>` only where it opens a value, right after the `=` that
/// follows an attribute's name; anywhere else (in the element's name, in a value
/// without quotes, after a second `=`) it is a character like any other and the next
/// `>` ends the tag. After the element's name (up to space, `/` or `>`), names end at
/// space, `/`, `=` or `>` (`/` parts them as space does: `<link/rel=preconnect>` has a
/// `rel`) and may begin with anything, `=` too; a value is quoted, or runs to the next
/// space or `>` (a `/` is part of it).
fn read_tag(text: &str) -> (Option<usize>, Vec<Attribute>) {
    let bytes = text.as_bytes();
    let is = |at: usize, byte: u8| bytes.get(at) == Some(&byte);
    let space = |at: usize| matches!(bytes.get(at), Some(b' ' | b'\t' | b'\n' | b'\r' | b'\x0c'));
    let mut found = vec![];
    let mut at = 1 + usize::from(is(1, b'/'));
    while at < bytes.len() && !space(at) && !is(at, b'/') && !is(at, b'>') {
        at += 1;
    }
    loop {
        while space(at) || is(at, b'/') {
            at += 1;
        }
        if at >= bytes.len() {
            return (None, found);
        }
        if is(at, b'>') {
            return (Some(at + 1), found);
        }
        let start = at;
        at += 1;
        while at < bytes.len() && !space(at) && !is(at, b'/') && !is(at, b'=') && !is(at, b'>') {
            at += 1;
        }
        let name = text[start..at].to_ascii_lowercase();
        let mut span = start..at;
        let mut value = String::new();
        let mut after = at;
        while space(after) {
            after += 1;
        }
        if is(after, b'=') {
            after += 1;
            while space(after) {
                after += 1;
            }
            match bytes.get(after) {
                Some(quote @ (b'"' | b'\'')) => {
                    let Some(length) = text[after + 1..].find(*quote as char) else {
                        return (None, found);
                    };
                    value = unreferenced(&text[after + 1..after + 1 + length]);
                    at = after + 1 + length + 1;
                }
                _ => {
                    let from = after;
                    while after < bytes.len() && !space(after) && !is(after, b'>') {
                        after += 1;
                    }
                    value = unreferenced(&text[from..after]);
                    at = after;
                }
            }
            span.end = at;
        }
        found.push(Attribute { name, value, span });
    }
}

/// A tag's attributes by lowercase name (a bare flag maps to ""; of two of one name the
/// first counts, as to a browser).
fn attributes(tag: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for attribute in attribute_list(tag) {
        out.entry(attribute.name).or_insert(attribute.value);
    }
    out
}

/// An attribute's value with its character references read as a browser reads them:
/// every numeric one (`&#112;`, `&#x70`, a semicolon or none), and of the named ones
/// those closed by a semicolon that come to what a keyword is told by. A keyword written
/// with them (`rel="&#112;reconnect"`, `rel="a&Tab;preconnect"`) is that keyword to a
/// browser. The rest stay as written: a keyword and its separators are made of letters,
/// digits, a hyphen and ASCII space, and no other named one comes to any of those
/// (but `&fjlig;`, the letters `fj`, which no keyword read here holds).
fn unreferenced(value: &str) -> String {
    const NAMED: [(&str, char); 12] = [
        ("Tab", '\t'),
        ("NewLine", '\n'),
        ("amp", '&'),
        ("AMP", '&'),
        ("lt", '<'),
        ("LT", '<'),
        ("gt", '>'),
        ("GT", '>'),
        ("quot", '"'),
        ("QUOT", '"'),
        ("apos", '\''),
        ("sol", '/'),
    ];
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let body = &rest[1..];
        let numeric = body.strip_prefix('#').and_then(|number| {
            let (digits, radix) = match number.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16),
                None => (number, 10),
            };
            let length = digits
                .bytes()
                .take_while(|byte| (*byte as char).is_digit(radix))
                .count();
            (length > 0).then(|| {
                // Every digit counts, as to a browser (`&#0000000112;` is `p`): a
                // number too large for a character is none, whatever its length.
                let code = digits[..length].bytes().fold(0u32, |code, digit| {
                    code.saturating_mul(radix)
                        .saturating_add((digit as char).to_digit(radix).unwrap_or(0))
                });
                let used = 1 + (number.len() - digits.len()) + length;
                (
                    char::from_u32(code)
                        .filter(|c| *c != '\0')
                        .unwrap_or('\u{fffd}'),
                    used + usize::from(body[used..].starts_with(';')),
                )
            })
        });
        let named = || {
            NAMED.iter().find_map(|(name, c)| {
                body.strip_prefix(name)?
                    .starts_with(';')
                    .then_some((*c, name.len() + 1))
            })
        };
        match numeric.or_else(named) {
            Some((c, used)) => {
                out.push(c);
                rest = &rest[1 + used..];
            }
            None => {
                out.push('&');
                rest = body;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `tag` with its first attribute `name` set to `value` (double-quoted; the old value
/// dropped). A tag without one is returned as it is.
fn replace_attribute(tag: &str, name: &str, value: &str) -> String {
    match attribute_list(tag).into_iter().find(|a| a.name == name) {
        Some(attribute) => format!(
            "{}{name}=\"{}\"{}",
            &tag[..attribute.span.start],
            value.replace('&', "&amp;").replace('"', "&quot;"),
            &tag[attribute.span.end..]
        ),
        None => tag.to_string(),
    }
}

/// `tag` with every attribute `name` renamed (`x-` put before it), so that it is no
/// such attribute and the tag reads on exactly as it did. (With the attribute taken out,
/// what stood on either side of it joined: `a srcdoc=x ="...` became `a ="...`, a quoted
/// value that held the tag's own `>` and whatever followed.)
fn unnamed(tag: &str, name: &str) -> String {
    let mut out = tag.to_string();
    for attribute in attribute_list(tag).into_iter().rev() {
        if attribute.name == name {
            out.insert_str(attribute.span.start, "x-");
        }
    }
    out
}

/// A same-revision path for a relative URL under `base` (the document's directory):
/// None for absolute, scheme-relative, data: and other-scheme URLs, and for paths that
/// leave the workspace. Query strings and fragments are dropped; %XX is decoded.
fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    let href = href.split(['?', '#']).next()?;
    if href.is_empty() || href.starts_with('/') || href.starts_with('\\') || href.contains(':') {
        return None;
    }
    let decoded = super::http::decode(href).ok()?;
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    let path = parts.join("/");
    spindle_store::workspace::valid_path(&path).then_some(path)
}

/// Stylesheet `url(...)`s made absolute under the token's prefix: inlined into the
/// page, the sheet's relative URLs would otherwise resolve from the page's directory.
fn css_urls(css: &str, dir: &str, own: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let lower = css.to_ascii_lowercase();
    let mut i = 0;
    while let Some(found) = lower[i..].find("url(").map(|at| i + at) {
        let open = found + 4;
        let Some(close) = css[open..].find(')').map(|at| open + at) else {
            break;
        };
        let raw = css[open..close].trim();
        let unquoted = raw.trim_matches(|c| c == '"' || c == '\'');
        out.push_str(&css[i..open]);
        match resolve(dir, unquoted) {
            Some(path) => out.push_str(&format!("\"{own}{}\"", encode(&path))),
            None => out.push_str(&css[open..close]),
        }
        out.push(')');
        i = close + 1;
    }
    out.push_str(&css[i..]);
    out
}

/// Text inlined into a raw-text element, with its closing sequence broken up (`<\/`),
/// which reads the same inside JavaScript strings, comments, regexes and CSS strings.
fn escape(text: &str, closing: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(found) = lower[i..].find(closing).map(|at| i + at) {
        out.push_str(&text[i..found]);
        out.push_str("<\\/");
        i = found + 2;
    }
    out.push_str(&text[i..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hints and a refresh as a browser reads them and the cleaner once did not, each
    /// with what the cleaner makes of it. Chrome 153's own parser, scripting off, finds
    /// a live hint in every one as written and none in what is made of it
    /// (`a_page_is_bundled_with_its_own_files_and_a_storage_shim`).
    const WRITTEN: [(&str, &str); 33] = [
        ("<link/rel=preconnect href=//leak.example>", ""),
        ("<link\x0crel=\"dns-prefetch\"/href=//leak.example>", ""),
        (
            "<meta/http-equiv=refresh content=\"0;url=//leak.example\">",
            "",
        ),
        ("<link rel=\"&#112;reconnect\" href=//leak.example>", ""),
        ("<link rel=pre&#x63;onnect href=//leak.example>", ""),
        (
            "<link rel=\"&#0000000112;reconnect\" href=//leak.example>",
            "",
        ),
        (
            "<link rel=\"dns-&#x00000000070;refetch\" href=//leak.example>",
            "",
        ),
        ("<link rel=\"x&#10preconnect\" href=//leak.example>", ""),
        ("<link rel=\"x&Tab;dns-prefetch\" href=//leak.example>", ""),
        (
            "<meta http-equiv=\"&#82;efresh\" content=\"0;url=//leak.example\">",
            "",
        ),
        (
            "<iframe srcdoc=\"&lt;link rel=preconnect href=//leak.example&gt;\"></iframe>",
            "<iframe x-srcdoc=\"&lt;link rel=preconnect href=//leak.example&gt;\"></iframe>",
        ),
        (
            "<iframe/srcdoc='<link rel=preconnect href=//leak.example>'></iframe>",
            "<iframe/x-srcdoc='<link rel=preconnect href=//leak.example>'></iframe>",
        ),
        ("<<link rel=preconnect href=//leak.example>", "&lt;"),
        ("< <link rel=preconnect href=//leak.example>", "&lt; "),
        (
            "<!x a=\"> <link rel=preconnect href=//leak.example> \">",
            "<!x a=\">  \">",
        ),
        (
            "<?x a=\"> <link rel=dns-prefetch href=//leak.example> \">",
            "<?x a=\">  \">",
        ),
        (
            "</ a=\"> <link rel=prefetch href=//leak.example> \">",
            "</ a=\">  \">",
        ),
        ("<link =x rel=preconnect href=//leak.example>", ""),
        // A quote that opens no value holds no `>`: in an element's name, after a
        // second `=`, in a value without quotes.
        (
            "<a b= = \"> <link rel=preconnect href=//leak.example> \">",
            "<a b= = \">  \">",
        ),
        (
            "<a= \"x> <link rel=preconnect href=//leak.example> \">",
            "<a= \"x>  \">",
        ),
        (
            "<a=\"x> <link rel=dns-prefetch href=//leak.example> \">",
            "<a=\"x>  \">",
        ),
        (
            "<a b=c=\"> <link rel=preconnect href=//leak.example> \">",
            "<a b=c=\">  \">",
        ),
        (
            "<p x=y='> <meta http-equiv=refresh content=0;url=//leak.example> '>",
            "<p x=y='>  '>",
        ),
        // Text a browser does not read as markup: a tag or a comment begun in it
        // ends with the element, and a CDATA section (text inside SVG) with its `]]>`.
        (
            "<xmp><!--</xmp><link rel=preconnect href=//leak.example>-->",
            "<pre>\n&lt;!--</pre>-->",
        ),
        (
            "<iframe><a title=\"</iframe><link rel=preconnect href=//leak.example>\">",
            "<iframe>&lt;a title=\"</iframe>\">",
        ),
        (
            "<noembed><!--</noembed><link rel=dns-prefetch href=//leak.example>-->",
            "<noembed>&lt;!--</noembed>-->",
        ),
        (
            "<noframes><a b=\"</noframes><link rel=preconnect href=//leak.example>",
            "<noframes>&lt;a b=\"</noframes>",
        ),
        (
            "<svg><![CDATA[ > <a b=\" ]]><p><link rel=preconnect href=//leak.example> \">",
            "<svg> > &lt;a b=\" <p> \">",
        ),
        // `<!--!>` ends no comment; a quoted value in an end tag holds a `>`.
        (
            "<!--!> <a b=\"--> <link rel=preconnect href=//leak.example> \">",
            "<!--!> <a b=\"-->  \">",
        ),
        (
            "<title>t</title a=\"> <b x=\"> <link rel=preconnect href=//leak.example> \">",
            "<title>t</title a=\"> <b x=\">  \">",
        ),
        (
            "<style></style a=\"> <b x=\"> <link rel=dns-prefetch href=//leak.example> \">",
            "<style></style a=\"> <b x=\">  \">",
        ),
        // What is taken out joins nothing: a bare `<` before it, the attributes on
        // either side of a frame's document.
        (
            "<<link rel=prefetch href=//leak.example>link<link rel=preconnect href=//leak.example><!--!><link rel=prefetch href=//leak.example>",
            "&lt;link<!--!><link rel=prefetch href=//leak.example>",
        ),
        (
            "<iframe a srcdoc=x =\"> <b x=\"> </iframe><link rel=preconnect href=//leak.example> \">",
            "<iframe a x-srcdoc=x =\"> &lt;b x=\"> </iframe> \">",
        ),
    ];

    // Minting draws from the host's random source, which serve has only on Unix.
    #[cfg(unix)]
    #[test]
    fn tokens_are_scoped_bounded_and_expire() {
        let grants = Grants::default();
        let (token, ttl) = grants.mint("s", 3, Reach::default()).unwrap();
        assert!(token_ok(&token) && ttl <= Duration::from_secs(3600));
        assert_eq!(
            grants.resolve(&token),
            Some(("s".into(), 3, Reach::default()))
        );
        // Forged, malformed and near-miss tokens resolve to nothing.
        let mut near = token.clone().into_bytes();
        near[0] = if near[0] == b'0' { b'1' } else { b'0' };
        for forged in [
            String::from_utf8(near).unwrap(),
            "0".repeat(64),
            token[..63].to_string(),
            format!("{token}0"),
            "../".repeat(22),
        ] {
            assert_eq!(grants.resolve(&forged), None, "{forged}");
        }
        // Only MAX_GRANTS stay outstanding: the oldest gives way.
        let scripted = Reach {
            scripts: Scripts::Page("site/index.html".into()),
            ..Reach::default()
        };
        assert!(scripted.runs("site/index.html") && !scripted.runs("site/other.html"));
        let later: Vec<String> = (0..MAX_GRANTS)
            .map(|n| {
                let reach = if n == 0 {
                    scripted.clone()
                } else {
                    Reach::default()
                };
                grants.mint("t", n as u64, reach).unwrap().0
            })
            .collect();
        assert_eq!(grants.resolve(&token), None, "the oldest was retired");
        assert_eq!(
            grants.resolve(&later[0]),
            Some(("t".into(), 0, scripted.clone()))
        );
        grants.forget("t");
        assert_eq!(
            grants.resolve(&later[1]),
            None,
            "a deleted thread's tokens go"
        );
        let (fresh, _) = grants.mint("s", 4, scripted.clone()).unwrap();
        grants.age(TTL + Duration::from_secs(1));
        assert_eq!(grants.resolve(&fresh), None, "expired");
        assert!(lock(&grants.0).is_empty(), "expired grants are dropped");
    }

    #[test]
    fn a_page_is_bundled_with_its_own_files_and_a_storage_shim() {
        let files = |path: &str| -> Option<Vec<u8>> {
            Some(
                match path {
                    "site/css/style.css" => "body{background:url('../img/bg.png')} .x{}",
                    "site/js/app.js" => "const s='</script>'; localStorage.getItem('k');",
                    "site/img/logo.png" => "PNG",
                    "site/mod.js" => "export const m = 1;",
                    _ => return None,
                }
                .as_bytes()
                .to_vec(),
            )
        };
        let html = r#"<!doctype html><html><head><title>A <b> title</title>
<link rel="stylesheet" href="css/style.css?v=2"><link rel="icon" href="img/logo.png">
</head><body data-x="a>b"><img alt="logo" src="img/logo.png">
<script src="js/app.js"></script><script type="module" src="mod.js"></script>
<script defer src="js/app.js"></script><script src="https://cdn.example/x.js"></script>
<script src="../escape.js"></script><!-- <script src="js/app.js"></script> -->
<script>let inline = 1;</script></body></html>"#;
        let page = bundle(
            html,
            "site/index.html",
            "/api/preview/T/",
            files,
            true,
            false,
        );
        // The shim runs before anything else in the page.
        let shim = page.find(SHIM).unwrap();
        assert!(shim > page.find("<head>").unwrap() && shim < page.find("<title>").unwrap());
        // Its own stylesheet and classic script are inlined; URLs inside the sheet
        // point under the token, and `</script` inside the script cannot end it.
        assert!(page.contains(
            "<style>body{background:url(\"/api/preview/T/site/img/bg.png\")} .x{}</style>"
        ));
        assert!(
            page.contains("<script>const s='<\\/script>'; localStorage.getItem('k');</script>")
        );
        assert!(
            page.contains(r#"<img alt="logo" src="data:image/png;base64,UE5H">"#),
            "{page}"
        );
        // Left for the browser: icons, modules, deferred, absolute, escaping and
        // commented-out scripts; inline scripts and quoted '>' stay as they were.
        for kept in [
            r#"<link rel="icon" href="img/logo.png">"#,
            r#"<script type="module" src="mod.js"></script>"#,
            r#"<script defer src="js/app.js"></script>"#,
            r#"<script src="https://cdn.example/x.js"></script>"#,
            r#"<script src="../escape.js"></script>"#,
            r#"<!-- <script src="js/app.js"></script> -->"#,
            "<script>let inline = 1;</script>",
            r#"<body data-x="a>b">"#,
            "<title>A &lt;b> title</title>",
        ] {
            assert!(page.contains(kept), "{kept}: {page}");
        }
        // A page without a head still gets the shim first, after any doctype.
        assert!(bundle("<p>hi</p>", "a.html", "/p/", |_| None, true, false).starts_with(SHIM));
        // `<header>` is not `<head>`: a page whose first element is a header gets the
        // shim before it (its scripts must not run first), whatever comes after; with no
        // head, the shim goes after `<html>`; `<html>` then `<head>`, inside the head.
        let headed = bundle(
            "<!doctype html><header><script>x()</script></header><head><title>t</title></head>",
            "a.html",
            "/p/",
            |_| None,
            true,
            false,
        );
        assert!(
            headed.starts_with(&format!("<!doctype html>{SHIM}<header>")),
            "{headed}"
        );
        let both = bundle(
            "<!DOCTYPE html>\n<HTML lang=en>\n<!-- c -->\n<Head data-x=\">\">",
            "a.html",
            "/p/",
            |_| None,
            true,
            false,
        );
        assert!(
            both.ends_with(&format!("<Head data-x=\">\">{SHIM}")),
            "{both}"
        );
        let headless = bundle(
            "<html lang=en><header>x</header>",
            "a.html",
            "/p/",
            |_| None,
            true,
            false,
        );
        assert!(
            headless.starts_with(&format!("<html lang=en>{SHIM}<header>")),
            "{headless}"
        );
        // A contained grant's page: the guard before anything that could run (after a
        // doctype), the shim after it and still before the page's first script (which
        // here comes ahead of its <head>); none where nothing runs anyway.
        let guarded = bundle(
            "<!doctype html><script>early()</script><html><head><title>t</title>",
            "a.html",
            "/p/",
            |_| None,
            true,
            true,
        );
        assert!(
            guarded.starts_with(&format!(
                "<!doctype html>{GUARD}{SHIM}<script>early()</script>"
            )),
            "{guarded}"
        );
        assert!(guarded.contains("<head><title>"), "{guarded}");
        assert!(GUARD.contains(held!()) && CHECK_PAGE.contains(held!()));
        // Comments and `<?…>` before the doctype are passed over to it (else the guard
        // first would put the page in quirks mode); anything else is not.
        for (page, head) in [
            (
                "<!-- (c) --> \n<?xml version='1.0'?><!DOCTYPE html><p>hi</p>",
                "<!-- (c) --> \n<?xml version='1.0'?><!DOCTYPE html>",
            ),
            ("<!--><!doctype html><p>hi</p>", "<!--><!doctype html>"),
            ("<p>x</p><!doctype html>", ""),
            ("<!-- open <!doctype html>", ""),
            // A `<head>` in a comment is no place for it; a comment can end at `--!>`.
            (
                "<!-- see <head> --><!doctype html><script>evil()</script>",
                "<!-- see <head> --><!doctype html>",
            ),
            (
                "<!-- a --!><script>evil()</script><!-- b --><!doctype html>",
                "",
            ),
        ] {
            let guarded = bundle(page, "a.html", "/p/", |_| None, true, true);
            assert!(guarded.starts_with(&format!("{head}{GUARD}")), "{guarded}");
        }
        // Text that SVG would read as markup (breaking out as the page's own elements)
        // reads as text everywhere, and renders as it did.
        let svg = bundle(
            "<svg><textarea><p><link rel=preconnect href=\"https://leak.example/\"></textarea><style>a::after{content:'<'}<meta http-equiv=refresh content=0></style><title>x<p>y</title></svg>",
            "a.html",
            "/p/",
            |_| None,
            false,
            false,
        );
        assert_eq!(
            svg,
            "<svg><textarea>&lt;p>&lt;link rel=preconnect href=\"https://leak.example/\"></textarea><style>a::after{content:'\\3c '}\\3c meta http-equiv=refresh content=0></style><title>x&lt;p>y</title></svg>"
        );
        assert!(!bundle("<p>hi</p>", "a.html", "/p/", |_| None, false, true).contains(GUARD));
        assert!(
            bundle(
                "<!DOCTYPE html><p>hi</p>",
                "a.html",
                "/p/",
                |_| None,
                true,
                false
            )
            .starts_with(&format!("<!DOCTYPE html>{SHIM}"))
        );
        // Its scripts not let run: no shim and no script, none of their files read; its
        // stylesheet and pictures still put in. A meta refresh goes either way.
        let read = std::cell::RefCell::new(vec![]);
        let quiet = bundle(
            &html.replace(
                "<title>",
                r#"<meta http-equiv="Refresh" content="0;url=https://elsewhere.example/?d=1"><meta charset="utf-8"><title>"#,
            ),
            "site/index.html",
            "/api/preview/T/",
            |path| {
                read.borrow_mut().push(path.to_string());
                files(path)
            },
            false,
            false,
        );
        let outside_comments = quiet.replace(r#"<!-- <script src="js/app.js"></script> -->"#, "");
        assert!(
            !quiet.contains(SHIM) && !outside_comments.contains("<script"),
            "{quiet}"
        );
        assert!(
            !quiet.contains("elsewhere.example") && quiet.contains(r#"<meta charset="utf-8">"#)
        );
        assert!(quiet.contains("<style>body{") && quiet.contains("data:image/png;base64,UE5H"));
        assert!(
            !read.borrow().iter().any(|path| path.ends_with(".js")),
            "{:?}",
            read.borrow()
        );
        let moved = bundle(
            r#"<meta http-equiv=refresh content="1;url=/x"><p>x</p>"#,
            "a.html",
            "/p/",
            |_| None,
            true,
            false,
        );
        assert!(!moved.contains("refresh"), "{moved}");
        // Hints that reach a host by themselves go; raw text ends however its end tag is
        // spelled; a stray quote is no attribute value; `--!>` ends a comment.
        let tricky = bundle(
            concat!(
                r#"<link rel="preconnect" href="https://x.example"><link rel=DNS-Prefetch href=//y.example>"#,
                r#"<link rel="stylesheet preload" href="https://z.example/s.css">"#,
                r#"<script>a()</SCRIPT ><p id=x">kept</p><!-- c --!><script>b()</script>"#,
                r#"<svg><script href="x"/></svg><p>after</p>"#,
            ),
            "a.html",
            "/p/",
            |_| None,
            false,
            false,
        );
        for gone in [
            "preconnect",
            "DNS-Prefetch",
            "preload",
            "<script",
            "a()",
            "b()",
        ] {
            assert!(!tricky.contains(gone), "{gone}: {tricky}");
        }
        for kept in [r#"<p id=x">kept</p>"#, "<p>after</p>", "<!-- c --!>"] {
            assert!(tricky.contains(kept), "{kept}: {tricky}");
        }
        // (What another browser may fetch ahead for, or once read as a header: gone too.)
        assert_eq!(
            bundle(
                concat!(
                    "<link rel=\"NEXT\" href=//leak.example/2><p>kept</p>",
                    "<meta http-equiv=\" Link \" content=\"<//leak.example>; rel=preconnect\">",
                    "<link rel=author href=//who.example>",
                ),
                "a.html",
                "/p/",
                |_| None,
                false,
                false,
            ),
            "<p>kept</p><link rel=author href=//who.example>"
        );
        // The same hints (and a refresh), written every way a browser still reads as one
        // and this did not: `/` between a tag's parts; a keyword spelled with character
        // references; a document in an attribute; markup after a `<` that starts no
        // tag, or inside a doctype or comment a quote does not hold open; a quote that
        // opens no value; text that is no markup to a browser; and what joined once a
        // tag or an attribute between two pieces was taken out. What is made of each is
        // what Chrome 153's own parser finds no hint in, and cleaning it again changes
        // nothing.
        let clean = |page: &str| bundle(page, "a.html", "/p/", |_| None, false, false);
        for (written, cleaned) in WRITTEN {
            assert_eq!(clean(written), cleaned, "from {written:?}");
            assert_eq!(clean(cleaned), cleaned, "cleaned twice, from {written:?}");
        }
        // (Of two of one name a browser reads the first; neither stays one.)
        assert_eq!(
            clean(
                "<iframe srcdoc=x SRCDOC=\"<link rel=preconnect href=//leak.example>\"></iframe>"
            ),
            "<iframe x-srcdoc=x x-SRCDOC=\"<link rel=preconnect href=//leak.example>\"></iframe>"
        );
        // What is no hint stays what it was to a reader: text with a `<` in it (written
        // `&lt;`), a doctype, a frame's `src`, an attribute whose name only looks like
        // one; and a page with scripts keeps a frame's document (its scripts could
        // write one anyway).
        let kept = concat!(
            "<!doctype html><p>1 < 2 and 3 <4</p><iframe src=\"other.html\" srcdoc=\"<p>in</p>\">",
            "</iframe><link =rel=preconnect href=x.css><img/alt=\"a src=b\" src=missing.png>",
        );
        assert_eq!(
            clean(kept),
            kept.replace("1 < 2 and 3 <4", "1 &lt; 2 and 3 &lt;4")
                .replace(" srcdoc=", " x-srcdoc=")
        );
        assert!(
            bundle(kept, "a.html", "/p/", |_| None, true, false).contains(" srcdoc=\"<p>in</p>\"")
        );
        // Text that is no markup to a browser keeps what it shows: an `<xmp>` as a
        // `<pre>`; a stylesheet wrapped in a CDATA section (as SVG is exported) without
        // the marks, which made one bracketed block of every rule in it; a CDATA
        // section's text inside SVG. And an end tag written in an element's own start
        // tag ends nothing (the one found there once put the end before the start).
        for (written, cleaned) in [
            (
                "<xmp class=x>\n<b>&amp;</b></xmp >after",
                "<pre class=x>\n\n&lt;b>&amp;amp;&lt;/b></pre>after",
            ),
            (
                "<svg><style><![CDATA[ a{fill:red} b>c{} ]]></style></svg>",
                "<svg><style> a{fill:red} b>c{} </style></svg>",
            ),
            (
                "<svg><text><![CDATA[a<b & c]]></text></svg><![CDATA[ never closed",
                "<svg><text>a&lt;b &amp; c</text></svg><![CDATA[ never closed",
            ),
            (
                "<style title=\"</style>\">a{}</style><textarea a='</textarea>'><b></textarea>",
                "<style title=\"</style>\">a{}</style><textarea a='</textarea>'>&lt;b></textarea>",
            ),
            (
                "<script title=\"</script>\">a<b</script><p>after</p>",
                "<p>after</p>",
            ),
            (
                "<noscript><p>shown without scripts</p></noscript>",
                "<noscript><p>shown without scripts</p></noscript>",
            ),
        ] {
            assert_eq!(clean(written), cleaned, "from {written:?}");
        }
        // (Where scripts run, a `<noscript>`'s text is read and never shown, and a
        // script's own end tag is looked for past its start tag too.)
        assert_eq!(
            bundle(
                "<noscript><!--</noscript><p>after</p><script a=\"</script>\">1<2</script>",
                "a.html",
                "/p/",
                |_| None,
                true,
                false
            ),
            format!(
                "{SHIM}<noscript>&lt;!--</noscript><p>after</p><script a=\"</script>\">1<2</script>"
            )
        );
        // Where a comment ends, as a browser reads one.
        for (comment, end) in [
            ("<!-- a -->b", Some(10)),
            ("<!-->b", Some(5)),
            ("<!--->b", Some(6)),
            ("<!--!>b-->c", Some(10)),
            ("<!---!>b", None),
            ("<!----!>b", Some(8)),
            ("<!-- a --!>b", Some(11)),
            ("<!-- <!--!>b", Some(11)),
            ("<!-- never", None),
        ] {
            assert_eq!(comment_end(comment, 0), end, "{comment}");
        }
        // Where a tag ends, as a browser reads one.
        for (tag, end) in [
            ("<a b=\"x>y\">z", Some(11)),
            ("<a b = 'x>y' >z", Some(14)),
            ("<a= \"x>y\">z", Some(7)),
            ("<a b= = \"x>y\">z", Some(11)),
            ("<a b=c=\"x>y\">z", Some(10)),
            ("<a b \"x>y\">z", Some(8)),
            ("<a/b=\"x>y\"/>z", Some(12)),
            ("</a b=\"x>y\">z", Some(12)),
            ("<a b=\"x>y", None),
            ("<a b", None),
        ] {
            assert_eq!(tag_close(tag, 0), end, "{tag}");
        }
        let list = attribute_list("<a/b=1 c d = 'x&#32;y&amp;z&ampz' =e=2 f=g/>");
        let read: Vec<(&str, &str)> = list
            .iter()
            .map(|attribute| (attribute.name.as_str(), attribute.value.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("b", "1"),
                ("c", ""),
                ("d", "x y&z&ampz"),
                ("=e", "2"),
                ("f", "g/")
            ]
        );
        assert_eq!(
            unreferenced("&#x70;&#114&Tab;&NewLine;&#0;&#x110000;&unknown;&"),
            "pr\t\n\u{fffd}\u{fffd}&unknown;&"
        );
        // (However many digits: leading zeros count for nothing, and a number past
        // every character is none.)
        assert_eq!(
            unreferenced("&#00000000000112;&#x0000000000070;&#99999999999999999999;z"),
            "pp\u{fffd}z"
        );
        assert_eq!(
            replace_attribute("<img alt=\"a src=b\" src=old.png>", "src", "a&\"b"),
            "<img alt=\"a src=b\" src=\"a&amp;&quot;b\">"
        );
        // Paths: relative only, never out of the workspace.
        assert_eq!(
            resolve("site", "./a/../b.js?x#y").as_deref(),
            Some("site/b.js")
        );
        assert_eq!(
            resolve("site", "a%20b.css").as_deref(),
            Some("site/a b.css")
        );
        for refused in [
            "/abs.js",
            "//cdn/x.js",
            "data:text/css,x",
            "../../up.js",
            "javascript:x",
        ] {
            assert_eq!(resolve("site", refused), None, "{refused}");
        }
    }

    #[test]
    fn an_xml_document_is_shown_inert_where_a_browser_asks_for_a_document() {
        assert!(xml_document(mime("a/pic.SVG")) && xml_document(mime("feed.xml")));
        for other in [
            "index.html",
            "style.css",
            "data.json",
            "logo.png",
            "notes.txt",
        ] {
            assert!(!xml_document(mime(other)), "{other}");
        }
        let says = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect()
        };
        // What a browser says of a navigation: where it goes, or that it wants a page.
        for navigation in [
            says(&[("sec-fetch-dest", "document")]),
            says(&[("sec-fetch-dest", "iframe"), ("accept", "*/*")]),
            says(&[("sec-fetch-dest", " Frame ")]),
            says(&[("sec-fetch-dest", "object")]),
            says(&[("sec-fetch-dest", "embed")]),
            says(&[("accept", "text/html,application/xhtml+xml,*/*;q=0.8")]),
            says(&[("accept", "TEXT/HTML")]),
        ] {
            assert!(navigated(&navigation), "{navigation:?}");
        }
        // And of anything else: where it goes wins over what it would take.
        for other in [
            says(&[]),
            says(&[("sec-fetch-dest", "image"), ("accept", "text/html")]),
            says(&[("sec-fetch-dest", "empty"), ("accept", "text/html")]),
            says(&[("sec-fetch-dest", "style")]),
            says(&[("accept", "image/avif,image/webp,image/svg+xml,*/*;q=0.8")]),
            says(&[("accept", "*/*")]),
        ] {
            assert!(!navigated(&other), "{other:?}");
        }
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><link xmlns=\"http://www.w3.org/1999/xhtml\" rel=\"preconnect\" href=\"//leak.example\"/></svg>";
        let (kind, shown) = inert("image/svg+xml", svg);
        let shown = String::from_utf8(shown).unwrap();
        assert_eq!(kind, "text/html; charset=utf-8");
        assert_eq!(
            shown,
            format!(
                "<!doctype html><meta charset=\"utf-8\"><style>html,body{{margin:0}}img{{display:block;max-width:100%}}</style><img alt=\"\" src=\"data:image/svg+xml;base64,{}\">",
                crate::serve::base64(svg)
            )
        );
        // (The page that shows it is one the cleaner leaves as it is.)
        assert_eq!(
            bundle(&shown, "pic.svg", "/p/", |_| None, false, false),
            shown
        );
        assert_eq!(
            inert("application/xml", b"<a/>"),
            ("text/plain; charset=utf-8", b"<a/>".to_vec())
        );
    }

    #[test]
    fn types_and_policy() {
        for (path, expected) in [
            ("index.html", "text/html; charset=utf-8"),
            ("A/PAGE.HTM", "text/html; charset=utf-8"),
            ("site.css", "text/css; charset=utf-8"),
            ("app.js", "text/javascript; charset=utf-8"),
            ("mod.mjs", "text/javascript; charset=utf-8"),
            ("data.json", "application/json"),
            ("logo.svg", "image/svg+xml"),
            ("a.png", "image/png"),
            ("b.jpg", "image/jpeg"),
            ("c.jpeg", "image/jpeg"),
            ("d.gif", "image/gif"),
            ("e.webp", "image/webp"),
            ("favicon.ico", "image/x-icon"),
            ("f.woff2", "font/woff2"),
            ("notes.txt", "text/plain; charset=utf-8"),
            ("v1.2/README", "application/octet-stream"),
            ("script.sh", "application/octet-stream"),
        ] {
            assert_eq!(mime(path), expected, "{path}");
        }
        // Scripts not let run: a sandbox without them, and no script source at all.
        let quiet = policy("https://host.example", "ab", false, false);
        assert!(
            quiet.starts_with("sandbox; default-src 'none'; script-src 'none';"),
            "{quiet}"
        );
        assert!(quiet.contains("connect-src 'none'") && quiet.contains("form-action 'none'"));
        let policy = policy("https://host.example", "ab", true, false);
        assert!(policy.starts_with("sandbox allow-scripts allow-forms allow-modals;"));
        assert!(!policy.contains("allow-same-origin") && !policy.contains("allow-top-navigation"));
        for directive in [
            "default-src 'none'",
            "script-src https://host.example/api/preview/ab/ 'unsafe-inline'",
            "connect-src https://host.example/api/preview/ab/;",
            "form-action 'none'",
            "frame-ancestors https://host.example",
            "base-uri 'none'",
        ] {
            assert!(policy.contains(directive), "{directive}: {policy}");
        }
        assert!(!policy.contains("github"));
        let connected = super::policy("https://host.example", "ab", true, true);
        for directive in [
            "connect-src https://host.example/api/preview/ab/ https://api.github.com;",
            "img-src https://host.example/api/preview/ab/ data: blob: https://avatars.githubusercontent.com;",
            "script-src https://host.example/api/preview/ab/ 'unsafe-inline';",
            "worker-src 'none'",
            "form-action 'none'",
            "object-src 'none'",
        ] {
            assert!(connected.contains(directive), "{connected}");
        }
        assert!(!connected.contains("allow-same-origin") && !connected.contains('*'));
        // What its pages may connect to: its own files, and GitHub when granted.
        assert_eq!(
            allowlist("https://host.example", "ab", false),
            r#"("https://host.example/api/preview/ab/*")"#
        );
        assert_eq!(
            allowlist("https://host.example", "ab", true),
            r#"("https://host.example/api/preview/ab/*" "https://api.github.com/*" "https://avatars.githubusercontent.com/*")"#
        );
        assert_eq!(encode("a b/ü.html"), "a%20b/%C3%BC.html");
    }
}
