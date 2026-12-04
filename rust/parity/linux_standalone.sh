#!/bin/sh
# Run in a disposable Debian container for the target CPU with the archive as the only app input.
set -eu
artifact=${1:?Specify the standalone Linux archive}
work=$(mktemp -d)
trap 'test -z "${server_pid:-}" || kill "$server_pid" 2>/dev/null || :; rm -rf "$work"' EXIT
tar -xzf "$artifact" -C "$work"
pkg=$(find "$work" -mindepth 1 -maxdepth 1 -type d)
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
for binary in "$pkg/calibre-rune" "$pkg/calibre-cli"; do
    dependencies=$(ldd -r "$binary")
    if echo "$dependencies" | grep -Eqi 'not found|undefined symbol|libpython|libQt|libcalibre'; then echo "$dependencies" >&2; exit 1; fi
done
calibre-cli --list-tools >"$work/tools"
for tool in ebook-convert calibre-import calibre-repair fetch-ebook-metadata; do
    grep -qx "$tool" "$work/tools"
    test -x "$pkg/$tool"
done
calibre-import --help >"$work/import-help"
grep -q 'kobo-list' "$work/import-help"
calibre-repair --help >"$work/repair-help"
grep -q 'calibre-repair --with-library' "$work/repair-help"
fetch-ebook-metadata --help >"$work/cover-help"
grep -q 'Kindle hi-res covers' "$work/cover-help"
fetch-ebook-metadata --version | grep -q '9.20'
if [ -n "${2:-}" ]; then
    if [ -f "$2/reference-help.txt" ]; then cmp "$2/reference-help.txt" "$work/cover-help"; fi
    mkdir -p "$work/kindle-cache"
    cp "$2/cache/retailer-retry-after.sqlite" "$work/kindle-cache/"
    CALIBRE_CACHE_DIRECTORY="$work/kindle-cache" fetch-ebook-metadata \
        --source 'Kindle hi-res covers' --title 'Edition fixture' \
        --identifier 'amazon_uk:B000000002' --identifier 'mobi-asin:B000000001' \
        --cover "$work/kindle.jpg" --opf >"$work/kindle.opf"
    cmp "$2/cover.jpg" "$work/kindle.jpg"
    grep -q 'B000000002' "$work/kindle.opf"
    grep -q 'B000000001' "$work/kindle.opf"
    echo 'Verified Kindle cover-only CLI, edition ranking and JPEG export.'
fi
calibre-smtp --version | grep -q '9.20'
if calibre-smtp --relay 127.0.0.1 --port 1 -e NONE --timeout 2 --outbox "$work/outbox" 'test@example.test' 'reader@example.test' 'Local failure fixture' 2>"$work/mail-error"; then
    echo 'Expected a local delivery failure' >&2; exit 1
fi
test "$(find "$work/outbox/new" -type f | wc -l)" -eq 1
printf '%s\n' 'Night Harbor. Two boats at sunrise.' >"$work/book.txt"
ebook-convert "$work/book.txt" "$work/book.epub"
test -s "$work/book.epub"
ebook-convert "$work/book.epub" "$work/export.txt"
grep -q 'Two boats at sunrise' "$work/export.txt"
calibredb create --with-library "$work/library"
calibredb add "$work/book.epub" --with-library "$work/library"
calibredb list --for-machine --with-library "$work/library" | grep -q 'book'
calibredb set_metadata 1 --field tags:linux-check --with-library "$work/library"
calibredb search 'tags:linux-check' --with-library "$work/library" | grep -qw 1
calibredb saved_searches add favorites 'tags:linux-check' --with-library "$work/library"
calibredb backup_metadata --all --with-library "$work/library"
calibredb clone "$work/template" --with-library "$work/library"
test "$(calibredb list --for-machine --with-library "$work/template")" = '[]'
printf 'damaged test database' > "$work/library/metadata.db"
calibredb restore_database --really-do-it --with-library "$work/library"
test "$(cat "$work/library/metadata_pre_restore.db")" = 'damaged test database'
test "$(calibredb search 'search:favorites' --with-library "$work/library")" = '1'
ebook-device devices >/dev/null
mkdir "$work/reader" "$work/card"
ebook-device --mount "$work/reader" cp "$work/book.epub" dev:/received.epub
ebook-device --mount "$work/reader" cp dev:/received.epub "$work/from-reader.epub"
cmp "$work/book.epub" "$work/from-reader.epub"
ebook-device --mount "$work/reader" --card-a "$work/card" cp "$work/book.epub" dev:carda:/reader.epub
cmp "$work/book.epub" "$work/card/reader.epub"
ebook-convert "$work/book.epub" "$work/reader.kepub"
calibredb add_format 1 "$work/reader.kepub" --with-library "$work/library"
calibre-server --userdb "$work/users.sqlite" --manage-users -- add --readonly reader fixture-pass
calibre-server --enable-auth --auth-mode digest --userdb "$work/users.sqlite" --listen-on 127.0.0.1 --port 47283 "$work/library" >"$work/server.log" 2>&1 &
server_pid=$!
for wait in $(seq 1 100); do
    if curl --digest -u reader:fixture-pass -fsS http://127.0.0.1:47283/opds >"$work/feed" 2>/dev/null; then break; fi
    sleep .1
done
grep -q '<feed' "$work/feed"
grep -q '/get/EPUB/' "$work/feed"
if grep -q '/get/KEPUB/' "$work/feed"; then echo 'Unexpected OPDS acquisition type for KEPUB' >&2; exit 1; fi
curl --digest -u reader:fixture-pass -fsS -A 'Kobo Touch' -D "$work/kobo-headers" http://127.0.0.1:47283/get/kepub/1 >"$work/download.kepub"
grep -qi 'Content-Type: application/octet-stream' "$work/kobo-headers"
grep -qi 'Content-Disposition: attachment;.*kepub.epub"' "$work/kobo-headers"
cmp "$work/reader.kepub" "$work/download.kepub"
echo 'Verified the KEPUB and EPUB catalogue slots, stock OPDS acquisition and Kobo Touch download.'
test "$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:47283/ajax/library-info)" = 401
calibredb search tags:linux-check --with-library http://127.0.0.1:47283 --username reader --password fixture-pass | grep -qw 1
curl --digest -u reader:fixture-pass -fsS http://127.0.0.1:47283/get/EPUB/1 -o "$work/received.epub"
cmp "$work/book.epub" "$work/received.epub"
kill "$server_pid"; wait "$server_pid" || :; server_pid=
xvfb-run -a -s "-screen 0 1280x900x24 -fbdir $work" sh -ec '
    "$1/calibre-rune" >"$2/window.log" 2>&1 &
    desktop=$!
    trap "kill $desktop 2>/dev/null || :" EXIT
    for attempt in $(seq 1 120); do
        if win=$(xdotool search --onlyvisible --pid "$desktop" 2>/dev/null) &&
           xdotool getwindowname "$win" | grep -qi calibre &&
           od -An -v -tx4 -w4 -j 65536 "$2/Xvfb_screen0" | awk "NF && !seen[\$0]++ && ++n >= 16 {ok=1; exit} END {exit !ok}"; then
            exit 0
        fi
        kill -0 "$desktop" 2>/dev/null || { cat "$2/window.log"; exit 1; }
        sleep .25
    done
    cat "$2/window.log"; exit 1' sh "$pkg" "$work"
echo 'Verified native binaries, conversion, catalogue, OPDS, device discovery and folder transfers, local SMTP failure and a visible X11 desktop window.'
