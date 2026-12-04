"""Record and replay book-body conversion contracts with Rust Anything and calibre 9.20."""
import argparse
import hashlib
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
FORMATS = ('azw3', 'mobi', 'docx', 'pdf-to-txt', 'snb', 'lrf')
START = 'The copper lantern warmed the quay.'
END = 'The final vessel left at dawn.'


def project(mode: str, fmt: str) -> None:
    if fmt not in FORMATS:
        raise SystemExit('Select a recorded book format')
    fixture = Path(os.environ['CALIBRE_FORMAT_FIXTURE'])
    stock = Path(os.environ['CALIBRE_BIN_DIR']) / ('ebook-convert.exe' if os.name == 'nt' else 'ebook-convert')
    with tempfile.TemporaryDirectory() as name:
        scratch = Path(name)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(scratch / 'config'), CALIBRE_CACHE_DIRECTORY=str(scratch / 'cache'),
                   QT_QPA_PLATFORM='offscreen', CALIBRE_IGNORE_CUSTOM_PLUGINS='1')
        env.pop('CALIBRE_DEVELOP_FROM', None)
        result = scratch / ('converted.' + fmt)
        txt = scratch / 'body.txt'
        driver = stock if mode == 'reference' else os.environ['CALIBRE_FORMAT_CONVERT']
        if fmt == 'pdf-to-txt':
            commands = [[driver, os.environ['CALIBRE_FORMAT_PDF_FIXTURE'], txt]]
        else:
            commands = [[driver, fixture, result], [stock, result, txt, '--newline', 'unix', '--txt-output-encoding', 'utf-8']]
        for args in commands:
            subprocess.run(args, env=env, cwd=scratch, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        content = ' '.join(txt.read_text(encoding='utf-8-sig').split())
        start = content.index(START)
        end = content.index(END, start) + len(END)
        print(content[start:end])


def main() -> None:
    if len(sys.argv) > 1 and sys.argv[1] in ('reference', 'native'):
        if len(sys.argv) == 3:
            project(sys.argv[1], sys.argv[2])
        else:
            print('Select a recorded book format')
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('runtime', type=Path)
    parser.add_argument('converter', type=Path)
    parser.add_argument('rust_anything', type=Path)
    parser.add_argument('--report', type=Path, help='Save the passing recorded reference book bodies as JSON')
    args = parser.parse_args()
    env = dict(os.environ, CALIBRE_BIN_DIR=str(args.runtime.resolve()),
               CALIBRE_FORMAT_FIXTURE=str(HERE / 'tests/fixtures/harbour.epub'), CALIBRE_FORMAT_CONVERT=str(args.converter.resolve()))
    tool = args.rust_anything.resolve()
    with tempfile.TemporaryDirectory() as name:
        repo = Path(name)
        pdf = repo / 'harbour.pdf'
        subprocess.run([env['CALIBRE_FORMAT_CONVERT'], env['CALIBRE_FORMAT_FIXTURE'], pdf], check=True)
        env['CALIBRE_FORMAT_PDF_FIXTURE'] = str(pdf)
        shutil.copy2(__file__, repo / 'adapter.py')
        (repo / 'cases.jsonl').write_text(''.join(json.dumps({'name': fmt, 'args': [fmt]})+'\n' for fmt in FORMATS))
        subprocess.run([tool, 'app', 'record', repo, '--inputs', repo / 'cases.jsonl', '--no-traps', '--timeout', '90', '--',
                        sys.executable, 'adapter.py', 'reference'], check=True, env=env)
        subprocess.run([tool, 'app', 'replay', repo, '--build', shlex.join([sys.executable, str(repo / 'adapter.py'), 'native'])], check=True, env=env)
        if args.report:
            case_dir = repo / 'rust/app-cases'
            captures = {fmt: (case_dir / (fmt + '.stdout')).read_text(encoding='utf-8') for fmt in FORMATS}
            version = subprocess.check_output([args.runtime.resolve() / ('calibre-debug.exe' if os.name == 'nt' else 'calibre-debug'), '--version'], text=True).strip()
            report = {'reference': version, 'epub_sha256': hashlib.sha256((HERE / 'tests/fixtures/harbour.epub').read_bytes()).hexdigest(),
                      'normalized_book_bodies': captures}
            args.report.write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
