import os
import re
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import dataapi as D


def envelope(rows, next_cursor=None):
    return {
        'data': rows,
        'pagination': {'limit': 500, 'offset': 0, 'has_more': next_cursor is not None, 'next_cursor': next_cursor},
    }


POSITION = {
    'proxy_wallet': '0xwallet', 'token_id': 'tok-1', 'condition_id': '0xcond1',
    'current_size': 12.5, 'avg_price': 0.4, 'current_price': 0.6, 'current_value': 7.5,
    'unrealized_pnl': 2.5, 'percent_pnl': 50.0, 'redeemable': False, 'negative_risk': True,
    'end_date': '2026-12-01', 'title': 'T', 'outcome': 'Yes', 'opposite_token_id': 'tok-2',
}


class MappingTests(unittest.TestCase):

    def test_a_position_is_rekeyed_to_the_names_the_observers_read(self):
        row = D.to_v1('positions', POSITION)
        self.assertEqual(row['asset'], 'tok-1')
        self.assertEqual(row['size'], 12.5)
        self.assertEqual(row['avgPrice'], 0.4)
        self.assertEqual(row['curPrice'], 0.6)
        self.assertEqual(row['currentValue'], 7.5)
        self.assertEqual(row['cashPnl'], 2.5)
        self.assertEqual(row['conditionId'], '0xcond1')
        self.assertEqual(row['negativeRisk'], True)
        self.assertEqual(row['oppositeAsset'], 'tok-2')
        self.assertNotIn('token_id', row)
        self.assertNotIn('current_size', row)

    def test_trade_and_activity_rows_map_token_id_to_asset(self):
        for endpoint in ('trades', 'activity'):
            row = D.to_v1(endpoint, {'token_id': 'tok-1', 'size': 3.0, 'usdc_size': 1.5, 'transaction_hash': '0xtx'})
            self.assertEqual(row['asset'], 'tok-1')
            self.assertEqual(row['size'], 3.0)
            self.assertEqual(row['usdcSize'], 1.5)
            self.assertEqual(row['transactionHash'], '0xtx')

    def test_a_row_that_is_not_an_object_is_an_error(self):
        with self.assertRaises(ValueError):
            D.to_v1('trades', None)
        with self.assertRaises(ValueError):
            D.parse_page('trades', envelope([7]))

    def test_the_rename_tables_match_the_rust_adapter(self):
        src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'hot', 'src', 'dataapi.rs')).read()
        body = src[src.index('fn renames('):src.index('/// `proxy_wallet` -> `proxyWallet`.')]
        rust_pairs = set(re.findall(r'\("([a-z_]+)",\s*"([A-Za-z]+)"\)', body))
        python_pairs = {(k, v) for table in D.RENAMES.values() for k, v in table.items()}
        self.assertEqual(rust_pairs, python_pairs)


class EnvelopeTests(unittest.TestCase):

    def test_only_a_well_formed_envelope_parses(self):
        for bad in ([], {}, {'data': {}}, {'data': []}, {'data': [], 'pagination': {'has_more': False}},
                    {'data': [], 'pagination': {'next_cursor': 5}},
                    {'data': [], 'pagination': {'next_cursor': None, 'has_more': True}}):
            with self.assertRaises(ValueError, msg=repr(bad)):
                D.parse_page('trades', bad)
        self.assertEqual(D.parse_page('trades', envelope([])), ([], None))
        rows, cursor = D.parse_page('trades', envelope([{'token_id': 'a'}], 'c1'))
        self.assertEqual((rows, cursor), ([{'asset': 'a'}], 'c1'))
        self.assertEqual(D.parse_page('trades', {'data': [], 'pagination': {'next_cursor': ''}})[1], None)

    def test_urls_are_v2_and_cursor_only(self):
        self.assertEqual(D.page_url('https://x', 'positions', 'user=0xabc', 500),
                         'https://x/v2/positions?user=0xabc&limit=500')
        self.assertEqual(D.page_url('https://x', 'activity', 'user=u&type=REDEEM', 200, 'a+b/c=='),
                         'https://x/v2/activity?user=u&type=REDEEM&limit=200&cursor=a%2Bb%2Fc%3D%3D')
        self.assertNotIn('offset', D.page_url('https://x', 'trades', 'user=u', 5, 'c'))
        self.assertTrue(D.page_url('https://x', 'trades', 'user=u', 5000).endswith('limit=1000'))

    def test_the_size_threshold_never_drops_a_row_it_cannot_read(self):
        rows = [{'asset': 'a', 'size': 0.00005}, {'asset': 'b', 'size': 0.0001}, {'asset': 'c', 'size': '5'},
                {'asset': 'd', 'size': 'bad'}, {'asset': 'e'}]
        kept = [r['asset'] for r in D.keep_size_at_least(rows, 0.0001)]
        self.assertEqual(kept, ['b', 'c', 'd', 'e'])


class WalkTests(unittest.TestCase):

    def run_walk(self, script, max_pages=10):
        calls = []

        def fetch(url):
            calls.append(url)
            item = script.pop(0)
            if isinstance(item, Exception):
                raise item
            return item
        result = D.walk(fetch, 'https://x', 'trades', 'user=u', 2, max_pages)
        return result, calls

    def test_it_follows_cursors_and_is_exhausted_only_on_a_null_cursor(self):
        (rows, exhausted, error), calls = self.run_walk([
            envelope([{'token_id': 'a'}, {'token_id': 'b'}], 'c1'),
            envelope([{'token_id': 'c'}], None),
        ])
        self.assertEqual([r['asset'] for r in rows], ['a', 'b', 'c'])
        self.assertTrue(exhausted)
        self.assertIsNone(error)
        self.assertEqual(calls, ['https://x/v2/trades?user=u&limit=2', 'https://x/v2/trades?user=u&limit=2&cursor=c1'])

    def test_a_short_page_with_a_cursor_is_not_the_end(self):
        (rows, exhausted, error), _ = self.run_walk([envelope([{'token_id': 'a'}], 'c1'), envelope([], None)])
        self.assertTrue(exhausted)
        self.assertEqual(len(rows), 1)

    def test_the_page_cap_with_a_cursor_left_is_not_exhausted(self):
        (rows, exhausted, error), calls = self.run_walk(
            [envelope([{'token_id': 'a'}], 'c1'), envelope([{'token_id': 'b'}], 'c2')], max_pages=2)
        self.assertFalse(exhausted)
        self.assertIsNone(error)
        self.assertEqual(len(calls), 2)

    def test_a_failure_keeps_earlier_pages_and_names_the_page(self):
        (rows, exhausted, error), _ = self.run_walk([envelope([{'token_id': 'a'}], 'c1'), OSError('boom')])
        self.assertFalse(exhausted)
        self.assertEqual(len(rows), 1)
        self.assertEqual(error, 'page 2 failed: boom')

    def test_a_v1_style_bare_array_is_a_failure_not_an_empty_complete_read(self):
        (rows, exhausted, error), _ = self.run_walk([[]])
        self.assertFalse(exhausted)
        self.assertIn('page 1 failed', error)

    def test_a_cursor_that_does_not_advance_is_a_failure(self):
        (rows, exhausted, error), _ = self.run_walk([envelope([{'token_id': 'a'}], 'c1'), envelope([{'token_id': 'b'}], 'c1')])
        self.assertFalse(exhausted)
        self.assertIn('cursor did not advance', error)


class GuardianTests(unittest.TestCase):
    """The two guardian call sites, driven through a fake http_json."""

    @classmethod
    def setUpClass(cls):
        import guardian
        cls.G = guardian

    def with_http(self, responses):
        urls = []
        original = self.G.http_json

        def fake(url, headers=None, timeout=20):
            urls.append(url)
            item = responses.pop(0)
            if isinstance(item, Exception):
                raise item
            return item
        self.G.http_json = fake
        self.addCleanup(setattr, self.G, 'http_json', original)
        return urls

    def test_positions_are_walked_by_cursor_and_keyed_by_asset(self):
        urls = self.with_http([
            envelope([dict(POSITION, token_id='t1')], 'c1'),
            envelope([dict(POSITION, token_id='t2')], None),
        ])
        chain, complete, why = self.G.fetch_all_positions('0xuser', page=1, max_pages=5)
        self.assertEqual((complete, why), (True, 'complete'))
        self.assertEqual(sorted(chain), ['t1', 't2'])
        self.assertEqual(chain['t1']['size'], 12.5)
        self.assertEqual(chain['t1']['avgPrice'], 0.4)
        self.assertEqual(urls[0], 'https://data-api.polymarket.com/v2/positions?user=0xuser&limit=1')
        self.assertTrue(urls[1].endswith('&cursor=c1'))
        self.assertFalse(any('offset' in u for u in urls))

    def test_positions_are_not_complete_when_a_cursor_is_left_at_the_budget(self):
        self.with_http([envelope([dict(POSITION, token_id='t1')], 'c1')])
        chain, complete, why = self.G.fetch_all_positions('0xuser', page=1, max_pages=1)
        self.assertFalse(complete)
        self.assertIn('truncated', why)

    def test_a_failed_positions_page_is_never_complete(self):
        self.with_http([envelope([dict(POSITION, token_id='t1')], 'c1'), OSError('503')])
        chain, complete, why = self.G.fetch_all_positions('0xuser', page=1, max_pages=5)
        self.assertFalse(complete)
        self.assertEqual(why, 'page 2 failed: 503')
        self.assertIn('t1', chain)

    def test_a_v1_shaped_positions_answer_is_not_read_as_an_empty_portfolio(self):
        self.with_http([[]])
        chain, complete, why = self.G.fetch_all_positions('0xuser')
        self.assertFalse(complete)
        self.assertEqual(chain, {})

    def test_foreign_fetch_returns_trade_rows_with_v1_keys(self):
        urls = self.with_http([envelope([{'token_id': 'a', 'timestamp': 1700000000}], None)])
        rows = self.G._foreign_fetch('0xfunder')
        self.assertEqual(rows, [{'asset': 'a', 'timestamp': 1700000000}])
        self.assertEqual(urls[0], 'https://data-api.polymarket.com/v2/trades?user=0xfunder&limit=%d' % self.G.FOREIGN_PAGE_LIMIT)

    def test_foreign_fetch_refuses_to_judge_a_short_page_with_more_pending(self):
        self.with_http([envelope([{'token_id': 'a', 'timestamp': 1700000000}], 'c1')])
        with self.assertRaises(ValueError):
            self.G._foreign_fetch('0xfunder')


if __name__ == '__main__':
    unittest.main()
