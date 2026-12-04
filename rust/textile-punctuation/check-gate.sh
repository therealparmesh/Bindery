#!/bin/sh
# Use calibre's embedded Python for the reference and ordinary CPython for native extension tests.
set -eu
: "${CALIBRE_BIN_DIR:?Set CALIBRE_BIN_DIR to the calibre 9.20 executable directory}"
repo=$(cd "$(dirname "$0")/../.." && pwd)
host_python=$(command -v "${PYO3_PYTHON:-python3}")
runner=${RUST_ANYTHING:-rust-anything}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin" "$work/config"
cat >"$work/bin/python3" <<'PYTHON'
#!/bin/sh
if [ "${2:-}" = diff ]; then exec "$PYO3_PYTHON" "$@"; fi
case "$1" in
  */.rust-anything/*.py) driver=$1; shift; exec "$CALIBRE_BIN_DIR/calibre-debug" -e "$driver" -- "$@" ;;
  *) exec "$PYO3_PYTHON" "$@" ;;
esac
PYTHON
chmod +x "$work/bin/python3"
export PATH="$work/bin:$PATH" PYO3_PYTHON="$host_python" CALIBRE_CONFIG_DIRECTORY="$work/config"
export CALIBRE_DEVELOP_FROM="$repo/src" CALIBRE_RUNE_BUILTINS_ONLY=1 CALIBRE_IGNORE_CUSTOM_PLUGINS=1
cd "$repo"
if [ "${1:-}" = --record ]; then
    "$runner" record rust/textile-punctuation --inputs rust/textile-punctuation/inputs.jsonl
fi
"$runner" gate rust/textile-punctuation
