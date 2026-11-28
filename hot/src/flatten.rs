use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Graceful,
    Hybrid,
    Panic,
}
impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "graceful" => Some(Mode::Graceful),
            "hybrid" => Some(Mode::Hybrid),
            "panic" => Some(Mode::Panic),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Graceful => "graceful",
            Mode::Hybrid => "hybrid",
            Mode::Panic => "panic",
        }
    }
}
#[derive(Debug, Clone, Deserialize)]
pub struct Intent {
    pub lane: String,
    pub mode: String,
    pub phrase: String,
    pub ts: i64,
    #[serde(default)]
    pub acknowledge_forfeit: bool,
}
pub const INTENT_TTL_SECS: i64 = 60;
pub fn gate(
    intent: &Intent,
    lane_name: &str,
    armed: bool,
    now: i64,
) -> Result<Mode, String> {
    let mode = Mode::parse(&intent.mode)
        .ok_or_else(|| format!("unknown flatten mode {:?}", intent.mode))?;
    if intent.lane != lane_name {
        return Err(format!("intent lane {:?} != {lane_name}", intent.lane));
    }
    let expected = format!("{} {}", mode.as_str(), lane_name);
    if intent.phrase != expected {
        return Err(format!("phrase must be {expected:?}, got {:?}", intent.phrase));
    }
    if now - intent.ts > INTENT_TTL_SECS {
        return Err(
            format!("intent is {}s old (max {INTENT_TTL_SECS})", now - intent.ts),
        );
    }
    if intent.ts > now + 5 {
        return Err("intent timestamp is in the future".into());
    }
    match mode {
        Mode::Panic if armed => {
            Err("panic requires the lane to be DISARMED first".into())
        }
        Mode::Hybrid if !intent.acknowledge_forfeit => {
            Err(
                "hybrid requires acknowledge_forfeit=true (it sells winners early)"
                    .into(),
            )
        }
        _ => Ok(mode),
    }
}
pub fn should_sell(mode: Mode, mark: f64, avg_cost: f64) -> bool {
    match mode {
        Mode::Panic => true,
        Mode::Hybrid => mark > avg_cost + 1e-9,
        Mode::Graceful => false,
    }
}
/// The price a panic or hybrid sale is offered at when the Data API marks a token at zero.
pub const ZERO_MARK_FLOOR: f64 = 0.02;
/// What the Data API reports for one token we hold: its mark and which exchange it trades on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quote {
    pub mark: f64,
    pub neg_risk: bool,
}
/// Our own wallet's positions, as a flatten needs them. A token only has a [`Quote`] when its
/// row is present and both `curPrice` and `negativeRisk` are readable. Everything else has none,
/// and is never given a guessed mark (`0.0`) or a guessed exchange (`neg_risk = false`): a
/// guessed exchange signs an order the venue rejects, and a guessed mark sells at a made-up
/// price.
#[derive(Debug, Clone, Default)]
pub struct OwnBook {
    quotes: HashMap<String, Quote>,
}
impl OwnBook {
    pub fn from_rows(rows: &[Value]) -> Self {
        let mut quotes = HashMap::new();
        for row in rows {
            let Some(token) = row["asset"].as_str().filter(|t| !t.is_empty()) else {
                continue;
            };
            let mark = row["curPrice"]
                .as_f64()
                .or_else(|| row["curPrice"].as_str().and_then(|x| x.parse().ok()));
            let (Some(mark), Some(neg_risk)) = (mark, row["negativeRisk"].as_bool()) else {
                continue;
            };
            if mark.is_finite() && mark >= 0.0 {
                quotes.entry(token.to_string()).or_insert(Quote { mark, neg_risk });
            }
        }
        Self { quotes }
    }
    pub fn quote(&self, token: &str) -> Option<Quote> {
        self.quotes.get(token).copied()
    }
}
/// One sale a flatten will sign.
#[derive(Debug, Clone, PartialEq)]
pub struct Sale {
    pub token: String,
    pub held: f64,
    pub price: f64,
    pub neg_risk: bool,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SalePlan {
    pub sales: Vec<Sale>,
    /// Held tokens with no [`Quote`]: not sold, and reported to the operator.
    pub unpriced: Vec<String>,
}
/// The sales a hybrid or panic flatten makes, in token order. A held token the read does not
/// quote is never signed (not even by `Panic`, not even at [`ZERO_MARK_FLOOR`]): it goes to
/// `unpriced`. [`ZERO_MARK_FLOOR`] applies only to a token the API itself marks at zero.
pub fn plan_sales(
    mode: Mode,
    held: &HashMap<String, f64>,
    book: &OwnBook,
    avg_cost: impl Fn(&str) -> f64,
) -> SalePlan {
    let mut tokens: Vec<(&String, &f64)> = held.iter().filter(|(_, sz)| **sz > 1e-9).collect();
    tokens.sort_by(|a, b| a.0.cmp(b.0));
    let mut plan = SalePlan::default();
    for (token, shares) in tokens {
        let Some(quote) = book.quote(token) else {
            plan.unpriced.push(token.clone());
            continue;
        };
        if !should_sell(mode, quote.mark, avg_cost(token)) {
            continue;
        }
        let price = if quote.mark > 0.0 { quote.mark } else { ZERO_MARK_FLOOR };
        plan.sales.push(Sale {
            token: token.clone(),
            held: *shares,
            price,
            neg_risk: quote.neg_risk,
        });
    }
    plan
}
/// What a flatten tick found when it began.
#[derive(Debug, Clone)]
pub enum Begin {
    /// Our positions could not be read. NOTHING was consumed: `done` is untouched and the lane
    /// was not retired, so the next tick sees the same intent again (until the gate's
    /// [`INTENT_TTL_SECS`] expires it, which is reported as a refusal).
    Deferred(String),
    /// The intent is consumed and the lane retired. The book is empty when the mode needs no
    /// read.
    Started(OwnBook),
}
/// Start a flatten that has passed [`gate`]. A mode that sells (`needs_positions`) reads our own
/// positions FIRST: only a successful read consumes the intent (`done`) and calls `retire`. A
/// failed read must not look like an empty portfolio, because after that the intent would be
/// spent: hybrid would sell nothing and finish, and panic would sign every token against the
/// wrong exchange.
pub async fn begin(
    done: &mut HashMap<String, i64>,
    intent: &Intent,
    needs_positions: bool,
    read: impl Future<Output = Result<Vec<Value>, String>>,
    retire: impl FnOnce(),
) -> Begin {
    let book = if needs_positions {
        match read.await {
            Ok(rows) => OwnBook::from_rows(&rows),
            Err(why) => return Begin::Deferred(why),
        }
    } else {
        OwnBook::default()
    };
    done.insert(intent.lane.clone(), intent.ts);
    retire();
    Begin::Started(book)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn intent(mode: &str, lane: &str, phrase: &str, ts: i64) -> Intent {
        Intent {
            lane: lane.into(),
            mode: mode.into(),
            phrase: phrase.into(),
            ts,
            acknowledge_forfeit: false,
        }
    }
    #[test]
    fn a_correct_panic_intent_on_a_disarmed_lane_passes() {
        let i = intent("panic", "example_lane_26", "panic example_lane_26", 1000);
        assert_eq!(gate(& i, "example_lane_26", false, 1010).unwrap(), Mode::Panic);
    }
    #[test]
    fn panic_on_an_ARMED_lane_is_refused() {
        let i = intent("panic", "example_lane_26", "panic example_lane_26", 1000);
        assert!(
            gate(& i, "example_lane_26", true, 1010).is_err(), "cannot panic while still buying"
        );
    }
    #[test]
    fn a_wrong_phrase_is_refused() {
        assert!(
            gate(& intent("panic", "example_lane_26", "panic", 1000), "example_lane_26", false, 1010).is_err()
        );
        assert!(
            gate(& intent("panic", "example_lane_26", "panic peyz", 1000), "example_lane_26", false, 1010)
            .is_err()
        );
        assert!(
            gate(& intent("panic", "example_lane_26", "PANIC example_lane_26", 1000), "example_lane_26", false, 1010)
            .is_err()
        );
    }
    #[test]
    fn a_stale_or_future_intent_is_refused() {
        assert!(
            gate(& intent("panic", "example_lane_26", "panic example_lane_26", 1000), "example_lane_26", false, 1000 + 61)
            .is_err()
        );
        assert!(
            gate(& intent("panic", "example_lane_26", "panic example_lane_26", 1000), "example_lane_26", false, 900)
            .is_err()
        );
    }
    #[test]
    fn hybrid_requires_the_forfeit_acknowledgement() {
        let mut i = intent("hybrid", "example_lane_26", "hybrid example_lane_26", 1000);
        assert!(gate(& i, "example_lane_26", false, 1010).is_err(), "no ack -> refused");
        i.acknowledge_forfeit = true;
        assert_eq!(gate(& i, "example_lane_26", false, 1010).unwrap(), Mode::Hybrid);
    }
    #[test]
    fn the_intent_lane_must_match_the_target() {
        let i = intent("panic", "peyz", "panic peyz", 1000);
        assert!(
            gate(& i, "example_lane_26", false, 1010).is_err(),
            "an intent for peyz cannot flatten example_lane_26"
        );
    }
    #[test]
    fn panic_sells_everything_hybrid_sells_only_winners_graceful_nothing() {
        assert!(should_sell(Mode::Panic, 0.10, 0.90));
        assert!(should_sell(Mode::Panic, 0.90, 0.10));
        assert!(should_sell(Mode::Hybrid, 0.90, 0.50), "a winner is sold");
        assert!(! should_sell(Mode::Hybrid, 0.40, 0.50), "a loser is left for graceful");
        assert!(
            ! should_sell(Mode::Hybrid, 0.50, 0.50), "a flat position is not a winner"
        );
        assert!(! should_sell(Mode::Graceful, 0.90, 0.10));
    }
    use futures_util::FutureExt;
    use serde_json::json;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    fn own_row(token: &str, mark: f64, neg_risk: bool) -> Value {
        json!({ "asset": token, "curPrice": mark, "negativeRisk": neg_risk })
    }
    fn held(entries: &[(&str, f64)]) -> HashMap<String, f64> {
        entries.iter().map(|(t, s)| (t.to_string(), *s)).collect()
    }
    #[test]
    fn a_failed_positions_read_defers_the_flatten_and_consumes_nothing() {
        let i = intent("panic", "lane_a", "panic lane_a", 1000);
        let mut done: HashMap<String, i64> = HashMap::new();
        let retired = Cell::new(0);
        let reads: RefCell<VecDeque<Result<Vec<Value>, String>>> = RefCell::new(
            VecDeque::from([
                Err("http 503".to_string()),
                Ok(vec![own_row("tok-a", 0.6, true)]),
            ]),
        );
        let tick = |done: &mut HashMap<String, i64>| {
            begin(
                done,
                &i,
                true,
                async { reads.borrow_mut().pop_front().expect("one read per tick") },
                || retired.set(retired.get() + 1),
            )
            .now_or_never()
            .expect("the fake read completes immediately")
        };
        // Tick 1: the read fails. Nothing is consumed and the lane is not retired.
        let first = tick(&mut done);
        assert!(matches!(first, Begin::Deferred(ref why) if why == "http 503"), "{first:?}");
        assert!(done.is_empty(), "a deferred flatten must not mark the intent as done");
        assert_eq!(retired.get(), 0, "a deferred flatten must not retire the lane");
        assert!(
            done.get(&i.lane).copied().unwrap_or(0) < i.ts,
            "the next tick's freshness check still finds this intent"
        );
        // Tick 2: the same intent is found again, the read succeeds, and only now is it spent.
        let Begin::Started(book) = tick(&mut done) else { panic!("second tick must start") };
        assert_eq!(done.get("lane_a"), Some(&1000));
        assert_eq!(retired.get(), 1);
        assert_eq!(book.quote("tok-a"), Some(Quote { mark: 0.6, neg_risk: true }));
        assert!(reads.borrow().is_empty(), "exactly two reads were made");
    }
    #[test]
    fn a_mode_that_sells_nothing_makes_no_read_but_still_starts() {
        let i = intent("graceful", "lane_a", "graceful lane_a", 1000);
        let mut done = HashMap::new();
        let retired = Cell::new(false);
        // `pending` never completes: the future is dropped unpolled, and `now_or_never`
        // would return None if `begin` had awaited it.
        let started = begin(
            &mut done,
            &i,
            false,
            std::future::pending::<Result<Vec<Value>, String>>(),
            || retired.set(true),
        )
        .now_or_never()
        .expect("no read was awaited");
        assert!(matches!(started, Begin::Started(_)));
        assert!(retired.get());
        assert_eq!(done.get("lane_a"), Some(&1000));
    }
    #[test]
    fn panic_never_signs_a_token_the_read_does_not_quote() {
        let book = OwnBook::from_rows(
            &[
                own_row("tok-a", 0.6, true),
                // Row present but the exchange flavour is not a boolean: still unknown.
                json!({ "asset": "tok-nolabel", "curPrice": 0.4 }),
            ],
        );
        let plan = plan_sales(
            Mode::Panic,
            &held(&[("tok-a", 10.0), ("tok-gone", 5.0), ("tok-nolabel", 3.0)]),
            &book,
            |_| 0.5,
        );
        assert_eq!(
            plan.sales,
            vec![Sale { token: "tok-a".into(), held: 10.0, price: 0.6, neg_risk: true }],
            "the quoted token is sold on the exchange its own row names"
        );
        assert_eq!(
            plan.unpriced, ["tok-gone", "tok-nolabel"],
            "unquoted tokens are reported, not sold at a guessed price or exchange"
        );
    }
    #[test]
    fn the_zero_mark_floor_is_only_for_a_token_the_api_itself_marks_at_zero() {
        let book = OwnBook::from_rows(&[own_row("tok-dead", 0.0, false)]);
        let plan = plan_sales(Mode::Panic, &held(&[("tok-dead", 4.0)]), &book, |_| 0.5);
        assert_eq!(
            plan.sales,
            vec![Sale { token: "tok-dead".into(), held: 4.0, price: ZERO_MARK_FLOOR, neg_risk: false }]
        );
        assert!(plan.unpriced.is_empty());
    }
    #[test]
    fn hybrid_sells_only_priced_winners_and_reports_what_it_could_not_price() {
        let book = OwnBook::from_rows(&[own_row("win", 0.9, false), own_row("lose", 0.3, false)]);
        let plan = plan_sales(
            Mode::Hybrid,
            &held(&[("win", 10.0), ("lose", 10.0), ("missing", 10.0), ("dust", 1e-12)]),
            &book,
            |_| 0.5,
        );
        let sold: Vec<&str> = plan.sales.iter().map(|s| s.token.as_str()).collect();
        assert_eq!(sold, ["win"], "a loser is left for graceful");
        assert_eq!(plan.unpriced, ["missing"], "dust is ignored, a missing token is reported");
    }
    #[test]
    fn the_own_book_trusts_only_rows_with_a_readable_mark_and_exchange() {
        let book = OwnBook::from_rows(
            &[
                json!({ "curPrice": 0.5, "negativeRisk": false }),
                json!({ "asset": "", "curPrice": 0.5, "negativeRisk": false }),
                json!({ "asset": "bad-mark", "curPrice": "bad", "negativeRisk": false }),
                json!({ "asset": "negative", "curPrice": -1.0, "negativeRisk": false }),
                json!({ "asset": "string-flag", "curPrice": 0.5, "negativeRisk": "true" }),
                json!({ "asset": "string-mark", "curPrice": "0.25", "negativeRisk": true }),
                own_row("dup", 0.1, true),
                own_row("dup", 0.9, false),
            ],
        );
        for token in ["", "bad-mark", "negative", "string-flag"] {
            assert_eq!(book.quote(token), None, "{token:?}");
        }
        assert_eq!(book.quote("string-mark"), Some(Quote { mark: 0.25, neg_risk: true }));
        assert_eq!(book.quote("dup"), Some(Quote { mark: 0.1, neg_risk: true }), "first row wins");
    }
}
