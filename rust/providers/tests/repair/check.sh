#!/bin/sh
set -eu
here=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
: "${REPAIR_REFERENCE_DIR:?Point this at the upstream ebook-metadata-repair/plugin directory}"
export REPAIR_REFERENCE_DIR
exec sh "$here/../record-source.sh" "$here" repair::recordings::original_store_contracts "$@"
