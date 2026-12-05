#!/usr/bin/env bash
# Build the two VHS previews the site embeds. The clips are the real TUI driven
# by the offline demo backend, not a mock:
#
#   assets/web/video/files.mp4       Write → Edit → Bash → receipt (hero)
#   assets/web/video/permission.mp4  manual mode's approval prompt (control)
#
# The installer's pixel-art banner is NOT recorded here: install.sh draws it as
# a kitty-graphics image, and VHS's terminal falls back to the text banner. The
# site keeps the real --preview screenshot instead (assets/web/shots/).
#
# Requires: vhs, ffmpeg, Menlo (macOS), and ./target/release/zeroth
# (`cargo build --release`). Run from anywhere; paths are resolved from the repo.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

for tool in vhs ffmpeg; do
  command -v "$tool" >/dev/null 2>&1 || {
    printf 'previews.sh: %s is required (brew install %s)\n' "$tool" "$tool" >&2
    exit 1
  }
done
[[ -x target/release/zeroth ]] || {
  printf 'previews.sh: build the binary first (cargo build --release)\n' >&2
  exit 1
}

vhs_home="$root/.vhs"
trap 'rm -rf "$vhs_home"' EXIT
rm -rf "$vhs_home"
for home in home-files home-perm; do
  mkdir -p "$vhs_home/$home/.zeroth" "$vhs_home/$home/projects/api"
  # The default gravity spinner is braille; Menlo draws it, but the line
  # spinner keeps the clip legible at every size and in every font.
  printf '{\n  "spinner": "line"\n}\n' >"$vhs_home/$home/.zeroth/spinner.json"
done

mkdir -p assets/web/video
vhs scripts/site/files.tape
vhs scripts/site/permission.tape

# Trim the startup/typing tail, speed the file demo up a little, and make the
# MP4 seekable (faststart) for the web. Timings track the tapes above.
ffmpeg -y -loglevel error -ss 0.2 -to 21.4 -i assets/web/video/files-raw.mp4 \
  -vf "setpts=PTS/1.2" -an -c:v libx264 -preset slow -crf 22 \
  -pix_fmt yuv420p -movflags +faststart assets/web/video/files.mp4
# The control section wants the question itself, not a loop of the wait: take
# one frame once the prompt is fully painted, and keep it as a still.
ffmpeg -y -loglevel error -ss 15 -i assets/web/video/permission-raw.mp4 \
  -frames:v 1 -vf "crop=1440:400:0:500" -update 1 assets/web/video/permission-poster.png

# The hero's poster is the frame worth showing before the video plays.
ffmpeg -y -loglevel error -ss 10 -i assets/web/video/files.mp4 \
  -frames:v 1 -update 1 assets/web/video/files-poster.png

rm -f assets/web/video/*-raw.mp4
printf 'previews.sh: wrote\n'
ls -lh assets/web/video/files.mp4 assets/web/video/files-poster.png \
  assets/web/video/permission-poster.png
