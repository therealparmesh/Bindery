#!/bin/sh
# Record the pinned, unmodified release in calibre; replay against native code with the same HTTP bytes.
set -eu
case_dir=$1
case_test=$2
shift 2
export PROVIDER_CASE_ROOT="$case_dir" PROVIDER_NATIVE_CASE="$case_test"
crate=$(CDPATH= cd -- "$case_dir/../.." && pwd)
: "${CALIBRE_BIN_DIR:?Set CALIBRE_BIN_DIR to the calibre 9.20 binary directory}"

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

export CALIBRE_CONFIG_DIRECTORY="$scratch/config" CALIBRE_CACHE_DIRECTORY="$scratch/cache" CALIBRE_NO_LIVE_MODULES=1
cat > "$scratch/oracle" <<'EOF'
#!/bin/sh
exec "$CALIBRE_BIN_DIR/calibre-debug" -c 'import sys; p=sys.argv.pop(1); sys.argv[0]=p; exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))' "$PROVIDER_CASE_ROOT/reference.py" "$@"
EOF
cat > "$scratch/native" <<'EOF'
#!/bin/sh
output=$(PROVIDER_REPLAY_CASE="$1" "$PROVIDER_TEST_BINARY" --exact "$PROVIDER_NATIVE_CASE" --nocapture) || exit $?
printf '%s\n' "$output" | sed -n 's/^PROVIDER_RESULT //p'
EOF
chmod +x "$scratch/oracle" "$scratch/native"
python3 - "$case_dir/cases.json" >"$scratch/inputs.jsonl" <<'PY'
import json,sys
for name in json.load(open(sys.argv[1])):print(json.dumps(dict(name=name,args=[name])))
PY
PROVIDER_TEST_BINARY=$(cargo test --manifest-path "$crate/Cargo.toml" --locked --lib --no-run --message-format json | python3 -c 'import json,sys; print(next(row["executable"] for row in map(json.loads,sys.stdin) if row.get("executable")))')
export PROVIDER_TEST_BINARY
"${RUST_ANYTHING:-rust-anything}" app record "$scratch" --name "$(basename "$case_dir")" --inputs "$scratch/inputs.jsonl" --no-traps -- ./oracle
if ! "${RUST_ANYTHING:-rust-anything}" app replay "$scratch" --build "$scratch/native"; then
    cat "$scratch/rust/app-cases/replay-report.md" >&2
    exit 1
fi
if [ "${1:-}" = "--write" ]; then
    mkdir -p "$case_dir/recordings"
    cp "$scratch"/rust/app-cases/*.stdout "$case_dir/recordings/"
fi
