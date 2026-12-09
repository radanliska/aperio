#!/usr/bin/env bash
# Fill the release facts of the web site into a COPY of site/ at deploy time.
#
#   scripts/site-facts.sh <site-dir>
#
# The pages carry tokens instead of numbers that change with every release:
#   {{APERIO_VERSION}}        latest Aperio release tag without the leading "v" (0.8.0)
#   {{APERIO_RELEASE_DATE}}   its publication date, UTC (2026-12-08)
#   {{APERIO_BINARY_MB}}      size of the release asset aperio-linux-x86_64 in MB (10^6 bytes), one decimal
#   {{KIBANA_VERSION}}        latest Kibana release tag without the leading "v" (9.5.7)
#   {{KIBANA_RELEASE_DATE}}   its publication date, UTC
# The data comes from the GitHub API (`releases/latest` of this repository and of elastic/kibana).
# Cerebro is fixed text on the pages (its last release is from 2021).
#
# The script edits <site-dir> in place, so run it on a copy, never on the checked-out `site/`.
# It exits non-zero, and says why, when an API answer is unusable or when any {{TOKEN}} is left in
# the copy, so a broken page is never published.
#
# Environment:
#   GITHUB_REPOSITORY            owner/name of this repository (default radanliska/aperio)
#   GITHUB_TOKEN                 optional, only to raise the API rate limit
#   SITE_FACTS_APERIO_JSON       path of a JSON file used instead of the Aperio API call (tests)
#   SITE_FACTS_KIBANA_JSON       path of a JSON file used instead of the Kibana API call (tests)
set -euo pipefail

dir="${1:-}"
[ -n "$dir" ] && [ -d "$dir" ] || { echo "usage: $0 <site-dir>" >&2; exit 2; }

repo="${GITHUB_REPOSITORY:-radanliska/aperio}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fetch() { # <override file or empty> <url> <out>
  if [ -n "$1" ]; then
    [ -f "$1" ] || { echo "site-facts: override file $1 does not exist" >&2; exit 1; }
    cp "$1" "$3"
    return
  fi
  local auth=()
  [ -z "${GITHUB_TOKEN:-}" ] || auth=(-H "Authorization: Bearer $GITHUB_TOKEN")
  curl -fsS --retry 3 --max-time 30 -H "Accept: application/vnd.github+json" "${auth[@]}" -o "$3" "$2" \
    || { echo "site-facts: request failed: $2" >&2; exit 1; }
}

fetch "${SITE_FACTS_APERIO_JSON:-}" "https://api.github.com/repos/$repo/releases/latest" "$work/aperio.json"
fetch "${SITE_FACTS_KIBANA_JSON:-}" "https://api.github.com/repos/elastic/kibana/releases/latest" "$work/kibana.json"

python3 -I - "$dir" "$work/aperio.json" "$work/kibana.json" <<'PY'
import json, os, re, sys

site, aperio_path, kibana_path = sys.argv[1:4]


def fail(msg):
    print("site-facts: " + msg, file=sys.stderr)
    sys.exit(1)


def load(path, what):
    try:
        with open(path, encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError) as e:
        fail(f"{what}: the answer is not JSON ({e})")
    if not isinstance(data, dict):
        fail(f"{what}: the answer is not a JSON object")
    return data


def release(data, what):
    tag = data.get("tag_name")
    if not isinstance(tag, str) or not re.fullmatch(r"v?\d+\.\d+\.\d+", tag):
        fail(f"{what}: tag_name {tag!r} is not a release version")
    if data.get("draft") or data.get("prerelease"):
        fail(f"{what}: the latest release is a draft or a prerelease")
    date = data.get("published_at")
    if not isinstance(date, str) or not re.match(r"\d{4}-\d{2}-\d{2}T", date):
        fail(f"{what}: published_at {date!r} is not a timestamp")
    return tag.lstrip("v"), date[:10]


a = load(aperio_path, "Aperio release")
k = load(kibana_path, "Kibana release")
a_ver, a_date = release(a, "Aperio release")
k_ver, k_date = release(k, "Kibana release")

assets = a.get("assets")
size = None
if isinstance(assets, list):
    for asset in assets:
        if isinstance(asset, dict) and asset.get("name") == "aperio-linux-x86_64":
            size = asset.get("size")
if not isinstance(size, int) or isinstance(size, bool) or size < 1_000_000:
    fail("Aperio release: the asset aperio-linux-x86_64 is missing or has an implausible size " + repr(size))

facts = {
    "APERIO_VERSION": a_ver,
    "APERIO_RELEASE_DATE": a_date,
    "APERIO_BINARY_MB": f"{size / 1_000_000:.1f}",
    "KIBANA_VERSION": k_ver,
    "KIBANA_RELEASE_DATE": k_date,
}

token = re.compile(r"\{\{([A-Za-z0-9_]+)\}\}")
suffixes = (".html", ".xml", ".txt", ".css", ".js", ".json", ".svg", ".md")
used = set()
for root, _, files in os.walk(site):
    for name in files:
        if not name.endswith(suffixes):
            continue
        path = os.path.join(root, name)
        with open(path, encoding="utf-8") as f:
            text = f.read()

        def sub(m):
            key = m.group(1)
            if key not in facts:
                fail(f"{os.path.relpath(path, site)}: unknown token {{{{{key}}}}}")
            used.add(key)
            return facts[key]

        new = token.sub(sub, text)
        if new != text:
            with open(path, "w", encoding="utf-8") as f:
                f.write(new)

# Nothing may be left, and every token must have been used at least once (a page that lost its
# token would silently show a stale number).
left = []
for root, _, files in os.walk(site):
    for name in files:
        path = os.path.join(root, name)
        try:
            with open(path, encoding="utf-8") as f:
                if token.search(f.read()):
                    left.append(os.path.relpath(path, site))
        except (UnicodeDecodeError, OSError):
            pass
if left:
    fail("tokens left in: " + ", ".join(sorted(left)))
unused = sorted(set(facts) - used)
if unused:
    fail("tokens that no page uses: " + ", ".join(unused))

print("site-facts: Aperio {} ({}), {} MB; Kibana {} ({})".format(
    a_ver, a_date, facts["APERIO_BINARY_MB"], k_ver, k_date))
PY
