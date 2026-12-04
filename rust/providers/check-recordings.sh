#!/bin/sh
set -eu
repo=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
: "${CALIBRE_BIN_DIR:?Set CALIBRE_BIN_DIR to a reference calibre 9.20.0 installation}"
export CALIBRE_CONFIG_DIRECTORY="$work/config" CALIBRE_CACHE_DIRECTORY="$work/cache"
export CALIBRE_NO_LIVE_MODULES=1 CALIBRE_IGNORE_CUSTOM_PLUGINS=1
cp "$repo/reference_store.py" "$work"
cat >"$work/oracle.sh" <<'EOF'
#!/bin/sh
exec "$CALIBRE_BIN_DIR/calibre-debug" -e "$PROVIDER_RECORDING_DIR/reference_store.py" -- "$@"
EOF
chmod +x "$work/oracle.sh"
export PROVIDER_RECORDING_DIR="$work"
python3 - "$repo" "$work" <<'PY'
import json, sys
from pathlib import Path
repo, work = map(Path,sys.argv[1:])
with (work/'inputs.jsonl').open('w') as f:
    for store in ('Amazon Kindle','Amazon AU Kindle','Amazon CA Kindle','Amazon DE Kindle','Amazon ES Kindle','Amazon FR Kindle','Amazon IN Kindle','Amazon IT Kindle','Amazon UK Kindle','Google Books','Barnes and Noble'):
        fixture = 'kindle' if store.startswith('Amazon') else ('google' if store.startswith('Google') else 'nook')
        print(json.dumps(dict(name=store.lower().replace(' ','-'),args=[store],stdin=(repo/'tests/fixtures'/f'{fixture}.html').read_text())),file=f)
PY
"${RUST_ANYTHING:-rust-anything}" app record "$work" --name retailer-listings --inputs "$work/inputs.jsonl" --no-traps -- ./oracle.sh
cargo build --locked --manifest-path "$repo/Cargo.toml" --example retail_replay
"${RUST_ANYTHING:-rust-anything}" app replay "$work" --build "${CARGO_TARGET_DIR:-$repo/target}/debug/examples/retail_replay"
if [ "${1:-}" = "--write" ]; then
    mkdir -p "$repo/recordings"
    cp "$work"/rust/app-cases/*.stdout "$repo/recordings/"
fi
