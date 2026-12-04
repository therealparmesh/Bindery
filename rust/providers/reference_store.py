"""Recording adapter, run inside the reference calibre runtime with local HTML on stdin."""
import io
import json
import sys
from unittest.mock import patch

from calibre.customize import builtins
from calibre.gui2.store import amazon_live
from calibre.gui2.store.stores import bn_plugin, google_books_plugin

store = sys.argv[-1]
raw = sys.stdin.buffer.read()
if store == 'Barnes and Noble':
    source = object.__new__(bn_plugin.BNStore)
    with patch.object(bn_plugin, 'browser') as browser:
        browser.return_value.open.return_value = io.BytesIO(raw)
        rows = list(source.search('Night Harbor'))
elif store == 'Google Books':
    source = object.__new__(google_books_plugin.GoogleBooksStore)
    with patch.object(google_books_plugin, 'browser') as browser:
        browser.return_value.open.return_value = io.BytesIO(raw)
        rows = list(source.search('Night Harbor'))
else:
    source = next(c for c in builtins.plugins if c.name == store)(None)
    source = source.load_actual_plugin(None)
    rows = list(amazon_live.parse_results(raw.decode(), 15))
for item in rows:
    if store.startswith('Amazon'):
        item.detail_item = amazon_live.get_store_link_amazon(source, item.detail_item)
print(json.dumps([[item.title or '', item.author or '', item.price or '', item.formats or '', item.detail_item or '', item.cover_url or ''] for item in rows],
                 ensure_ascii=False, separators=(',', ':')))
