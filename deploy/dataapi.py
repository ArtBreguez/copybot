"""Polymarket Data API v2 adapter for the Python observers.

This is the Python counterpart of hot/src/dataapi.rs and must stay in step with it
(test_dataapi.py compares the two rename tables). Data API v1 was shut down on 2026-11-02 and
answers 410. v2 wraps rows in {"data": [...], "pagination": {"next_cursor": ...}}, pages by
cursor only (an `offset` parameter is rejected with 400), and uses snake_case field names.

The observers read rows by their v1 names (`asset`, `size`, `avgPrice`, ...). to_v1() re-keys a
v2 row so they are untouched. Fields are only renamed, never recomputed; a v1 field with no v2
counterpart is simply absent, which every reader already treats as "skip" or "fail closed".

Unknown query parameters are silently ignored by the API, so a misspelled filter returns
unfiltered data with a 200. `size_threshold` has no effect on v2 and is applied client-side.
"""

BASE = 'https://data-api.polymarket.com'
MAX_LIMIT = 1000

# v2 key -> v1 key, for keys whose v1 name is not the camelCase of the v2 name.
RENAMES = {
    'activity': {'token_id': 'asset'},
    'trades': {'token_id': 'asset'},
    'positions': {
        'token_id': 'asset',
        'current_size': 'size',
        'current_price': 'curPrice',
        # v2 unrealized_pnl == current_value - entry_cost_usdc, how v1 computed cashPnl.
        'unrealized_pnl': 'cashPnl',
        'opposite_token_id': 'oppositeAsset',
    },
}


def camel(key):
    head, *rest = key.split('_')
    return head + ''.join(part[:1].upper() + part[1:] for part in rest)


def to_v1(endpoint, row):
    """Re-key one v2 row into the v1 shape. Explicit renames win over generic camelCase."""
    if not isinstance(row, dict):
        raise ValueError('row is not an object')
    renames = RENAMES[endpoint]
    out = {camel(k): v for k, v in row.items() if k not in renames}
    for src, dst in renames.items():
        if src in row:
            out[dst] = row[src]
    return out


def parse_page(endpoint, body):
    """Parse a v2 envelope into (rows in v1 shape, next_cursor or None).

    Anything that is not exactly an envelope raises ValueError: a bare array, a missing `data`,
    or a missing `pagination` block must never be read as "empty and complete", because
    completeness decides whether destructive reconciliation may run.
    """
    if not isinstance(body, dict):
        raise ValueError('not a v2 envelope (expected an object with `data`)')
    data = body.get('data')
    if not isinstance(data, list):
        raise ValueError('v2 envelope has no `data` array')
    pagination = body.get('pagination')
    if not isinstance(pagination, dict):
        raise ValueError('v2 envelope has no `pagination` block')
    if 'next_cursor' not in pagination:
        raise ValueError('pagination.next_cursor is missing')
    cursor = pagination['next_cursor']
    if cursor is not None and not isinstance(cursor, str):
        raise ValueError('pagination.next_cursor is not a string')
    if not cursor:
        cursor = None
        if pagination.get('has_more') is True:
            raise ValueError('pagination says has_more but gives no next_cursor')
    return [to_v1(endpoint, row) for row in data], cursor


def page_url(base, endpoint, query, limit, cursor=None):
    """{base}/v2/{endpoint}?{query}&limit={limit}[&cursor=...]; `query` carries the filters."""
    from urllib.parse import quote
    limit = max(1, min(int(limit), MAX_LIMIT))
    url = '%s/v2/%s?%slimit=%d' % (base, endpoint, query + '&' if query else '', limit)
    if cursor:
        url += '&cursor=' + quote(cursor, safe='')
    return url


def keep_size_at_least(rows, threshold):
    """v1's sizeThreshold, applied client-side. Rows with no readable size are kept."""
    kept = []
    for row in rows:
        try:
            size = float(row['size'])
        except (KeyError, TypeError, ValueError):
            kept.append(row)
            continue
        if size != size or size >= threshold:
            kept.append(row)
    return kept


def walk(fetch_json, base, endpoint, query, limit, max_pages):
    """Walk a feed by cursor. Returns (rows, exhausted, error).

    `exhausted` is True only when the last page arrived with no next_cursor. `error` is None or
    'page N failed: ...'; rows from pages that did arrive are always returned.
    """
    rows, cursor, seen = [], None, set()
    for index in range(max_pages):
        url = page_url(base, endpoint, query, limit, cursor)
        try:
            batch, cursor = parse_page(endpoint, fetch_json(url))
        except Exception as e:
            return (rows, False, 'page %d failed: %s' % (index + 1, e))
        rows.extend(batch)
        if cursor is None:
            return (rows, True, None)
        if cursor in seen:
            return (rows, False, 'page %d failed: cursor did not advance' % (index + 2))
        seen.add(cursor)
    return (rows, False, None)
