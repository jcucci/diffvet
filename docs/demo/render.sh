#!/usr/bin/env bash
set -euo pipefail

# Deterministic render & optimization pipeline for the `diffvet` VHS demo.
#
# Requirements:
#   - diffvet (on PATH)
#   - vhs + ttyd (on PATH, or automatically resolved via `mise exec vhs ttyd --`)
#   - ffmpeg + ffprobe
#
# Outputs (under docs/demo/ by default, or an explicit output dir as $1):
#   - diffvet-demo.webm         (VP9 primary web video, < 1 MB)
#   - diffvet-demo.mp4          (H.264 universal fallback video, < 1 MB)
#   - diffvet-demo-poster.webp  (HiDPI poster frame for web `<video poster>`)
#   - diffvet-demo-poster.png   (GitHub README preview image)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
OUT_DIR="${1:-${SCRIPT_DIR}}"
POSTER_TIME="${POSTER_TIME:-00:00:13.8}"

mkdir -p "${OUT_DIR}"

log() {
  printf '%s\n' "$*"
}

die() {
  printf 'Error: %s\n' "$*" >&2
  exit 1
}

if ! command -v diffvet >/dev/null 2>&1; then
  die "'diffvet' was not found on PATH."
fi

if ! command -v ffmpeg >/dev/null 2>&1; then
  die "'ffmpeg' was not found on PATH."
fi

run_vhs() {
  if vhs --version >/dev/null 2>&1 && ttyd --version >/dev/null 2>&1; then
    vhs "$@"
  elif command -v mise >/dev/null 2>&1; then
    mise exec vhs ttyd -- vhs "$@"
  else
    die "'vhs' and 'ttyd' must be installed (or available via mise)."
  fi
}

RAW_MP4="${SCRIPT_DIR}/diffvet-demo-raw.mp4"
OUT_WEBM="${OUT_DIR}/diffvet-demo.webm"
OUT_MP4="${OUT_DIR}/diffvet-demo.mp4"
OUT_POSTER_WEBP="${OUT_DIR}/diffvet-demo-poster.webp"
OUT_POSTER_PNG="${OUT_DIR}/diffvet-demo-poster.png"

log "==> Recording VHS tape..."
(
  cd "${REPO_ROOT}"
  run_vhs docs/demo/diffvet-demo.tape
)

log "==> Encoding optimized VP9 WebM (2-pass) -> ${OUT_WEBM}"
PASSLOG="$(mktemp -u /tmp/diffvet-vp9-pass.XXXXXX)"
trap 'rm -f "${PASSLOG}"* "${RAW_MP4}"' EXIT

ffmpeg -y -loglevel error -i "${RAW_MP4}" \
  -an -c:v libvpx-vp9 -crf 32 -b:v 0 -row-mt 1 -deadline good -cpu-used 2 \
  -pix_fmt yuv420p -g 150 -pass 1 -passlogfile "${PASSLOG}" -f null /dev/null

ffmpeg -y -loglevel error -i "${RAW_MP4}" \
  -an -c:v libvpx-vp9 -crf 32 -b:v 0 -row-mt 1 -deadline good -cpu-used 1 \
  -pix_fmt yuv420p -g 150 -pass 2 -passlogfile "${PASSLOG}" \
  "${OUT_WEBM}"

log "==> Encoding optimized H.264 MP4 -> ${OUT_MP4}"
ffmpeg -y -loglevel error -i "${RAW_MP4}" \
  -an -c:v libx264 -preset slower -crf 25 -profile:v high -level 4.1 \
  -pix_fmt yuv420p -movflags +faststart -g 150 \
  "${OUT_MP4}"

log "==> Extracting poster frames at ${POSTER_TIME}..."
ffmpeg -y -loglevel error -ss "${POSTER_TIME}" -i "${RAW_MP4}" \
  -frames:v 1 -c:v libwebp -lossless 0 -quality 88 \
  "${OUT_POSTER_WEBP}"

ffmpeg -y -loglevel error -ss "${POSTER_TIME}" -i "${RAW_MP4}" \
  -frames:v 1 -compression_level 9 \
  "${OUT_POSTER_PNG}"

rm -f "${RAW_MP4}"

log "==> Rendered assets:"
ls -lh "${OUT_WEBM}" "${OUT_MP4}" "${OUT_POSTER_WEBP}" "${OUT_POSTER_PNG}"
ffprobe -v error -show_entries format=duration,size -show_entries stream=width,height,codec_name,r_frame_rate -of default=nw=1 "${OUT_WEBM}"
