//! Polymarket Data API v2 adapter.
//!
//! Data API v1 was shut down on 2026-11-02 and now answers 410. v2 differs in three ways that
//! matter to the engine, and this module is the only place that knows about them:
//!
//! * every response is an envelope, `{"data": [...], "pagination": {"next_cursor": ...}}`,
//!   not a bare array;
//! * paging is cursor-only (`&cursor=`); `offset` is rejected with HTTP 400;
//! * fields are snake_case, and a few were renamed (`token_id` for `asset`, `current_size`
//!   for `size`, ...).
//!
//! The rest of the engine reads rows through `serde_json::Value` accessors keyed by the v1
//! names (`asset`, `size`, `conditionId`, ...). [`to_v1`] re-keys a v2 row so those readers are
//! untouched. Fields are only ever renamed, never recomputed. A v1 field with no v2
//! counterpart is simply absent from the converted row, and every reader already treats an
//! absent field as "skip this row" or "fail closed".
//!
//! Server-side filters are validated by the API only where they exist: unknown query
//! parameters are silently ignored, so a misspelled filter returns unfiltered data with a 200
//! (`includeArchived=true` is such a misspelling: it is v1's name, and v2 ignores it).
//! `size_threshold` has no v2 counterpart, so the size threshold is applied here, after the
//! fetch, by [`keep_size_at_least`]. v1's `includeArchived=true` does have one:
//! `include_archived=true` on `/v2/positions` adds positions on archived markets (default
//! false; accepted with `OPEN` and `REDEEMABLE`, rejected with `CLOSED`). It only changes the
//! result for a wallet that holds such positions, so an identical first page on another wallet
//! proves nothing. [`positions_query`] is the one place that spells it.

use serde_json::{Map, Value};
use std::collections::HashSet;
use std::future::Future;

pub const BASE: &str = "https://data-api.polymarket.com";
/// The API rejects `limit` above this.
pub const MAX_LIMIT: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Activity,
    Trades,
    Positions,
}

impl Endpoint {
    fn path(self) -> &'static str {
        match self {
            Endpoint::Activity => "activity",
            Endpoint::Trades => "trades",
            Endpoint::Positions => "positions",
        }
    }
    /// v2 key -> v1 key, for the keys whose v1 name is not the camelCase of the v2 name.
    fn renames(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Endpoint::Activity | Endpoint::Trades => &[("token_id", "asset")],
            Endpoint::Positions => &[
                ("token_id", "asset"),
                ("current_size", "size"),
                ("current_price", "curPrice"),
                // v2 unrealized_pnl == current_value - entry_cost_usdc, which is how v1
                // computed cashPnl for a held position (checked on live rows).
                ("unrealized_pnl", "cashPnl"),
                ("opposite_token_id", "oppositeAsset"),
            ],
        }
    }
}

/// `proxy_wallet` -> `proxyWallet`.
fn camel(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for ch in key.chars() {
        if ch == '_' {
            upper = true;
        } else if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Re-key one v2 row into the v1 shape the engine reads. Explicit renames win over the
/// generic snake_case -> camelCase conversion applied to every other key.
pub fn to_v1(endpoint: Endpoint, row: &Value) -> Result<Value, String> {
    let obj = row.as_object().ok_or_else(|| "row is not an object".to_string())?;
    let renames = endpoint.renames();
    let mut out = Map::with_capacity(obj.len());
    for (key, value) in obj {
        if !renames.iter().any(|(from, _)| from == key) {
            out.insert(camel(key), value.clone());
        }
    }
    for (from, to) in renames {
        if let Some(value) = obj.get(*from) {
            out.insert((*to).to_string(), value.clone());
        }
    }
    Ok(Value::Object(out))
}

/// One page of a v2 feed, rows already converted to the v1 shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub rows: Vec<Value>,
    /// `None` only when the server said there is nothing further.
    pub next_cursor: Option<String>,
}

/// Parse a v2 envelope. Anything that is not exactly an envelope is an error: a v1-style bare
/// array, a missing `data`, or a missing `pagination` block must never be read as "empty and
/// complete", because completeness decides whether destructive reconciliation may run.
pub fn parse_page(endpoint: Endpoint, body: &Value) -> Result<Page, String> {
    let obj = body
        .as_object()
        .ok_or_else(|| "not a v2 envelope (expected an object with `data`)".to_string())?;
    let data = obj
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "v2 envelope has no `data` array".to_string())?;
    let pagination = obj
        .get("pagination")
        .and_then(Value::as_object)
        .ok_or_else(|| "v2 envelope has no `pagination` block".to_string())?;
    let next_cursor = match pagination.get("next_cursor") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::String(_)) | Some(Value::Null) => None,
        _ => return Err("pagination.next_cursor is missing or not a string".into()),
    };
    if next_cursor.is_none() && pagination.get("has_more") == Some(&Value::Bool(true)) {
        return Err("pagination says has_more but gives no next_cursor".into());
    }
    let rows = data
        .iter()
        .map(|row| to_v1(endpoint, row))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Page { rows, next_cursor })
}

fn encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// `{base}/v2/{endpoint}?{query}&limit={limit}[&cursor=...]`. `query` carries the filters
/// (`user=0x..`, `type=REDEEM`, ...) and must not contain `limit` or `cursor`.
pub fn page_url(
    base: &str,
    endpoint: Endpoint,
    query: &str,
    limit: usize,
    cursor: Option<&str>,
) -> String {
    let limit = limit.clamp(1, MAX_LIMIT);
    let mut url = format!("{base}/v2/{}?", endpoint.path());
    if !query.is_empty() {
        url.push_str(query);
        url.push('&');
    }
    url.push_str(&format!("limit={limit}"));
    if let Some(cursor) = cursor {
        url.push_str("&cursor=");
        url.push_str(&encode_component(cursor));
    }
    url
}

/// `user=..` for a positions request. `redeemable_only` maps v1's `redeemable=true` onto v2's
/// `status=REDEEMABLE`; without it v2 returns its default `OPEN` set, which already includes
/// redeemable rows.
///
/// `include_archived` maps v1's `includeArchived=true` onto v2's `include_archived=true`
/// ("also include positions on archived markets", default false). It is only ever combined
/// with `OPEN` (the default) or `REDEEMABLE`; the API rejects it together with
/// `status=CLOSED`, and this function can not produce `CLOSED`.
pub fn positions_query(user: &str, redeemable_only: bool, include_archived: bool) -> String {
    let mut query = format!("user={user}");
    if redeemable_only {
        query.push_str("&status=REDEEMABLE");
    }
    if include_archived {
        query.push_str("&include_archived=true");
    }
    query
}

/// Client-side floor on a row's size. v2 has no `size_threshold`, but it applies its own
/// dust floor server-side: the spec says `filter_amount` "defaults to the 0.1 dust floor" and
/// documents no way to go below it. So a threshold under 0.1 shares filters nothing here (this
/// function can only drop rows the server already returned), and a holding under 0.1 shares
/// is most likely invisible to every positions read, including the zero-confirmation behind a
/// redemption booking (`Positions::confirms_zero`). Less than $0.10 per token is at stake. The
/// only hard guarantee is an on-chain balance check, which this adapter does not make.
///
/// A row whose size is absent or not parseable is kept: the readers fail closed on such rows,
/// and this filter must not decide.
pub fn keep_size_at_least(rows: &mut Vec<Value>, threshold: f64) {
    rows.retain(|row| {
        let size = row["size"]
            .as_f64()
            .or_else(|| row["size"].as_str().and_then(|s| s.parse().ok()));
        match size {
            Some(size) if size.is_finite() => size >= threshold,
            _ => true,
        }
    });
}

/// How to walk one feed.
#[derive(Debug, Clone)]
pub struct Plan {
    pub endpoint: Endpoint,
    pub query: String,
    pub limit: usize,
    pub max_pages: usize,
    /// Extra attempts per page after a failure.
    pub retries: usize,
}

/// The outcome of a cursor walk. Rows from pages that did arrive are always kept.
#[derive(Debug, Clone, Default)]
pub struct Walk {
    pub rows: Vec<Value>,
    pub page_lens: Vec<usize>,
    /// Zero-based index of the page that failed, and why.
    pub failed: Option<(usize, String)>,
    /// True only when the last page arrived with no `next_cursor`: the feed is fully read.
    pub exhausted: bool,
}

/// Fetch one URL and parse it as a v2 page.
pub async fn fetch_page(
    http: &reqwest::Client,
    endpoint: Endpoint,
    url: &str,
) -> Result<Page, String> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("transport: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("http {}", response.status().as_u16()));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|e| format!("decode: {e}"))?;
    parse_page(endpoint, &body)
}

/// Walk a feed by cursor, up to `plan.max_pages`.
pub async fn walk(http: &reqwest::Client, base: &str, plan: &Plan) -> Walk {
    let endpoint = plan.endpoint;
    walk_with(base, plan, |url| async move { fetch_page(http, endpoint, &url).await }).await
}

/// [`walk`] with the page fetcher supplied by the caller, so the paging rules can be tested
/// without a network.
pub async fn walk_with<F, Fut>(base: &str, plan: &Plan, mut fetch: F) -> Walk
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<Page, String>>,
{
    let mut out = Walk::default();
    let mut cursor: Option<String> = None;
    let mut seen: HashSet<String> = HashSet::new();
    for page in 0..plan.max_pages {
        let url = page_url(base, plan.endpoint, &plan.query, plan.limit, cursor.as_deref());
        let mut got = fetch(url.clone()).await;
        for _ in 0..plan.retries {
            if got.is_ok() {
                break;
            }
            got = fetch(url.clone()).await;
        }
        let batch = match got {
            Ok(batch) => batch,
            Err(why) => {
                out.failed = Some((page, why));
                return out;
            }
        };
        out.page_lens.push(batch.rows.len());
        out.rows.extend(batch.rows);
        match batch.next_cursor {
            None => {
                out.exhausted = true;
                return out;
            }
            Some(next) => {
                // A cursor we have already followed would loop until the page cap and
                // hand back duplicates; refuse it instead.
                if !seen.insert(next.clone()) {
                    out.failed = Some((page + 1, "cursor did not advance".into()));
                    return out;
                }
                cursor = Some(next);
            }
        }
    }
    out
}

/// One page of a wallet's positions in the v1 shape, with the size threshold applied.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionsPage {
    pub rows: Vec<Value>,
    /// True only when the server had nothing further after this page. A page that is not
    /// exhausted is a prefix of the portfolio: a token absent from it may still be held, so
    /// it can not be read as "not held" or "the wallet is flat in it".
    pub exhausted: bool,
}

/// The single-page plan behind [`positions_page`]: `limit=500`, one request, no retry.
pub fn positions_page_plan(user: &str, redeemable_only: bool, include_archived: bool) -> Plan {
    Plan {
        endpoint: Endpoint::Positions,
        query: positions_query(user, redeemable_only, include_archived),
        limit: 500,
        max_pages: 1,
        retries: 0,
    }
}

/// Turn the walk of a [`positions_page_plan`] into a page: a failure is an error, never an
/// empty page, and `exhausted` is carried through.
pub fn positions_page_from_walk(walked: Walk, size_threshold: &str) -> Result<PositionsPage, String> {
    if let Some((_, why)) = walked.failed {
        return Err(why);
    }
    let mut rows = walked.rows;
    keep_size_at_least(&mut rows, size_threshold.parse().unwrap_or(0.0));
    Ok(PositionsPage { rows, exhausted: walked.exhausted })
}

/// One page of a wallet's positions in the v1 shape, with the size threshold applied.
/// Callers that used to read a single v1 page (`limit=500`) keep exactly that scope; the
/// caller decides what to do when the page is not `exhausted`.
pub async fn positions_page(
    http: &reqwest::Client,
    base: &str,
    user: &str,
    size_threshold: &str,
    redeemable_only: bool,
    include_archived: bool,
) -> Result<PositionsPage, String> {
    let plan = positions_page_plan(user, redeemable_only, include_archived);
    positions_page_from_walk(walk(http, base, &plan).await, size_threshold)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use serde_json::json;
    use std::cell::RefCell;

    fn envelope(rows: Vec<Value>, next: Option<&str>) -> Value {
        json!({
            "data": rows,
            "pagination": { "limit": 500, "offset": 0, "has_more": next.is_some(), "next_cursor": next }
        })
    }

    fn position_row() -> Value {
        json!({
            "proxy_wallet": "0xwallet",
            "token_id": "tok-1",
            "condition_id": "0xcond1",
            "current_size": 12.5,
            "avg_price": 0.4,
            "current_price": 0.6,
            "current_value": 7.5,
            "unrealized_pnl": 2.5,
            "percent_pnl": 50.0,
            "realized_pnl": 0.0,
            "redeemable": false,
            "negative_risk": true,
            "end_date": "2026-12-01",
            "title": "T",
            "outcome": "Yes",
            "outcome_index": 0,
            "opposite_token_id": "tok-2"
        })
    }

    #[test]
    fn a_position_row_is_rekeyed_to_the_names_the_engine_reads() {
        let row = to_v1(Endpoint::Positions, &position_row()).unwrap();
        assert_eq!(row["asset"], "tok-1");
        assert_eq!(row["conditionId"], "0xcond1");
        assert_eq!(row["size"], 12.5);
        assert_eq!(row["avgPrice"], 0.4);
        assert_eq!(row["curPrice"], 0.6);
        assert_eq!(row["currentValue"], 7.5);
        assert_eq!(row["cashPnl"], 2.5);
        assert_eq!(row["percentPnl"], 50.0);
        assert_eq!(row["negativeRisk"], true);
        assert_eq!(row["endDate"], "2026-12-01");
        assert_eq!(row["redeemable"], false);
        assert_eq!(row["oppositeAsset"], "tok-2");
        assert_eq!(row["title"], "T");
        assert_eq!(row["outcome"], "Yes");
        assert_eq!(row["outcomeIndex"], 0);
        assert!(row.get("token_id").is_none(), "renamed keys must not linger");
        assert!(row.get("current_size").is_none());
    }

    #[test]
    fn activity_and_trade_rows_are_rekeyed() {
        let activity = json!({
            "proxy_wallet": "0xwallet", "timestamp": 1700000000, "condition_id": "0xcond1",
            "type": "REDEEM", "size": 10.0, "usdc_size": 10.0, "transaction_hash": "0xtx1",
            "price": 0.0, "token_id": "tok-1", "side": "", "outcome_index": 1,
            "title": "T", "event_slug": "ev"
        });
        let row = to_v1(Endpoint::Activity, &activity).unwrap();
        assert_eq!(row["asset"], "tok-1");
        assert_eq!(row["conditionId"], "0xcond1");
        assert_eq!(row["transactionHash"], "0xtx1");
        assert_eq!(row["usdcSize"], 10.0);
        assert_eq!(row["outcomeIndex"], 1);
        assert_eq!(row["eventSlug"], "ev");
        assert_eq!(row["size"], 10.0, "activity size is not renamed");
        let trade = json!({ "side": "BUY", "token_id": "tok-1", "size": 3.0, "price": 0.5, "timestamp": 5 });
        let row = to_v1(Endpoint::Trades, &trade).unwrap();
        assert_eq!(row["asset"], "tok-1");
        assert_eq!(row["side"], "BUY");
        assert_eq!(row["price"], 0.5);
    }

    #[test]
    fn a_non_object_row_is_an_error_not_a_skipped_row() {
        assert!(to_v1(Endpoint::Trades, &json!(null)).is_err());
        assert!(parse_page(Endpoint::Trades, &envelope(vec![json!(7)], None)).is_err());
    }

    #[test]
    fn converted_rows_feed_the_existing_readers_unchanged() {
        // Redemptions: the serde struct still wants outcomeIndex and usdcSize.
        let redeem = json!({
            "type": "REDEEM", "timestamp": 1700000000, "condition_id": "0xcond1",
            "size": 10.0, "usdc_size": 10.0, "transaction_hash": "0xtx1",
            "token_id": "tok-1", "outcome_index": 0
        });
        let page = parse_page(Endpoint::Activity, &envelope(vec![redeem], None)).unwrap();
        let got = crate::settlement::parse_redemptions(&Value::Array(page.rows));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].tx, "0xtx1");
        assert_eq!(got[0].condition_id, "0xcond1");
        assert_eq!(got[0].asset, "tok-1");
        assert_eq!(got[0].outcome_index, 0);
        assert!((got[0].usdc - 10.0).abs() < 1e-9);
        // Positions: held-balance lookups and the zero-confirmation both key on asset/size.
        let page = parse_page(Endpoint::Positions, &envelope(vec![position_row()], None)).unwrap();
        let snap = crate::positions::Positions {
            rows: page.rows,
            completeness: crate::positions::Completeness::Complete,
            as_of: 10,
        };
        assert!((snap.by_asset()["tok-1"] - 12.5).abs() < 1e-9);
        assert!(!snap.confirms_zero("tok-1", 0), "a held token is never confirmed zero");
        assert!(snap.confirms_zero("tok-other", 0));
    }

    #[test]
    fn only_a_well_formed_envelope_parses() {
        assert!(parse_page(Endpoint::Trades, &json!([])).is_err(), "a v1 bare array is refused");
        assert!(parse_page(Endpoint::Trades, &json!({})).is_err());
        assert!(parse_page(Endpoint::Trades, &json!({ "data": {} })).is_err());
        assert!(
            parse_page(Endpoint::Trades, &json!({ "data": [] })).is_err(),
            "no pagination block means completeness is unknown"
        );
        assert!(parse_page(
            Endpoint::Trades,
            &json!({ "data": [], "pagination": { "has_more": false } })
        )
        .is_err());
        assert!(parse_page(
            Endpoint::Trades,
            &json!({ "data": [], "pagination": { "next_cursor": 5 } })
        )
        .is_err());
        assert!(
            parse_page(
                Endpoint::Trades,
                &json!({ "data": [], "pagination": { "next_cursor": null, "has_more": true } })
            )
            .is_err(),
            "has_more without a cursor cannot be read as complete"
        );
        let last = parse_page(Endpoint::Trades, &envelope(vec![], None)).unwrap();
        assert_eq!(last, Page { rows: vec![], next_cursor: None });
        let mid = parse_page(Endpoint::Trades, &envelope(vec![json!({})], Some("c1"))).unwrap();
        assert_eq!(mid.next_cursor.as_deref(), Some("c1"));
        let empty_cursor = json!({ "data": [], "pagination": { "next_cursor": "" } });
        assert_eq!(parse_page(Endpoint::Trades, &empty_cursor).unwrap().next_cursor, None);
    }

    #[test]
    fn urls_are_v2_cursor_only_and_never_carry_an_offset() {
        let first = page_url("https://x", Endpoint::Positions, "user=0xabc", 500, None);
        assert_eq!(first, "https://x/v2/positions?user=0xabc&limit=500");
        let next = page_url("https://x", Endpoint::Activity, "user=0xabc&type=REDEEM", 200, Some("a+b/c=="));
        assert_eq!(
            next,
            "https://x/v2/activity?user=0xabc&type=REDEEM&limit=200&cursor=a%2Bb%2Fc%3D%3D"
        );
        assert!(!first.contains("offset") && !next.contains("offset"));
        assert!(page_url("https://x", Endpoint::Trades, "user=u", 5000, None).ends_with("limit=1000"));
    }

    #[test]
    fn positions_query_spells_the_v2_filters_and_never_the_v1_names() {
        assert_eq!(positions_query("0xabc", false, false), "user=0xabc");
        assert_eq!(positions_query("0xabc", true, false), "user=0xabc&status=REDEEMABLE");
        assert_eq!(
            positions_query("0xabc", false, true),
            "user=0xabc&include_archived=true"
        );
        assert_eq!(
            positions_query("0xabc", true, true),
            "user=0xabc&status=REDEEMABLE&include_archived=true"
        );
        for redeemable in [false, true] {
            for archived in [false, true] {
                let q = positions_query("0xabc", redeemable, archived);
                // v2 silently ignores unknown parameters, so a v1 spelling would be a no-op.
                assert!(!q.contains("includeArchived") && !q.contains("sizeThreshold"), "{q}");
                // include_archived is rejected by the API together with status=CLOSED.
                assert!(!q.contains("CLOSED"), "{q}");
                assert_eq!(q.contains("include_archived=true"), archived, "{q}");
            }
        }
    }

    #[test]
    fn a_positions_page_plan_is_one_request_of_500_with_the_archived_switch() {
        let plan = positions_page_plan("0xabc", false, true);
        assert_eq!(plan.endpoint, Endpoint::Positions);
        assert_eq!((plan.limit, plan.max_pages, plan.retries), (500, 1, 0));
        assert_eq!(
            page_url("https://x", plan.endpoint, &plan.query, plan.limit, None),
            "https://x/v2/positions?user=0xabc&include_archived=true&limit=500"
        );
        let plain = positions_page_plan("0xabc", false, false);
        assert_eq!(
            page_url("https://x", plain.endpoint, &plain.query, plain.limit, None),
            "https://x/v2/positions?user=0xabc&limit=500"
        );
    }

    fn walked(rows: Vec<Value>, exhausted: bool, failed: Option<(usize, String)>) -> Walk {
        Walk { page_lens: vec![rows.len()], rows, failed, exhausted }
    }

    #[test]
    fn a_positions_page_reports_whether_the_feed_was_read_to_its_end() {
        let rows = vec![json!({ "asset": "a", "size": 3.0 }), json!({ "asset": "b", "size": 0.00005 })];
        let full = positions_page_from_walk(walked(rows.clone(), true, None), "0.0001").unwrap();
        assert!(full.exhausted);
        assert_eq!(full.rows.len(), 1, "the size threshold is still applied");
        // A page with a cursor still pending is a prefix, and says so.
        let prefix = positions_page_from_walk(walked(rows, false, None), "0").unwrap();
        assert!(!prefix.exhausted);
        assert_eq!(prefix.rows.len(), 2);
        // A failed read is an error, never an empty page, even with rows from earlier pages.
        let failed = positions_page_from_walk(
            walked(vec![json!({ "asset": "a", "size": 1.0 })], false, Some((0, "http 503".into()))),
            "0",
        );
        assert_eq!(failed, Err("http 503".to_string()));
    }

    #[test]
    fn the_size_threshold_is_applied_here_and_never_drops_a_row_it_cannot_read() {
        let mut rows = vec![
            json!({ "asset": "a", "size": 0.00005 }),
            json!({ "asset": "b", "size": 0.0001 }),
            json!({ "asset": "c", "size": "5" }),
            json!({ "asset": "d", "size": "bad" }),
            json!({ "asset": "e" }),
            json!({ "asset": "f", "size": 0.0 }),
        ];
        keep_size_at_least(&mut rows, 0.0001);
        let kept: Vec<&str> = rows.iter().map(|r| r["asset"].as_str().unwrap()).collect();
        assert_eq!(kept, ["b", "c", "d", "e"]);
        let mut rows = vec![json!({ "asset": "f", "size": 0.0 })];
        keep_size_at_least(&mut rows, 0.0);
        assert_eq!(rows.len(), 1, "threshold 0 keeps everything readable");
    }

    fn plan(max_pages: usize, retries: usize) -> Plan {
        Plan {
            endpoint: Endpoint::Trades,
            query: "user=u".into(),
            limit: 2,
            max_pages,
            retries,
        }
    }

    fn rows(n: usize) -> Vec<Value> {
        (0..n).map(|i| json!({ "asset": format!("t{i}") })).collect()
    }

    /// A scripted server: each call pops the next result and records the URL it was asked for.
    fn scripted(
        script: Vec<Result<Page, String>>,
    ) -> (RefCell<Vec<String>>, RefCell<std::collections::VecDeque<Result<Page, String>>>) {
        (RefCell::new(Vec::new()), RefCell::new(script.into()))
    }

    fn run(p: &Plan, state: &(RefCell<Vec<String>>, RefCell<std::collections::VecDeque<Result<Page, String>>>)) -> Walk {
        walk_with("https://x", p, |url| {
            state.0.borrow_mut().push(url);
            let next = state.1.borrow_mut().pop_front().expect("walk asked for more pages than scripted");
            std::future::ready(next)
        })
        .now_or_never()
        .expect("scripted fetches complete immediately")
    }

    fn page(n: usize, next: Option<&str>) -> Result<Page, String> {
        Ok(Page { rows: rows(n), next_cursor: next.map(String::from) })
    }

    #[test]
    fn a_walk_follows_cursors_in_order_and_is_exhausted_only_on_a_null_cursor() {
        let state = scripted(vec![page(2, Some("c1")), page(2, Some("c2")), page(1, None)]);
        let walked = run(&plan(10, 0), &state);
        assert!(walked.exhausted && walked.failed.is_none());
        assert_eq!(walked.page_lens, [2, 2, 1]);
        assert_eq!(walked.rows.len(), 5);
        let urls = state.0.borrow();
        assert_eq!(urls[0], "https://x/v2/trades?user=u&limit=2");
        assert_eq!(urls[1], "https://x/v2/trades?user=u&limit=2&cursor=c1");
        assert_eq!(urls[2], "https://x/v2/trades?user=u&limit=2&cursor=c2");
    }

    #[test]
    fn a_short_page_with_a_cursor_is_not_the_end() {
        // v1 treated a short page as the last one; under v2 only the cursor says so.
        let state = scripted(vec![page(1, Some("c1")), page(0, None)]);
        let walked = run(&plan(10, 0), &state);
        assert!(walked.exhausted);
        assert_eq!(walked.page_lens, [1, 0]);
    }

    #[test]
    fn hitting_the_page_cap_with_a_cursor_left_is_not_exhausted() {
        let state = scripted(vec![page(2, Some("c1")), page(2, Some("c2"))]);
        let walked = run(&plan(2, 0), &state);
        assert!(!walked.exhausted, "cap reached with more data still pending");
        assert!(walked.failed.is_none());
        assert_eq!(walked.rows.len(), 4);
        assert_eq!(state.0.borrow().len(), 2, "the cap bounds the requests");
    }

    #[test]
    fn a_failure_keeps_earlier_pages_and_names_the_failed_page() {
        let state = scripted(vec![page(2, Some("c1")), Err("http 503".into())]);
        let walked = run(&plan(10, 0), &state);
        assert!(!walked.exhausted);
        assert_eq!(walked.failed, Some((1, "http 503".to_string())));
        assert_eq!(walked.rows.len(), 2);
    }

    #[test]
    fn a_page_is_retried_the_configured_number_of_times() {
        let state = scripted(vec![Err("timeout".into()), page(1, None)]);
        let walked = run(&plan(10, 1), &state);
        assert!(walked.exhausted && walked.failed.is_none());
        let urls = state.0.borrow();
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0], urls[1], "the retry asks for the same page");
        let state = scripted(vec![Err("a".into()), Err("b".into())]);
        let walked = run(&plan(10, 1), &state);
        assert_eq!(walked.failed, Some((0, "b".to_string())));
    }

    #[test]
    fn a_cursor_that_does_not_advance_is_a_failure_not_a_loop() {
        let state = scripted(vec![page(2, Some("c1")), page(2, Some("c1"))]);
        let walked = run(&plan(10, 0), &state);
        assert!(!walked.exhausted);
        assert_eq!(walked.failed.as_ref().map(|f| f.0), Some(2));
        assert_eq!(walked.rows.len(), 4);
    }
}
