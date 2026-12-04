"""Independent adapter for Rust Anything: the pinned upstream binary named in argv[1]."""

import os
import sys
from pathlib import Path

# Restrict discovery and execution to the supported baseline and isolated configuration.
runtime = Path(os.environ['CALIBRE_BIN_DIR']).resolve(strict=True)
if not os.environ.get('CALIBRE_CONFIG_DIRECTORY'):
    raise SystemExit('Recording requires a disposable CALIBRE_CONFIG_DIRECTORY')
name, *args = sys.argv[1:]
if not name or Path(name).name != name or name.startswith('-'):
    raise SystemExit(f'Invalid reference command {name!r}')
command = runtime / (name + ('.exe' if os.name == 'nt' else ''))
os.execv(command, [str(command), *args])
