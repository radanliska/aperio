#!/usr/bin/env bash
# Test of scripts/site-facts.sh against fake GitHub API answers (no network, nothing is published).
#   scripts/site-facts-test.sh
# It fills a temporary copy of site/ and checks the numbers on the pages, then checks that the script
# fails (non-zero, with a reason) for a missing asset, a draft, an answer that is not JSON, an unknown
# token, and a copy in which a token has been left behind. Run by CI.
set -euo pipefail
cd "$(dirname "$0")/.."

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0

ok() { echo "ok   $1"; }
bad() { echo "FAIL $1" >&2; fail=1; }

cat > "$tmp/aperio.json" <<'EOF'
{"tag_name":"v0.8.0","draft":false,"prerelease":false,"published_at":"2026-12-08T09:30:00Z",
 "assets":[{"name":"aperio-linux-x86_64.sha256","size":86},{"name":"aperio-linux-x86_64","size":14872345}]}
EOF
cat > "$tmp/kibana.json" <<'EOF'
{"tag_name":"v9.6.0","draft":false,"prerelease":false,"published_at":"2026-12-07T13:38:25Z","assets":[]}
EOF

run() { # <site dir> <aperio json> <kibana json>
  SITE_FACTS_APERIO_JSON="$2" SITE_FACTS_KIBANA_JSON="$3" scripts/site-facts.sh "$1"
}

# 1. The real pages, filled from the fake answers.
cp -R site "$tmp/site"
if out="$(run "$tmp/site" "$tmp/aperio.json" "$tmp/kibana.json" 2>&1)"; then
  ok "the script succeeds on a copy of site/: $out"
else
  bad "the script failed on a copy of site/: $out"
fi
if grep -rIn '{{' "$tmp/site"; then bad "a token is left in the filled copy"; else ok "no token left"; fi
grep -q 'radan16/aperio:0.8.0' "$tmp/site/index.html" && ok "docker example carries 0.8.0" || bad "docker example"
grep -q '<td>0.8.0 (2026-12-08)</td>' "$tmp/site/compare.html" && ok "Aperio release row: 0.8.0 (2026-12-08)" || bad "Aperio release row"
grep -q '<td>v9.6.0 (2026-12-07)</td>' "$tmp/site/compare.html" && ok "Kibana release row: v9.6.0 (2026-12-07)" || bad "Kibana release row"
grep -q '14.9 MB for Linux x86_64' "$tmp/site/compare.html" && ok "binary size: 14.9 MB" || bad "binary size"
grep -q 'for example <code>0.8.0</code>' "$tmp/site/get-started.html" && ok "get-started example version" || bad "get-started"
grep -q 'Aperio 0.8.0 compared with Kibana' "$tmp/site/compare.html" && ok "caption carries the version" || bad "caption"

# 2. The script must fail loudly.
expect_fail() { # <label> <expected message part> <site dir> <aperio json> <kibana json>
  local out
  if out="$(run "$3" "$4" "$5" 2>&1)"; then
    bad "$1: the script succeeded"
  elif printf '%s' "$out" | grep -q "$2"; then
    ok "$1 fails: $out"
  else
    bad "$1: failed with an unexpected message: $out"
  fi
}

fresh() { rm -rf "$tmp/s"; cp -R site "$tmp/s"; }

sed 's/"aperio-linux-x86_64","size"/"other","size"/' "$tmp/aperio.json" > "$tmp/no-asset.json"
fresh; expect_fail "missing binary asset" "asset aperio-linux-x86_64" "$tmp/s" "$tmp/no-asset.json" "$tmp/kibana.json"

sed 's/"draft":false/"draft":true/' "$tmp/aperio.json" > "$tmp/draft.json"
fresh; expect_fail "draft release" "draft or a prerelease" "$tmp/s" "$tmp/draft.json" "$tmp/kibana.json"

echo '<html>rate limit exceeded</html>' > "$tmp/garbage.json"
fresh; expect_fail "answer that is not JSON" "not JSON" "$tmp/s" "$tmp/aperio.json" "$tmp/garbage.json"

echo '{"message":"Not Found"}' > "$tmp/notfound.json"
fresh; expect_fail "API error object" "tag_name" "$tmp/s" "$tmp/notfound.json" "$tmp/kibana.json"

fresh; printf '<p>{{NO_SUCH_TOKEN}}</p>\n' >> "$tmp/s/support.html"
expect_fail "unknown token" "unknown token" "$tmp/s" "$tmp/aperio.json" "$tmp/kibana.json"

fresh; sed -i.bak 's/{{KIBANA_VERSION}}/9/g; s/{{KIBANA_RELEASE_DATE}}/x/g' "$tmp/s/compare.html"; rm -f "$tmp/s/compare.html.bak"
expect_fail "a token that no page uses" "no page uses" "$tmp/s" "$tmp/aperio.json" "$tmp/kibana.json"

[ -d "$tmp/nonexistent" ] || { if scripts/site-facts.sh "$tmp/nonexistent" >/dev/null 2>&1; then bad "missing directory accepted"; else ok "missing directory refused"; fi; }

if [ "$fail" -ne 0 ]; then echo "site-facts-test: FAILED" >&2; exit 1; fi
echo "site-facts-test: all checks passed"
