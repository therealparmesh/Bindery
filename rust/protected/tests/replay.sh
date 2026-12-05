#!/bin/sh
set -eu
: "${DEDRM_REFERENCE:?Set to noDRM/DeDRM_tools at 7379b453199ed1ba91bf3a4ce4875d5ed3c309a9}"
here=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
: "${CALIBRE_IMPORT_FIXTURE:=$here/../target/debug/examples/import_fixture}"
: "${PROOF_PYTHON:=python3}"
export DEDRM_REFERENCE CALIBRE_IMPORT_FIXTURE PROOF_PYTHON
[ "$(git -C "$DEDRM_REFERENCE" rev-parse HEAD)" = 7379b453199ed1ba91bf3a4ce4875d5ed3c309a9 ]
export PROTECTED_PROOF="$here/contracts.py"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cat > "$work/original" <<'EOF'
#!/bin/sh
exec "$PROOF_PYTHON" "$PROTECTED_PROOF" original "$@"
EOF
cat > "$work/native" <<'EOF'
#!/bin/sh
exec "$PROOF_PYTHON" "$PROTECTED_PROOF" native "$@"
EOF
chmod +x "$work/original" "$work/native"
"$PROOF_PYTHON" "$PROTECTED_PROOF" inputs >"$work/inputs.jsonl"
"${RUST_ANYTHING:-rust-anything}" app record "$work" --name purchased-import --inputs "$work/inputs.jsonl" --no-traps -- ./original
"${RUST_ANYTHING:-rust-anything}" app replay "$work" --build "$work/native"
