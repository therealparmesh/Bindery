"""Check real output files with the independent 9.20.0 converter and its text reader."""
import argparse
import concurrent.futures
import os
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
BOOK = HERE / 'tests/fixtures/harbour.epub'
FORMATS = 'azw3 docx epub fb2 htmlz kepub lit lrf mobi oeb pdb pdf pmlz rb rtf snb tcr txt txtz zip'.split()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('calibre_bin', type=Path)
    parser.add_argument('native', type=Path, help='Compiled Rust convert example')
    parser.add_argument('--jobs', type=int, default=3)
    args = parser.parse_args()
    native = args.native.resolve()
    runtime = args.calibre_bin.resolve()
    exe = '.exe' if os.name == 'nt' else ''
    converter = runtime / ('ebook-convert' + exe)
    debug = runtime / ('calibre-debug' + exe)
    env = dict(os.environ, CALIBRE_IGNORE_CUSTOM_PLUGINS='1', QT_QPA_PLATFORM='offscreen')
    env.pop('CALIBRE_DEVELOP_FROM', None)
    version = subprocess.check_output([debug, '--version'], env=env, text=True).strip()
    assert version.replace('.exe ', ' ') in {'calibre-debug (calibre 9.20)', 'calibre-debug (calibre 9.20.0)'}, version
    expected = (HERE / 'tests/fixtures/harbour.txt').read_text(encoding='utf-8')
    phrases = [p.strip() for p in expected.splitlines() if p.strip()]

    def check(fmt: str) -> bool:
        try:
            with tempfile.TemporaryDirectory() as scratch:
                work = Path(scratch)
                local_env = dict(env, CALIBRE_CONFIG_DIRECTORY=str(work / 'config'), CALIBRE_CACHE_DIRECTORY=str(work / 'cache'))
                def run(argv: list) -> None:
                    result = subprocess.run(argv, env=local_env, cwd=work, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
                    if result.returncode:
                        raise ValueError(result.stdout.decode(errors='replace')[-650:])
                target = work / ('result.' + fmt)
                run([native, BOOK, target])
                if fmt == 'oeb':
                    target = next(target.rglob('*.opf'))
                text = work / 'readback.txt'
                if fmt == 'txt':
                    text = target
                else:
                    encoding = {'tcr': 'utf-8', 'pdb': 'cp1252'}.get(fmt)
                    options = ['--input-encoding', encoding] if encoding else []
                    run([converter, target, text, '--newline', 'unix', '--txt-output-encoding', 'utf-8', *options])
                content = ' '.join(text.read_text(encoding='utf-8-sig').split())
                offset = 0
                for phrase in phrases:
                    offset = content.index(phrase, offset) + len(phrase)
            print(f'PASS {fmt}', flush=True)
            return True
        except Exception as err:
            print(f'FAIL {fmt}: {err}', flush=True)
            return False

    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        successes = sum(pool.map(check, FORMATS))
    print(f'{successes}/{len(FORMATS)} native outputs read back in order')
    raise SystemExit(successes != len(FORMATS))


if __name__ == '__main__':
    main()
