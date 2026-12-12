#!/usr/bin/env bash
# A few claims the site once made that the code outgrew, the download's link, and the
# site's own rules. pages.yml runs it before the site is published (only when site/ or
# this script changes); run it by hand from the repository root too. It greps the site's
# wording and reads no code, so it catches only what is listed here: copy that rewords one
# of these claims needs its pattern looked at too.
set -euo pipefail
# From the repository root, wherever it is run from.
cd "$(dirname "$0")/../.."

page=site/browser/index.html
failed=0
fail() {
    echo "check-site: $1" >&2
    failed=1
}

# Browser threads have had a spending limit since 0.1.4. Earlier copy said they "have no
# spending limit of their own", and its table's limit row said "None"; "leave it empty for
# no limit" is fine.
if grep -qiE '(has|have) no (spending|dollar|spend) limit|Spending limit</td>[[:space:]]*<td>[[:space:]]*None' "$page"; then
    fail "$page says browser threads have no spending limit; they have an optional one per thread"
fi

# New users get automatic updates. A ZIP link is only a manual alternative.
listing='https://chromewebstore.google.com/detail/spindle-for-browser-open/magnkfhplfnlffohddokjkcmbkgacpch'
for file in site/index.html "$page" site/llms.txt; do
    grep -qF "$listing" "$file" || fail "$file does not link the Chrome Web Store listing"
    if grep -qiE 'not (yet )?in the Chrome Web Store|not in the store yet' "$file"; then
        fail "$file still says the extension is unavailable in the Store"
    fi
done
for file in site/index.html "$page"; do
    grep -qF "href=\"$listing\">Add to Chrome</a>" "$file" || fail "$file lacks an Add to Chrome link"
    if grep -E 'class="(cta fill|button primary)[^"]*"' "$file" | grep -F 'spindle-browser.zip' >/dev/null; then
        fail "$file promotes the manual ZIP instead of the Store"
    fi
done
grep -qF 'id="migrate"' "$page" || fail "$page lacks the linked ZIP migration guide"

# The download is always the latest release's: its files carry no version in their names,
# so the page links releases/latest/download/spindle-browser.zip and names no version of
# its own (it would go stale with the next release).
if ! grep -q 'releases/latest/download/spindle-browser\.zip' "$page"; then
    fail "$page does not link releases/latest/download/spindle-browser.zip"
fi
stale=$(grep -oE 'releases/download/browser-v[0-9][^"]*|spindle-browser-[0-9]+\.[0-9]+\.[0-9]+\.zip|Spindle for Browser [0-9]+\.[0-9]+\.[0-9]+' "$page" | sort -u || true)
if [ -n "$stale" ]; then
    fail "$page names one release where it should offer the latest: $(tr '\n' ' ' <<<"$stale")"
fi

# The FAQ's cost answer: what follows its question, up to the end of its <details>.
cost=$(awk '/<summary>What does it cost[?]<\/summary>/ { on = 1 } on { print } on && /<\/details>/ { exit }' "$page" | tr '\n' ' ')
if [ -z "$cost" ]; then
    fail "$page has no \"What does it cost?\" question"
else
    grep -qi 'limit' <<<"$cost" || fail "the cost answer does not mention the spending limit"
    grep -qi 'model page' <<<"$cost" || fail "the cost answer does not say where the limit is set (the thread's model page)"
    grep -qiE 'optional|empty|no limit|blank' <<<"$cost" || fail "the cost answer does not say the limit is optional"
fi

# The atlas says which browser release it was drawn after: the one the source is at
# (the manifest's version), so a new release flags the atlas for a look (what it says may
# have changed).
atlas=site/atlas/index.html
manifest=spindle/chrome/manifest.json
if [ -s "$atlas" ] && [ -s "$manifest" ]; then
    version=$(sed -n 's/^ *"version": "\(.*\)",$/\1/p' "$manifest" | head -n 1)
    drawn=$(grep -oE 'Spindle for Browser [0-9]+\.[0-9]+\.[0-9]+' "$atlas" | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | sort -u || true)
    if [ "$drawn" != "$version" ]; then
        fail "$atlas names Spindle for Browser $(tr '\n' ' ' <<<"$drawn"), the source is at $version: look the atlas over for the release and update it"
    fi
fi
# The instructions for agents are served with the site, and offer the latest release as
# the pages do (no version of their own to go stale, the installer's example apart).
if [ ! -s site/llms.txt ]; then
    fail "site/llms.txt (the instructions for agents) is missing"
elif ! grep -q 'releases/latest/download/spindle-browser\.zip' site/llms.txt || ! grep -q 'releases/latest/download/install\.sh' site/llms.txt; then
    fail "site/llms.txt does not offer the latest release's files"
elif grep -qE 'releases/download/browser-v[0-9]|spindle-browser-[0-9]' site/llms.txt; then
    fail "site/llms.txt names one release where it should offer the latest"
fi
# The stage: every tab has its radio and its scene, in one order, and the stylesheet shows
# each (a tab added to the page and not to the stylesheet would open nothing).
css=site/assets/site.css
radios=$(grep -oE '<input type="radio" name="stage" id="st-[0-9]+"' "$page" | grep -oE 'st-[0-9]+' | tr '\n' ' ' || true)
labels=$(grep -oE '<label for="st-[0-9]+"' "$page" | grep -oE 'st-[0-9]+' | tr '\n' ' ' || true)
scenes=$(grep -c '<figure class="scene">' "$page" || true)
if [ -z "$radios" ] || [ "$radios" != "$labels" ] || [ "$(wc -w <<<"$radios")" -ne "$scenes" ]; then
    fail "$page: the stage's tabs ($labels), radios ($radios) and $scenes scenes do not match"
fi
nth=0
for tab in $radios; do
    nth=$((nth + 1))
    grep -qF "#$tab:checked ~ .stage-scenes > :nth-child($nth)" "$css" || fail "$css shows no scene for the stage's tab $tab"
    grep -qF "#$tab:checked ~ .stage-tabs label[for=\"$tab\"]" "$css" || fail "$css does not mark the stage's tab $tab as the one chosen"
done
# A picture or stylesheet a page points at is in the site.
for file in site/index.html site/browser/index.html site/privacy/index.html; do
    for path in $(grep -oE '(src|href)="(\.\./)?assets/[^"#?]+' "$file" | sed -E 's/^(src|href)="//' | sort -u || true); do
        [ -s "$(dirname "$file")/$path" ] || fail "$file points at $path, which is not in the site"
    done
done
# The Chrome Web Store needs a privacy policy at a working address.
[ -s site/privacy/index.html ] || fail "site/privacy/index.html (the privacy policy the store links to) is missing"
grep -q 'Limited Use' site/privacy/index.html || fail "the privacy policy has no Limited Use statement"

# No em dashes in what the site says (its section numbers use them as a design mark), as
# the character or any of its HTML references. grep reads all of it (no -q): under
# pipefail, sed cut off by an early exit would fail the pipeline and hide the match.
dashes=$(for file in site/*.html site/*/*.html; do
    sed 's/<span class="num">[^<]*<\/span>//g' "$file" | grep -niE '—|&mdash;|&#8212;|&#x2014;' | sed "s|^|$file:|"
done || true)
if [ -n "$dashes" ]; then
    fail "an em dash in the site's copy:"$'\n'"$dashes"
fi

exit "$failed"
