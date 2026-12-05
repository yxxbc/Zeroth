#!/usr/bin/env bash
# Build the exact directory Cloudflare serves: only the public files, no
# repository prose. Wrangler's assets binding reads ./dist/site (wrangler.toml).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
out="$root/dist/site"

rm -rf "$out"
mkdir -p "$out/assets/fonts"

cp index.html install.sh "$out/"
cp -R scripts/site/static/. "$out/"

cp -R assets/web assets/brands "$out/assets/"
cp assets/banner-v2.jpg "$out/assets/"
cp assets/fonts/fraunces-roman.woff2 \
  assets/fonts/fraunces-italic.woff2 \
  assets/fonts/jetbrains-mono.woff2 \
  assets/fonts/silkscreen-400.woff2 \
  assets/fonts/silkscreen-700.woff2 \
  assets/fonts/Fraunces-OFL.txt \
  assets/fonts/JetBrainsMono-OFL.txt \
  assets/fonts/Silkscreen-OFL.txt \
  "$out/assets/fonts/"

# Only what the page loads ships. `assets/web/shots` and `assets/web/video`
# feed README.md and `previews.sh`; `assets/logo.png` is neither referenced by
# the page nor by install.sh (which pulls its art from raw.githubusercontent).
rm -rf "$out/assets/web/shots" "$out/assets/web/video"
# macOS writes these into tracked directories; `cp -R` used to publish them.
find "$out" -name '.DS_Store' -delete

# Cache busting: `index.html` is served must-revalidate, every `/assets/*` file
# for a week. A hardcoded `?v=35` left a changed data.js cached under the old
# URL, so the token is derived from the bytes being shipped instead.
token="$(python3 - "$out" <<'PY'
import hashlib, pathlib, sys

root = pathlib.Path(sys.argv[1])
digest = hashlib.sha256()
for path in sorted(root.rglob('*')):
    if path.is_file() and path.suffix in {'.js', '.css'}:
        digest.update(path.relative_to(root).as_posix().encode())
        digest.update(path.read_bytes())
print(digest.hexdigest()[:10])
PY
)"
python3 - "$out/index.html" "$token" <<'PY'
import pathlib, re, sys

path, token = pathlib.Path(sys.argv[1]), sys.argv[2]
html = path.read_text()
html, count = re.subn(r'\?v=[\w.-]+', f'?v={token}', html)
if count == 0:
    sys.exit('stage.sh: index.html carries no ?v= query to rewrite')
path.write_text(html)
print(f'stage.sh: cache token {token} on {count} asset URLs')
PY

printf 'stage.sh: %s files, %s\n' \
  "$(find "$out" -type f | wc -l | tr -d ' ')" \
  "$(du -sh "$out" | awk '{print $1}')"
