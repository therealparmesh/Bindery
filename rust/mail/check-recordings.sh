#!/bin/sh
set -eu
here=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
: "${CALIBRE_BIN_DIR:?Set CALIBRE_BIN_DIR to the calibre 9.20.0 reference executables}"
export MAIL_CASE="$here/tests/relay_case.py" CALIBRE_CONFIG_DIRECTORY="$work/config" CALIBRE_CACHE_DIRECTORY="$work/cache"
export SMTP_REFERENCE="$CALIBRE_BIN_DIR/calibre-smtp"
cargo build --locked --manifest-path "$here/Cargo.toml" --example smtp_replay
export SMTP_NATIVE="${CARGO_TARGET_DIR:-$here/target}/debug/examples/smtp_replay"
for case in compose filter attachment; do
    printf '{"name":"%s","args":["%s"]}\n' "$case" "$case"
done >"$work/inputs.jsonl"
cat >"$work/reference" <<'EOF'
#!/bin/sh
SMTP_TARGET="$SMTP_REFERENCE" exec python3 "$MAIL_CASE" "$@"
EOF
cat >"$work/native" <<'EOF'
#!/bin/sh
SMTP_TARGET="$SMTP_NATIVE" exec python3 "$MAIL_CASE" "$@"
EOF
chmod +x "$work/reference" "$work/native"
"${RUST_ANYTHING:-rust-anything}" app record "$work" --name smtp --inputs "$work/inputs.jsonl" --no-traps -- ./reference
"${RUST_ANYTHING:-rust-anything}" app replay "$work" --build "$work/native"
if [ "${1:-}" = "--write" ]; then
    mkdir -p "$here/recordings"
    cp "$work"/rust/app-cases/*.stdout "$here/recordings/"
fi
