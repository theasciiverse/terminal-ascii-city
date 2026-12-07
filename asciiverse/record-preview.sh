#!/bin/sh
# Records the catalog preview at 100x30 (hub/RECORDING.md): a walk down a
# Manhattan street at midday in ASCII, a turn, then up into the air and on
# over the roofs while the sun goes down and the windows light up, keys sent
# through tmux. The map comes from the cache on this machine, copied into a
# scratch home so nothing is fetched and no local path shows. Ended by
# SIGTERM, then capped at 20 fps. Needs tmux, asciinema 3 and uv (for pyte).
#
#   asciiverse/record-preview.sh target-musl/release/terminal-ascii-city asciiverse/terminal-ascii-city.cast [seconds]
set -eu
binary=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
out=$(pwd)/$2
seconds=${3:-28}
here=$(cd "$(dirname "$0")" && pwd)
home=$(mktemp -d)
session=terminal-ascii-city-preview-$$
trap 'tmux kill-session -t "$session" 2>/dev/null; rm -rf "$home"' EXIT
mkdir -p "$home/bin" "$home/.cache/terminal-ascii-city"
cp "$binary" "$home/bin/terminal-ascii-city"
cp "${XDG_CACHE_HOME:-$HOME/.cache}"/terminal-ascii-city/osm-*.json "$home/.cache/terminal-ascii-city/"
cd "$home"
tmux new-session -d -s "$session" -x 100 -y 30 -c "$home" \
  "HOME='$home' XDG_CACHE_HOME='$home/.cache' PATH='$home/bin:$PATH' TERM=xterm-256color COLORTERM=truecolor LANG=C.UTF-8 \
   asciinema rec --overwrite -q --window-size 100x30 --idle-time-limit 2 \
   --capture-env TERM,COLORTERM,LANG --title 'ASCII City' \
   --command 'timeout --foreground -s TERM $seconds terminal-ascii-city --time 7' '$home/raw.cast'"
key() { sleep "$1"; tmux send-keys -t "$session" "$2"; }
# hold KEY SECONDS: a press every 0.1 s, as a held key repeats
hold() { n=$(awk "BEGIN{print int($2*10)}"); i=0; while [ $i -lt $n ]; do tmux send-keys -t "$session" "$1"; sleep 0.1; i=$((i+1)); done; }
sleep 4      # the city loads from the cache and draws
hold w 6     # walk down the street
hold l 1.2   # turn right
key 0.3 f    # fly
hold e 4     # rise over the roofs
hold w 2     # on over the city
key 0 .; key 0.6 .; key 0.6 .; key 0.6 .; key 0.6 .; key 0.6 .   # evening
hold w 2
key 0 .; key 0.6 .; key 0.6 .   # night, the windows lit
while tmux has-session -t "$session" 2>/dev/null; do sleep 0.5; done
sleep 1
uv run -q --with pyte python -I "$here/cast-cap-fps.py" "$home/raw.cast" "$out" 20
