#!/bin/sh
# Makes the Matroska files for the tests from a generated video and subtitles.
# Run it in a container that has ffmpeg, mkvtoolnix and python3:
#   make-fixtures.sh fixtures DIRECTORY   small files, committed to the repository
#   make-fixtures.sh large DIRECTORY      24 minutes at 8 Mbit/s, for measurements
set -eu
kind=$1
out=$2
scripts=$(dirname "$0")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ff() { ffmpeg -nostdin -hide_banner -loglevel error -y "$@"; }
mux() { mkvmerge -q --deterministic 1 "$@"; }

case $kind in
fixtures)
    python3 "$scripts/make_subtitles.py" 5 "$work"
    ff -f lavfi -i testsrc=size=64x36:rate=2:duration=300 \
        -c:v libx264 -preset veryslow -crf 45 -g 20 -bitexact "$work/video.mkv"
    ;;
large)
    python3 "$scripts/make_subtitles.py" 24 "$work"
    ff -f lavfi -i testsrc2=size=1280x720:rate=24:duration=1440 -f lavfi -i sine=duration=1440 \
        -vf noise=alls=60:allf=t -c:v libx264 -preset ultrafast -b:v 8M -g 48 \
        -c:a aac -b:a 192k "$work/video.mkv"
    ;;
esac
cp "$work/dialogue.srt" "$out/dialogue.srt"

ff -i "$work/video.mkv" -i "$work/dialogue.srt" -map 0 -map 1 -c copy -c:s srt \
    -metadata:s:s:0 language=eng -bitexact "$out/ffmpeg-srt.mkv"
mux -o "$out/mkvmerge-ass-zlib.mkv" "$work/video.mkv" \
    --language 0:en --compression 0:zlib "$work/dialogue.ass"
mux -o "$out/mkvmerge-pgs.mkv" "$work/video.mkv" --language 0:en "$work/dialogue.sup"
mux -o "$out/mkvmerge-no-index.mkv" "$work/video.mkv" \
    --language 0:en --cues 0:none "$work/dialogue.srt"
