#!/bin/sh
# Run in a disposable Debian container for the target CPU with the archive as the only app input.
set -eu
artifact=${1:?Specify the standalone Linux archive}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "$artifact" -C "$work"
pkg=$(find "$work" -mindepth 1 -maxdepth 1 -type d)
test "$(printf '%s\n' "$pkg" | wc -l)" -eq 1
test -d "$pkg"
export PATH="$pkg:/usr/bin:/bin" HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache" XDG_RUNTIME_DIR="$work/session"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR"; chmod 700 "$XDG_RUNTIME_DIR"
for banned in calibre calibre-debug python python3; do
    if command -v "$banned" >/dev/null; then echo "Unexpected reference/runtime command: $banned" >&2; exit 1; fi
done
if command -v dpkg-query >/dev/null; then
    packages=$(dpkg-query -W -f='${db:Status-Abbrev} ${Package}\n')
    if printf '%s\n' "$packages" | grep -E '^ii +(calibre(-bin)?$|python([0-9.]*)(-minimal)?$|libpython[0-9.]|libqt[5-9])'; then
        echo 'Unexpected reference-application or interpreter packages in the runtime image' >&2
        exit 1
    fi
fi
test -s "$pkg/Third-party notices.txt"
test "$(find "$pkg" -type f -executable | wc -l)" -eq 1
test "$(find "$pkg" -type l | wc -l)" -eq 0
test -x "$pkg/bindery"
dependencies=$(ldd -r "$pkg/bindery" 2>&1) || {
    echo "$dependencies" >&2
    exit 1
}
if echo "$dependencies" | grep -Eqi 'not found|undefined symbol|libpython|libQt|libcalibre'; then
    echo "$dependencies" >&2
    exit 1
fi
xvfb-run -a -s "-screen 0 1280x900x24 -fbdir $work" sh -ec '
    "$1/bindery" >"$2/window.log" 2>&1 &
    desktop=$!
    trap "kill $desktop 2>/dev/null || :" EXIT
    for attempt in $(seq 1 120); do
        if win=$(xdotool search --onlyvisible --pid "$desktop" 2>/dev/null | head -n 1) && [ -n "$win" ] &&
           xdotool getwindowname "$win" | grep -qi bindery &&
           od -An -v -tx4 -w4 -j 65536 "$2/Xvfb_screen0" | awk "NF && !seen[\$0]++ && ++n >= 16 {ok=1; exit} END {exit !ok}"; then
            exit 0
        fi
        kill -0 "$desktop" 2>/dev/null || { cat "$2/window.log"; exit 1; }
        sleep .25
    done
    cat "$2/window.log"; exit 1' sh "$pkg" "$work"
echo 'Verified the standalone desktop, linked libraries, notices and rendered X11 window.'
