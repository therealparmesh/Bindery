"""Run with calibre-debug in develop mode, after building the Rust helper."""

import concurrent.futures
import os
import random
import unittest

from calibre.ebooks.compression import palmdoc
from calibre_extensions import cPalmdoc


def main():
    assert palmdoc._rust_codec is not None, 'Rust PalmDOC helper is required for parity checks'
    suite = palmdoc.find_tests()
    result = unittest.TextTestRunner(verbosity=1).run(suite)
    assert result.wasSuccessful()
    rng = random.Random(920)
    records = [bytes([n]) for n in range(256)]
    records.extend(rng.randbytes(n) for n in range(0, 4100, 3))
    for alphabet in (2, 4, 16, 128):
        records.extend(bytes(rng.randrange(alphabet) for _ in range(n)) for n in range(0, 4097, 49))
    records.extend([b' abcdefghij' * 2000, b'\xff' * 18000, '図書館 💾 ísland'.encode() * 1000])
    for record in records:
        encoded = palmdoc.compress_doc(record)
        assert encoded == cPalmdoc.compress(record)
        assert palmdoc.decompress_doc(encoded) == record == cPalmdoc.decompress(encoded)
    # Construct streams with defined output, including overlapping references and
    # short literal runs. Zero-distance references are invalid and checked in Rust.
    streams = [bytes([n]) for n in range(256)]
    for distance in (1, 2, 7, 31, 255, 2047):
        for length in range(3, 11):
            reference = (0x8000 | distance << 3 | length - 3).to_bytes(2)
            streams.append(b'x' * distance + reference)
            streams.append(b'x' * (distance - 1) + reference)
    for stream in streams:
        assert palmdoc.decompress_doc(stream) == cPalmdoc.decompress(stream)
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        assert list(pool.map(palmdoc.compress_doc, records[:256])) == [cPalmdoc.compress(x) for x in records[:256]]
    if hasattr(os, 'fork'):
        pid = os.fork()
        if not pid:
            ok = False
            try:
                ok = palmdoc.decompress_doc(b'Parent') == b'Parent'
                palmdoc._rust_codec.close()
            finally:
                os._exit(0 if ok else 1)
        assert os.waitpid(pid, 0)[1] == 0
        assert palmdoc.decompress_doc(b'After fork') == b'After fork'
    print(f'Matched {len(records)} compression/round trips and {len(streams)} decoder streams')


if __name__ == '__main__':
    main()
