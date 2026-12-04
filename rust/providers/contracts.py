"""Exercise calibre's actual fixed providers. All network boundaries terminate in fixtures."""

import asyncio
import hashlib
import importlib
import io
import os
import socket
import subprocess
import tempfile
import unittest
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from queue import Queue
from threading import Event
from typing import Self
from unittest.mock import AsyncMock, Mock, patch
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit

from calibre.customize import builtins
from calibre.customize.ui import metadata_plugins
from calibre.ebooks.metadata.book.base import Metadata
from calibre.ebooks.metadata.sources import amazon, cli, google, google_images, search_engines, update
from calibre.gui2.store import amazon_live
from calibre.gui2.store.stores import bn_plugin, google_books_plugin
from calibre.utils import provider_http
from calibre.utils.logging import Log

ISBN = '9780743273565'
ASIN = 'B012345678'
GOOGLE_ID = 'harbor123'
GOOGLE_DETAIL = 'https://www.google.com/books/feeds/volumes/' + GOOGLE_ID
GOOGLE_FEED = f'''<feed xmlns="http://www.w3.org/2005/Atom" xmlns:dc="http://purl.org/dc/terms"><entry>
<id>{GOOGLE_DETAIL}</id><link rel="self" href="{GOOGLE_DETAIL}"/>
<link rel="http://schemas.google.com/books/2008/thumbnail" href="https://books.google.com/thumb"/>
<dc:title>Night Harbor</dc:title><dc:creator>A. Reader</dc:creator><dc:identifier>ISBN:{ISBN}</dc:identifier>
<dc:language>en</dc:language><dc:publisher>Sail Press</dc:publisher><dc:subject>Ships / Fiction</dc:subject>
</entry></feed>'''.encode()
COVER = b'fixture image bytes'
KINDLE_LISTING = f'''<div data-component-type="s-search-result" data-asin="{ASIN}"><h2>Night Harbor</h2>
<div class="a-row a-size-base a-color-base"><a href="/dp/{ASIN}">Kindle Edition</a></div>
<img class="s-image" src="https://images.example/harbor.jpg"></div>'''
BN_LISTING = '''<section id="gridView"><div class="product-shelf-tile-book">
<div class="product-shelf-title"><a href="/w/night-harbor/1">Night Harbor</a></div>
<div class="product-shelf-author"><a>A. Reader</a></div><div class="product-shelf-image"><img src="https://img.example/cover.jpg"></div>
<div class="product-shelf-pricing"><div class="current"><span>$4.99</span></div></div></div></section>'''
GOOGLE_LISTING = '''<div id="rso"><div><a href="https://books.google.com/books?id=harbor123"><h3>Night Harbor</h3></a>
<a class="fl" href="/author">A. Reader</a><a class="fl" href="/preview">Preview</a></div></div>'''
GOOGLE_STORE_DETAIL = '''<div class="sidebarcover"><img src="https://img.example/harbor.jpg"></div>
<div id="gb-get-book-container"><a>Free ebook</a></div><div class="download-panel-div"><a>epub</a><a>pdf</a></div>'''


class Transport:
    def __init__(self, *responses: bytes | str | Exception) -> None:
        self.responses = list(responses)
        self.calls = []

    def open(self, url: str, timeout: float | None = None) -> io.BytesIO:
        self.calls.append((url, timeout))
        if not self.responses:
            raise AssertionError(f'unexpected request {url}')
        result = self.responses.pop(0)
        if isinstance(result, HTTPError):
            result.url = url
        if isinstance(result, Exception):
            raise result
        return io.BytesIO(result.encode() if isinstance(result, str) else result)

    open_novisit = open

    def clone_browser(self) -> Self:
        return self


def throttled(code: int = 429) -> HTTPError:
    return HTTPError('https://example.test/', code, 'limit', {'Retry-After': '17'}, None)


class ProviderContracts(unittest.TestCase):
    def setUp(self) -> None:
        assert os.environ.get('CALIBRE_RUNE_BUILTINS_ONLY') == '1'
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        # A missing fixture fails the test before any external request can leave.
        self.stack.enter_context(patch.object(socket.socket, 'connect', side_effect=AssertionError('unexpected network call')))
        self.cache = self.stack.enter_context(tempfile.TemporaryDirectory())
        self.stack.enter_context(patch.object(provider_http, 'cache_dir', return_value=self.cache))
        self.abort = Event()
        self.log = Log()
        self.log.outputs = []

    def test_fixed_provider_modules(self) -> None:
        from calibre.gui2.store import amazon_base

        self.assertIs(amazon_base.live_module(), amazon_live)
        self.assertIs(update.search_engines_module(), update.builtin_search_engines)
        self.assertFalse(update.update_sources())
        self.assertEqual(amazon.Amazon.capabilities, {'identify', 'cover'})
        self.assertEqual(google.GoogleBooks.capabilities, {'identify'})
        self.assertEqual(google_images.GoogleImages.capabilities, {'cover'})

    def test_google_isbn_feed_details_and_cached_cover(self) -> None:
        provider = google.GoogleBooks(None)
        http = Transport(GOOGLE_FEED, GOOGLE_FEED, COVER)
        provider._browser = http
        results = Queue()
        provider.identify(self.log, results, self.abort, identifiers={'isbn': ISBN}, timeout=7)
        self.assertEqual(results.qsize(), 1)
        mi = results.get_nowait()
        self.assertEqual((mi.title, mi.authors, mi.isbn, mi.tags), ('Night Harbor', ['A. Reader'], ISBN, ['Ships', 'Fiction']))
        self.assertEqual(mi.identifiers['google'], GOOGLE_ID)
        url, timeout = http.calls[0]
        self.assertEqual((urlsplit(url).hostname, timeout), ('books.google.com', 7))
        self.assertEqual(parse_qs(urlsplit(url).query)['q'], ['isbn:' + ISBN])
        self.assertEqual(http.calls[1], (GOOGLE_DETAIL, 7))
        self.assertEqual(provider.id_from_url(provider.get_book_url(mi.identifiers)[2]), ('google', GOOGLE_ID))
        cached = provider.get_cached_cover_url({'isbn': ISBN})
        self.assertEqual(cached, provider.GOOGLE_COVER % GOOGLE_ID)
        provider.download_cover(self.log, results, self.abort, identifiers={'isbn': ISBN}, timeout=7)
        self.assertEqual(results.get_nowait()[1], COVER)
        self.assertEqual(http.calls[2:], [(cached + '&zoom=0', 7)])

    def test_google_direct_id_and_detail_throttling(self) -> None:
        provider = google.GoogleBooks(None)
        for code in (403, 429, 503):
            with self.subTest(code=code), patch.object(google.time, 'sleep') as sleep:
                http = Transport(HTTPError(GOOGLE_DETAIL, code, 'refused', {}, None))
                provider._browser = http
                result = provider.identify(self.log, Queue(), self.abort, title='Harbor', authors=['Reader'], identifiers={'google': GOOGLE_ID})
                self.assertIn(str(code), result)
                self.assertEqual(http.calls, [(GOOGLE_DETAIL, 30)])
                sleep.assert_not_called()

    def test_google_cover_variants_and_abort(self) -> None:
        provider = google.GoogleBooks(None)
        provider.cache_identifier_to_cover_url(GOOGLE_ID, 'https://images.example/cover')
        provider._browser = http = Transport(b'', COVER)
        results = Queue()
        provider.download_cover(self.log, results, self.abort, identifiers={'google': GOOGLE_ID})
        self.assertEqual(results.get_nowait()[1], COVER)
        self.assertEqual([url for url, _ in http.calls], ['https://images.example/cover&zoom=0', 'https://images.example/cover&zoom=1'])
        self.abort.set()
        provider.download_cover(self.log, results, self.abort, identifiers={'google': GOOGLE_ID})
        self.assertEqual(len(http.calls), 2)

    def test_google_fallback_only_after_empty_response(self) -> None:
        provider = google.GoogleBooks(None)
        provider._browser = http = Transport(b'<feed xmlns="http://www.w3.org/2005/Atom"/>', throttled())
        with patch.object(provider, 'identify_via_web_search') as fallback:
            provider.identify(self.log, Queue(), self.abort, title='Harbor', authors=['Reader'])
            fallback.assert_called_once()
            result = provider.identify(self.log, Queue(), self.abort, title='Harbor', authors=['Reader'])
            self.assertIn('429', result)
            self.assertEqual(fallback.call_count, 1)
        self.assertEqual(len(http.calls), 2)

    def test_amazon_regions_ids_and_queries(self) -> None:
        provider = amazon.Amazon(None)
        self.assertEqual(len(provider.AMAZON_DOMAINS), 14)
        for domain in provider.AMAZON_DOMAINS:
            provider.testing_domain = domain
            key = 'amazon' if domain == 'com' else 'amazon_' + domain
            with self.subTest(domain=domain):
                url = provider.get_book_url({key: ASIN})[2]
                self.assertEqual(url, provider.referrer_for_domain(domain) + 'dp/' + ASIN)
                self.assertEqual(provider.id_from_url(url), (key, ASIN))
                self.assertEqual(provider.create_query(self.log, identifiers={key: ASIN, 'isbn': ISBN}), ([ASIN], 'aps', domain, True))
                terms, department, d, uses_id = provider.create_query(self.log, 'Night Harbor', ['A. Reader'])
                self.assertIn('Harbor', terms)
                self.assertEqual((department, d, uses_id), ({'br': 'digital-text', 'nl': 'aps'}.get(domain, 'stripbooks'), domain, False))
        self.assertEqual(provider.get_domain_and_asin({'mobi-asin': ASIN}), (None, None))
        provider.prefs['use_mobi_asin'] = True
        self.assertEqual(provider.get_domain_and_asin({'mobi-asin': ASIN}), (domain, ASIN))
        self.assertEqual(provider.get_domain_and_asin({'mobi-asin': ASIN, 'amazon_uk': 'B000000001'}), ('uk', 'B000000001'))

    def test_amazon_identifier_first_search_retry_and_block(self) -> None:
        provider = amazon.Amazon(None)
        provider.testing_server = 'amazon'
        provider.testing_domain = 'uk'
        from calibre.web.automate import metadata

        payload = {'details': []}
        with patch.object(metadata, 'run_in_browser', side_effect=[payload, payload, payload]) as browser:
            provider.identify(self.log, Queue(), self.abort, 'Night Harbor', ['A. Reader'], {'amazon_uk': ASIN}, timeout=5)
            direct, search, retry = browser.call_args_list
            self.assertEqual(direct.args, ('amazon', 'details', {'urls': ['https://www.amazon.co.uk/dp/' + ASIN]}))
            self.assertEqual((search.args[2]['site'], search.args[2]['query']), ('www.amazon.co.uk', ASIN))
            self.assertIn('Harbor', retry.args[2]['query'])
            self.assertEqual(search.args[2]['max_results'], 5)
            self.assertEqual(retry.kwargs, {'timeout': 120})
        with patch.object(metadata, 'run_in_browser', return_value={'error': 'verification required', 'kind': 'captcha'}) as browser:
            with patch.object(provider, 'identify_with_search_engine') as fallback:
                provider.identify(self.log, Queue(), self.abort, 'Harbor', ['Reader'], {'amazon_uk': ASIN})
                self.assertEqual(browser.call_count, 1)
                fallback.assert_not_called()

    def test_amazon_cover_cache_and_pacing(self) -> None:
        provider = amazon.Amazon(None)
        provider.testing_server = 'amazon'
        provider.cache_isbn_to_identifier(ISBN, ASIN)
        url = 'https://images.example/cover.jpg'
        provider.cache_identifier_to_cover_url(ASIN, url)
        provider._browser = http = Transport(COVER, throttled())
        with patch.object(amazon.time, 'sleep') as wait, patch.object(provider, 'identify') as identify:
            results = Queue()
            provider.download_cover(self.log, results, self.abort, identifiers={'isbn': ISBN}, timeout=8)
            self.assertEqual(results.get_nowait()[1], COVER)
            provider.download_cover(self.log, results, self.abort, identifiers={'asin': ASIN}, timeout=8)
            self.assertTrue(results.empty())
            self.assertEqual(wait.call_args_list, [unittest.mock.call(1)] * 2)
            identify.assert_not_called()
        self.assertEqual(http.calls, [(url, 8)] * 2)

    def test_amazon_registered_kindle_stores(self) -> None:
        from calibre.web.automate import metadata

        stores = [c for c in builtins.plugins if str(getattr(c, 'actual_plugin', '')).endswith(':AmazonKindleStore')]
        self.assertEqual(len(stores), 9)
        hosts = set()
        for registry in stores:
            module, name = registry.actual_plugin.split(':')
            cls = getattr(importlib.import_module(module), name)
            store = object.__new__(cls)
            with patch.object(metadata, 'run_in_browser', return_value={'html': KINDLE_LISTING * 2}) as browser:
                (result,) = list(store.search(b'Night Harbor', max_results=3, timeout=9))
                payload = browser.call_args.args[2]
                self.assertEqual(payload, {'site': urlsplit(cls.SEARCH_BASE_URL).hostname, 'query': 'Night Harbor', 'department': 'digital-text'})
                self.assertEqual((browser.call_count, browser.call_args.kwargs['timeout']), (1, 120))
                self.assertEqual((result.detail_item, result.title, result.formats), (ASIN, 'Night Harbor', 'Kindle'))
                self.assertTrue(amazon_live.get_store_link_amazon(store, result.detail_item).endswith('/dp/' + ASIN))
                hosts.add(payload['site'])
        self.assertEqual(len(hosts), 9)

    def test_bn_query_listing_and_429(self) -> None:
        http = Transport(BN_LISTING, throttled())
        query = 'C# / été'
        store = object.__new__(bn_plugin.BNStore)
        with patch.object(bn_plugin, 'browser', return_value=http):
            (result,) = list(store.search(query.encode(), timeout=11))
            url, timeout = http.calls[0]
            self.assertEqual(urlsplit(url).path, '/s/C%23-%2F-%C3%A9t%C3%A9')
            self.assertEqual(parse_qs(urlsplit(url).query), {'keyword': [query], 'store': ['ebook'], 'view': ['list']})
            self.assertEqual(timeout, 11)
            self.assertEqual((result.title, result.author, result.price, result.formats), ('Night Harbor', 'A. Reader', '$4.99', 'Nook'))
            self.assertEqual((result.cover_url, result.detail_item), ('https://img.example/cover.jpg', 'https://www.barnesandnoble.com/w/night-harbor/1'))
            with self.assertRaises(HTTPError):
                list(store.search(query, timeout=11))
        self.assertEqual(len(http.calls), 2)

    def test_amazon_direct_metadata_fields_and_browser_failure(self) -> None:
        from calibre.web.automate import metadata

        provider = amazon.Amazon(None)
        provider.testing_server = 'auto'
        url = 'https://www.amazon.com/dp/' + ASIN
        page = f'''<html><head><link rel="canonical" href="{url}" /></head><body><h1 id="title">Night Harbor</h1>
        <div id="byline"><span class="author"><a class="a-link-normal">A. Reader</a></span></div>
        <img id="main-image" src="https://images.example/cover.jpg"></body></html>'''
        with patch.object(metadata, 'run_in_browser', return_value={'details': [{'url': url, 'html': page}]}) as browser:
            results = Queue()
            provider.identify(self.log, results, self.abort, identifiers={'asin': ASIN})
            self.assertEqual(browser.call_count, 1)
            self.assertEqual(results.qsize(), 1)
            mi = results.get_nowait()
            self.assertEqual((mi.title, mi.authors, mi.identifiers['amazon']), ('Night Harbor', ['A. Reader'], ASIN))
        with patch.object(metadata, 'run_in_browser', side_effect=metadata.BrowserFailed('local browser unavailable')):
            with patch.object(provider, 'identify_with_search_engine') as fallback:
                provider.identify(self.log, Queue(), self.abort, 'Night Harbor', ['A. Reader'])
                self.assertEqual(fallback.call_count, 1)
                provider.testing_server = 'amazon'
                provider.identify(self.log, Queue(), self.abort, 'Night Harbor', ['A. Reader'])
                self.assertEqual(fallback.call_count, 1)

    def test_search_engine_pacing_persists_between_calls(self) -> None:
        with tempfile.TemporaryDirectory() as folder, patch.object(search_engines, 'cache_dir', return_value=folder):
            with patch.object(search_engines.time, 'time', return_value=100.0), patch.object(search_engines.time, 'sleep') as wait:
                with search_engines.rate_limit('google'):
                    pass
                wait.assert_not_called()
            with patch.object(search_engines.time, 'time', return_value=100.5), patch.object(search_engines.time, 'sleep') as wait:
                with search_engines.rate_limit('google'):
                    pass
                wait.assert_called_once_with(1.5)
            with patch.object(search_engines.time, 'time', return_value=101.0), patch.object(search_engines.time, 'sleep') as wait:
                with search_engines.rate_limit('bing'):
                    pass
                wait.assert_not_called()

    def test_google_images_search_and_block(self) -> None:
        from calibre.web.automate import metadata

        provider = google_images.GoogleImages(None)
        raw = (
            '<html>'
            + (' ' * 120)
            + '<div data-tbnid="cover1"></div><script>["cover1",["https://images.example/thumb",20,30],["https://images.example/cover",800,1000]]</script></html>'
        )
        with patch.object(metadata, 'run_in_browser', return_value={'html': raw}) as browser:
            urls = provider.get_image_urls('Night Harbor', 'A. Reader', self.log, self.abort, 5)
            self.assertEqual(urls, ['https://images.example/cover'])
            self.assertEqual(browser.call_count, 1)
            q = parse_qs(urlsplit(browser.call_args.args[2]['url']).query)
            self.assertEqual((q['udm'], q['imgsz'], q['as_q']), (['2'], ['svga'], ['Night Harbor A. Reader']))
            self.assertEqual(browser.call_args.kwargs, {'timeout': 120})
        with patch.object(metadata, 'run_in_browser', return_value={'error': 'verification required'}):
            with patch.object(provider, 'search_without_browser') as fallback:
                self.assertEqual(provider.get_image_urls('Harbor', 'Reader', self.log, self.abort, 5), [])
                fallback.assert_not_called()

    def test_google_dummy_cover_and_request_cap(self) -> None:
        provider = google.GoogleBooks(None)
        provider.cache_identifier_to_cover_url(GOOGLE_ID, 'https://images.example/cover')
        provider._browser = http = Transport(b'placeholder', COVER)
        digest = hashlib.md5(b'placeholder').hexdigest()
        with patch.object(provider, 'DUMMY_IMAGE_MD5', frozenset((digest,))):
            results = Queue()
            provider.download_cover(self.log, results, self.abort, identifiers={'google': GOOGLE_ID})
            self.assertEqual(results.get_nowait()[1], COVER)
        self.assertEqual(len(http.calls), 2)
        provider = google_images.GoogleImages(None)
        provider.prefs['max_covers'] = 2
        urls = ['https://images.example/' + str(i) for i in range(5)]
        with patch.object(provider, 'get_image_urls', return_value=urls):
            provider._browser = http = Transport(COVER, COVER)
            results = Queue()
            provider.download_cover(self.log, results, self.abort, title='Harbor', authors=['Reader'], timeout=1)
            self.assertEqual(sorted(http.calls), [(url, 60) for url in urls[:2]])
            self.assertEqual(results.qsize(), 2)
            provider._browser = http = Transport(COVER)
            provider.download_cover(self.log, Queue(), self.abort, title='Harbor', authors=['Reader'], get_best_cover=True)
            self.assertEqual(http.calls, [(urls[0], 60)])

    def test_store_cooldown_expiry_and_origin(self) -> None:
        store = object.__new__(bn_plugin.BNStore)
        http = Transport(throttled(), BN_LISTING)
        with patch.object(bn_plugin, 'browser', return_value=http), patch.object(provider_http, 'time', return_value=1000) as clock:
            with self.assertRaises(HTTPError):
                list(store.search('Night Harbor'))
            clock.return_value = 1016
            with self.assertRaisesRegex(HTTPError, 'cooldown'):
                list(store.search('different query'))
            self.assertEqual(len(http.calls), 1)
            for url in ('http://www.barnesandnoble.com/', 'https://www.barnesandnoble.com:8443/', 'https://other.example/'):
                provider_http.check_origin(url)
            with self.assertRaises(HTTPError):
                provider_http.check_origin('https://www.barnesandnoble.com:443/other')
            clock.return_value = 1017
            self.assertEqual(len(list(store.search('Night Harbor'))), 1)
            self.assertEqual(len(http.calls), 2)

    def test_retry_after_date_and_shared_process(self) -> None:
        from email.utils import formatdate

        url = 'https://store.example/books'
        with patch.object(provider_http, 'time', return_value=1000):
            provider_http.note_response(url, 503, [('retry-after', formatdate(1060, usegmt=True))])
            provider_http.note_response(url, 429, {'Retry-After': '2'})
            for value in ('', 'bad', '-20'):
                provider_http.note_response(url, 503, {'Retry-After': value})
        from calibre.constants import get_version

        self.assertTrue(get_version().startswith('9.20'))
        child = (
            'from calibre.utils import provider_http as p\n'
            f'p.cache_dir = lambda: {self.cache!r}\n'
            'p.time = lambda: 1040\n'
            'from urllib.error import HTTPError\n'
            f'try: p.check_origin({url!r})\n'
            'except HTTPError as e: print(e.code, e.headers["Retry-After"])\n'
        )
        output = subprocess.check_output([os.path.join(os.environ['CALIBRE_BIN_DIR'], 'calibre-debug'), '-c', child], text=True)
        self.assertIn('503 20', output)

    def test_kindle_block_ends_submission(self) -> None:
        from calibre.web.automate import metadata

        store = Mock(SEARCH_BASE_URL='https://www.amazon.co.uk/s/')
        with patch.object(metadata, 'run_in_browser', return_value={'error': 'verification required', 'kind': 'captcha'}) as browser:
            with patch.object(amazon_live, 'search_with_scraper') as second:
                with self.assertRaises(amazon_live.AmazonBlocked):
                    amazon_live.search_results_html(store, 'Night Harbor', 10)
                self.assertEqual(browser.call_count, 1)
                second.assert_not_called()

    def test_browser_response_and_verification_pages(self) -> None:
        from calibre.web.automate import metadata
        from calibre.web.automate.camoufox import ResponseInfo

        url = 'https://www.amazon.co.uk/dp/' + ASIN
        page = Mock(url=url)
        handler = metadata.AmazonHandler(Mock())
        page.response_for.return_value = ResponseInfo(429, 'Too Many Requests', (('Retry-After', '8'),), False)
        with self.assertRaisesRegex(metadata.Blocked, '429'):
            asyncio.run(handler.check_page(page, metadata.Deadline(0)))
        with patch.object(metadata, 'make_request') as dispatch:
            result = metadata.run_in_browser('amazon', 'search', {'site': 'www.amazon.co.uk'})
            self.assertEqual(result['kind'], 'http')
            dispatch.assert_not_called()
        page.response_for.return_value = None
        page.wait_for_execution_context = AsyncMock(return_value=123)
        page.html = AsyncMock(return_value='<div id="challenge-container"></div>')
        with self.assertRaisesRegex(metadata.Blocked, 'challenge'):
            asyncio.run(handler.check_page(page, metadata.Deadline(0)))
        page.click.assert_not_called()
        page.wait_for_new_execution_context.assert_not_called()

    def test_store_html_verification_is_an_error(self) -> None:
        captcha = '<html><form id="captcha-form"><div id="recaptcha"></div></form></html>'
        for module, cls in ((google_books_plugin, google_books_plugin.GoogleBooksStore), (bn_plugin, bn_plugin.BNStore)):
            http = Transport(captcha)
            with self.subTest(module=module.__name__), patch.object(module, 'browser', return_value=http):
                with self.assertRaisesRegex(provider_http.ProviderVerificationRequired, 'requested verification'):
                    list(object.__new__(cls).search('Night Harbor'))
                self.assertEqual(len(http.calls), 1)

    def test_throttled_cover_ends_zoom_variants(self) -> None:
        provider = google.GoogleBooks(None)
        provider.cache_identifier_to_cover_url(GOOGLE_ID, 'https://images.example/cover')
        provider._browser = http = Transport(throttled())
        results = Queue()
        provider.download_cover(self.log, results, self.abort, identifiers={'google': GOOGLE_ID})
        provider.download_cover(self.log, results, self.abort, identifiers={'google': GOOGLE_ID})
        self.assertTrue(results.empty())
        self.assertEqual(len(http.calls), 1)

    def test_fetch_command_restricts_both_worker_sets(self) -> None:
        configured = {}
        for phase in ('identify', 'cover'):
            called = {}
            for source in metadata_plugins([phase]):
                if not source.is_configured():
                    continue

                def identify(log: Log, result_queue: Queue, abort: Event, **kwargs: object) -> None:
                    result = Metadata('Night Harbor', ['A. Reader'])
                    result.source_relevance = 0
                    result_queue.put(result)

                method = 'identify' if phase == 'identify' else 'download_cover'
                called[source.name] = self.stack.enter_context(patch.object(source, method, side_effect=identify if phase == 'identify' else None))
            configured[phase] = called

        self.assertIn('Google', configured['identify'])
        self.assertNotIn('Google', configured['cover'])
        self.assertIn('Amazon.com', configured['cover'])
        for sources in (['Google'], ['Amazon.com'], ['Google', 'Amazon.com'], []):
            flags = [arg for source in sources for arg in ('--allowed-plugin', source)]
            with self.subTest(sources=sources), redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                result = cli.main([
                    'fetch-ebook-metadata',
                    '--title',
                    'Night Harbor',
                    '--authors',
                    'A. Reader',
                    '--cover',
                    os.path.join(self.cache, 'cover.jpg'),
                    *flags,
                ])
                self.assertEqual(result, 0)
                for phase, calls in configured.items():
                    expected = set(calls) if not sources else set(sources).intersection(calls)
                    self.assertEqual({name for name, method in calls.items() if method.call_count}, expected, phase)
                    self.assertTrue(all(calls[name].call_count == 1 for name in expected))
                    for method in calls.values():
                        method.reset_mock()

    def test_google_store_details(self) -> None:
        store = object.__new__(google_books_plugin.GoogleBooksStore)
        http = Transport(GOOGLE_LISTING, GOOGLE_STORE_DETAIL)
        with patch.object(google_books_plugin, 'browser', return_value=http):
            (result,) = list(store.search('été & sky', timeout=9))
            self.assertEqual((result.title, result.author), ('Night Harbor', 'A. Reader'))
            self.assertEqual(parse_qs(urlsplit(http.calls[0][0]).query), {'tbm': ['bks'], 'q': ['été & sky']})
            self.assertEqual(len(http.calls), 1)
            self.assertTrue(store.get_details(result, timeout=9))
            self.assertEqual(http.calls[1], (result.detail_item, 9))
            self.assertEqual((result.cover_url, result.price, result.formats), ('https://img.example/harbor.jpg', '$0.00', 'EPUB, PDF'))


if __name__ == '__main__':
    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(ProviderContracts))
    raise SystemExit(0 if result.wasSuccessful() else 1)
