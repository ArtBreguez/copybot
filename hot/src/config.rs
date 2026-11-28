use crate::lanes::{Execution, Lane, LaneConfig, Sizing};
use serde::Deserialize;
#[derive(Debug, Deserialize)]
pub struct Root {
    pub bot: Bot,
    #[serde(default)]
    pub feed: Vec<Feed>,
    pub lane: Vec<LaneToml>,
}
#[derive(Debug, Deserialize)]
pub struct Bot {
    #[serde(default = "dry")]
    pub mode: String,
    pub clob_host: String,
    pub funder: String,
    pub signer: String,
    #[serde(default = "sig2")]
    pub signature_type: u8,
    pub events_path: String,
    pub control_path: String,
    #[serde(default = "dflt_ledger")]
    pub ledger_path: String,
    #[serde(default = "dflt_signal_guard")]
    pub signal_guard_path: String,
    #[serde(default = "dflt_recycle_secs")]
    pub recycle_secs: u64,
    #[serde(default)]
    pub txpool_rpc: Option<String>,
    #[serde(default = "yes")]
    pub race_h2: bool,
    /// V2 order `builder` attribution: `0x` + 64 hex characters. Absent means no
    /// builder (all zeros), which is what every order carried before this key.
    #[serde(default)]
    pub builder_code: Option<String>,
    /// Seconds between refreshes of each leader's recent Data API activity, which is how
    /// the political-market exclusion set is rebuilt. Default 600.
    #[serde(default = "dflt_activity_poll_secs")]
    pub activity_poll_secs: u64,
}
pub const DEFAULT_ACTIVITY_POLL_SECS: u64 = 600;
/// Keeps a typo from hammering the Data API, which allows about 3 requests per second per host.
pub const MIN_ACTIVITY_POLL_SECS: u64 = 10;
pub const MAX_ACTIVITY_POLL_SECS: u64 = 86_400;
fn dflt_activity_poll_secs() -> u64 {
    DEFAULT_ACTIVITY_POLL_SECS
}
impl Bot {
    /// The parsed `builder_code`, or all zeros when none is configured.
    pub fn builder(&self) -> Result<[u8; 32], String> {
        match &self.builder_code {
            None => Ok(crate::order::NO_BUILDER),
            Some(code) => crate::order::parse_builder_code(code),
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        self.builder()?;
        if !(MIN_ACTIVITY_POLL_SECS..=MAX_ACTIVITY_POLL_SECS).contains(&self.activity_poll_secs) {
            return Err(format!(
                "activity_poll_secs must be between {MIN_ACTIVITY_POLL_SECS} and \
                 {MAX_ACTIVITY_POLL_SECS}, got {}",
                self.activity_poll_secs
            ));
        }
        Ok(())
    }
}
/// Setting this to `1` lets a Fly.io machine start in a mode other than `dry`.
pub const ALLOW_LIVE_ON_FLY: &str = "COPYBOT_ALLOW_LIVE_ON_FLY";
/// Fly sets these on every machine it starts.
pub const FLY_MARKERS: [&str; 2] = ["FLY_APP_NAME", "FLY_MACHINE_ID"];
/// The hosted deployment is dry-only, but `mode` comes from a secret that is edited by hand and
/// can be copied from a live config. On a Fly machine (either marker variable is set, even if
/// empty) refuse any mode but `dry` unless [`ALLOW_LIVE_ON_FLY`] is exactly `1`. `env` returns a
/// variable's value, or `None` when it is not set.
pub fn check_fly_mode(mode: &str, env: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    if mode == "dry" || !FLY_MARKERS.iter().any(|name| env(name).is_some()) {
        return Ok(());
    }
    if env(ALLOW_LIVE_ON_FLY).as_deref() == Some("1") {
        return Ok(());
    }
    Err(format!(
        "refusing to start with mode = {mode:?} on Fly.io ({} is set): this deployment is \
         dry-only. Set mode = \"dry\", or set {ALLOW_LIVE_ON_FLY}=1 to run another mode here \
         on purpose",
        FLY_MARKERS.join(" / ")
    ))
}
fn dry() -> String {
    "dry".into()
}
fn dflt_ledger() -> String {
    "data/ledger.jsonl".into()
}
fn dflt_signal_guard() -> String {
    "data/signal-guard.jsonl".into()
}
fn yes() -> bool {
    true
}
fn sig2() -> u8 {
    2
}
#[derive(Debug, Deserialize)]
pub struct Feed {
    pub name: String,
    pub url: String,
    #[serde(default = "one")]
    pub sockets: usize,
}
pub fn dflt_recycle_secs() -> u64 {
    0
}
fn one() -> usize {
    1
}
#[derive(Debug, Deserialize)]
pub struct LaneToml {
    pub name: String,
    pub wallet: String,
    #[serde(default)]
    pub enabled: bool,
    pub sizing: SizingToml,
    pub budget: BudgetToml,
    pub execution: ExecToml,
    #[serde(default)]
    pub leader_max_order_usd: Option<f64>,
    #[serde(default)]
    pub leader_peak_exposure_usd: Option<f64>,
    #[serde(default)]
    pub risk: Option<crate::risk::RiskConfig>,
}
#[derive(Debug, Deserialize)]
pub struct SizingToml {
    pub mode: String,
    #[serde(default)]
    pub fixed_shares: f64,
    #[serde(default)]
    pub flat_usd: f64,
    #[serde(default)]
    pub pct: f64,
    #[serde(default = "f005")]
    pub max_effective_pct: f64,
    #[serde(default = "f")]
    pub compound: bool,
    #[serde(default)]
    pub max_usd_per_fill: Option<f64>,
    #[serde(default = "f1")]
    pub min_order_usd: f64,
    #[serde(default = "t")]
    pub min_fill_floor: bool,
}
fn f1() -> f64 {
    1.0
}
fn t() -> bool {
    true
}
fn f() -> bool {
    false
}
#[derive(Debug, Deserialize)]
pub struct BudgetToml {
    #[serde(default)]
    pub bankroll_usd: Option<f64>,
    #[serde(default)]
    pub daily_usd: Option<f64>,
    #[serde(default)]
    pub per_market_usd: Option<f64>,
    #[serde(default)]
    pub max_open_usd: Option<f64>,
    #[serde(default = "f085")]
    pub open_frac: f64,
    #[serde(default = "f060")]
    pub per_market_frac: f64,
    #[serde(default = "f04167")]
    pub per_fill_frac: f64,
    #[serde(default = "f070")]
    pub daily_frac: f64,
    #[serde(default = "f095")]
    pub max_buy_price: f64,
    #[serde(default = "f002")]
    pub min_buy_price: f64,
}
fn f095() -> f64 {
    0.95
}
fn f002() -> f64 {
    0.02
}
fn f005() -> f64 {
    0.05
}
fn f085() -> f64 {
    0.85
}
fn f060() -> f64 {
    0.60
}
fn f04167() -> f64 {
    0.4167
}
fn f070() -> f64 {
    0.70
}
#[derive(Debug, Deserialize)]
pub struct ExecToml {
    #[serde(default = "taker")]
    pub mode: String,
    #[serde(default)]
    pub slippage_c: Option<f64>,
    #[serde(default)]
    pub buy_slippage_c: Option<f64>,
    #[serde(default)]
    pub sell_slippage_c: Option<f64>,
    #[serde(default)]
    pub sell_floor_frac: f64,
    #[serde(default = "f095f")]
    pub sell_all_frac: f64,
    #[serde(default)]
    pub copy_makers: bool,
    #[serde(default)]
    pub copy_maker_sells: bool,
    #[serde(default)]
    pub exclude_political: bool,
}
fn f095f() -> f64 {
    SELL_ALL_ON_ANY_SELL
}
fn taker() -> String {
    "taker".into()
}
const DEFAULT_SLIPPAGE: f64 = 0.02;
pub fn resolve_caps(l: &LaneToml) -> Result<(crate::budget::Caps, bool), String> {
    let (b, s) = (&l.budget, &l.sizing);
    match b.bankroll_usd {
        Some(bankroll) => {
            let mut typed: Vec<&str> = Vec::new();
            if b.daily_usd.is_some() {
                typed.push("budget.daily_usd");
            }
            if b.per_market_usd.is_some() {
                typed.push("budget.per_market_usd");
            }
            if b.max_open_usd.is_some() {
                typed.push("budget.max_open_usd");
            }
            if s.max_usd_per_fill.is_some() {
                typed.push("sizing.max_usd_per_fill");
            }
            if !typed.is_empty() {
                return Err(
                    format!(
                        "lane {}: bankroll_usd is set, so caps are DERIVED — but {} \
                     {} also set by hand. Remove {} (tune the *_frac values instead), \
                     or remove bankroll_usd to go back to absolute caps.",
                        l.name, typed.join(" and "), if typed.len() == 1 { "is" } else {
                        "are" }, if typed.len() == 1 { "it" } else { "them" }
                    ),
                );
            }
            if !bankroll.is_finite() || bankroll <= 0.0 {
                return Err(
                    format!(
                        "lane {}: bankroll_usd is {bankroll} — a lane with no capital must be \
                     disabled, not given a zero budget that reads as unlimited.",
                        l.name
                    ),
                );
            }
            let f = crate::budget::Fracs {
                open: b.open_frac,
                per_market: b.per_market_frac,
                per_fill: b.per_fill_frac,
                daily: b.daily_frac,
            };
            crate::budget::validate_fracs(&f)
                .map_err(|e| format!("lane {}: {e}", l.name))?;
            Ok((crate::budget::derive(bankroll, &f), true))
        }
        None => {
            let need = |v: Option<f64>, what: &str| {
                v.ok_or_else(|| {
                    format!(
                        "lane {}: no bankroll_usd, so budget.{what} is required", l.name
                    )
                })
            };
            Ok((
                crate::budget::Caps {
                    max_open_usd: need(b.max_open_usd, "max_open_usd")?,
                    per_market_usd: need(b.per_market_usd, "per_market_usd")?,
                    daily_usd: need(b.daily_usd, "daily_usd")?,
                    max_usd_per_fill: s.max_usd_per_fill.unwrap_or(250.0),
                },
                false,
            ))
        }
    }
}
pub const RUNTIME_BUY_SLIPPAGE: f64 = 0.15;
pub const RUNTIME_SELL_SLIPPAGE: f64 = 1.0;
pub const RUNTIME_SELL_FLOOR_FRAC: f64 = 0.5;
pub const SELL_ALL_ON_ANY_SELL: f64 = 0.0;
pub const RUNTIME_SELL_ALL_FRAC: f64 = SELL_ALL_ON_ANY_SELL;
pub fn build_runtime_lane(
    spec: &crate::wallets::WalletSpec,
) -> Result<(Lane, crate::risk::RiskConfig), String> {
    let wallet20 = addr20(&spec.leader)?;
    if !(spec.seed_usd > 0.0) {
        return Err(format!("wallet {}: seed_usd must be positive", spec.name));
    }
    if !(spec.pct > 0.0 && spec.pct <= 1.0) {
        return Err(format!("wallet {}: pct must be in (0,1]", spec.name));
    }
    if !(spec.min_buy_price > 0.0 && spec.max_buy_price < 1.0
        && spec.min_buy_price < spec.max_buy_price)
    {
        return Err(
            format!(
                "wallet {}: buy band must be 0 < min ({}) < max ({}) < 1", spec.name,
                spec.min_buy_price, spec.max_buy_price
            ),
        );
    }
    let fracs = crate::budget::Fracs::default();
    crate::budget::validate_fracs(&fracs)
        .map_err(|e| format!("wallet {}: {e}", spec.name))?;
    let caps = crate::budget::derive(spec.seed_usd, &fracs);
    let leader = spec.leader_stats()?;
    let aggressive = spec.max_effective_pct > crate::budget::MAX_EFFECTIVE_PCT;
    match crate::budget::check_pct_fits(&spec.name, spec.pct, &caps, &leader) {
        Ok(()) => {}
        Err(e) if aggressive => {
            eprintln!(
                "[budget] ADVISORY (wallet opted into {:.0}% sizing): {e}", spec
                .max_effective_pct * 100.0
            )
        }
        Err(e) => return Err(e),
    }
    if let Some(adv) = crate::budget::open_cap_advisory(
        &spec.name,
        spec.pct,
        &caps,
        &leader,
    ) {
        eprintln!("[budget] ADVISORY: {adv}");
    }
    let cfg = LaneConfig {
        name: spec.name.clone(),
        wallet20,
        sizing: Sizing::Pct(spec.pct),
        execution: Execution::Taker,
        buy_slippage_c: spec.buy_slippage_c.unwrap_or(RUNTIME_BUY_SLIPPAGE),
        sell_slippage_c: spec.sell_slippage_c.unwrap_or(RUNTIME_SELL_SLIPPAGE),
        copy_maker_sells: spec.copy_maker_sells(),
        sell_floor_frac: spec.sell_floor_frac.unwrap_or(RUNTIME_SELL_FLOOR_FRAC),
        min_order_usd: spec.min_order_usd.unwrap_or(1.0),
        max_usd_per_fill: caps.max_usd_per_fill,
        daily_budget_usd: caps.daily_usd,
        per_market_usd: caps.per_market_usd,
        max_open_usd: caps.max_open_usd,
        max_buy_price: spec.max_buy_price,
        min_buy_price: spec.min_buy_price,
        min_fill_floor: spec.min_fill_floor.unwrap_or(true),
        sell_all_frac: spec.sell_all_frac.unwrap_or(RUNTIME_SELL_ALL_FRAC),
        max_effective_pct: crate::budget::effective_ceiling(
            spec.pct,
            spec.max_effective_pct,
        ),
        compound: spec.compound,
        copy_makers: spec.copy_makers,
        exclude_political: spec.exclude_political,
    };
    cfg.validate()?;
    let risk = spec
        .risk
        .clone()
        .unwrap_or_else(|| crate::risk::RiskConfig {
            max_drawdown_usd: (spec.seed_usd * 0.15).max(1.0),
            ..Default::default()
        });
    Ok((Lane::new_seeded(cfg, spec.seed_usd, fracs)?, risk))
}
/// Rebuild the atomic runtime policy after a wallet-registry edit without changing the
/// lane's configured cap ratios. The registry owns the seed and copy percentage; the boot
/// configuration owns how that seed is partitioned into fill/market/open/daily limits.
pub fn build_reprice_policy(
    lane: &Lane,
    spec: &crate::wallets::WalletSpec,
) -> Result<crate::lanes::SizingPolicy, String> {
    crate::lanes::SizingPolicy::build(
        0,
        spec.seed_usd,
        Sizing::Pct(spec.pct),
        spec.max_effective_pct,
        spec.compound,
        &lane.budget_fracs,
    )
}
pub fn addr20(s: &str) -> Result<[u8; 20], String> {
    let b = hex::decode(s.trim_start_matches("0x")).map_err(|e| format!("{s}: {e}"))?;
    if b.len() != 20 {
        return Err(format!("{s}: expected 20 bytes, got {}", b.len()));
    }
    let mut o = [0u8; 20];
    o.copy_from_slice(&b);
    Ok(o)
}
impl Root {
    pub fn load(path: &str) -> Result<Root, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        Self::parse(&raw, path)
    }
    /// Parse and validate configuration text; `label` names the source in errors.
    pub fn parse(raw: &str, label: &str) -> Result<Root, String> {
        let root: Root = toml::from_str(raw).map_err(|e| format!("{label}: {e}"))?;
        root.bot.validate().map_err(|e| format!("{label}: [bot] {e}"))?;
        Ok(root)
    }
    pub fn total_seed_usd(&self) -> f64 {
        self.lane
            .iter()
            .filter(|l| l.enabled)
            .filter_map(|l| l.budget.bankroll_usd)
            .sum()
    }
    pub fn wallet_specs(&self) -> Vec<crate::wallets::WalletSpec> {
        self.lane
            .iter()
            .filter(|l| l.enabled)
            .map(|l| crate::wallets::WalletSpec {
                name: l.name.clone(),
                leader: l.wallet.clone(),
                seed_usd: l.budget.bankroll_usd.unwrap_or(0.0),
                pct: l.sizing.pct,
                enabled: true,
                stop_mode: "none".into(),
                min_buy_price: l.budget.min_buy_price,
                max_buy_price: l.budget.max_buy_price,
                max_effective_pct: l.sizing.max_effective_pct,
                compound: l.sizing.compound,
                lane_id: None,
                copy_makers: l.execution.copy_makers,
                copy_maker_sells: Some(l.execution.copy_maker_sells),
                exclude_political: l.execution.exclude_political,
                leader_max_order_usd: l.leader_max_order_usd,
                leader_peak_exposure_usd: l.leader_peak_exposure_usd,
                risk: l.risk,
                buy_slippage_c: l.execution.buy_slippage_c,
                sell_slippage_c: l.execution.sell_slippage_c,
                sell_floor_frac: Some(l.execution.sell_floor_frac),
                min_order_usd: Some(l.sizing.min_order_usd),
                min_fill_floor: Some(l.sizing.min_fill_floor),
                sell_all_frac: Some(l.execution.sell_all_frac),
            })
            .collect()
    }
    pub fn build_lanes(&self) -> Result<Vec<Lane>, String> {
        let mut out = Vec::new();
        let mut seen_wallets = Vec::new();
        let mut seen_names = Vec::new();
        for l in self.lane.iter().filter(|l| l.enabled) {
            if seen_names.contains(&l.name) {
                return Err(format!("duplicate lane name {:?}", l.name));
            }
            seen_names.push(l.name.clone());
            let wallet20 = addr20(&l.wallet)?;
            if seen_wallets.contains(&wallet20) {
                return Err(format!("lane {}: duplicate wallet {}", l.name, l.wallet));
            }
            seen_wallets.push(wallet20);
            let sizing = match l.sizing.mode.as_str() {
                "shares" => Sizing::Shares(l.sizing.fixed_shares),
                "usd" => Sizing::Usd(l.sizing.flat_usd),
                "pct" => Sizing::Pct(l.sizing.pct),
                m => return Err(format!("lane {}: unknown sizing mode {m:?}", l.name)),
            };
            let execution = match l.execution.mode.as_str() {
                "taker" => Execution::Taker,
                "hybrid" => Execution::Hybrid,
                m => return Err(format!("lane {}: unknown execution mode {m:?}", l.name)),
            };
            let (caps, derived) = resolve_caps(l)?;
            let leader = crate::budget::LeaderStats {
                max_order_usd: l
                    .leader_max_order_usd
                    .ok_or_else(|| {
                        format!(
                            "lane {}: leader_max_order_usd is REQUIRED — measure it from this \
                     leader's own order flow, do NOT copy another lane's number",
                            l.name
                        )
                    })?,
                peak_exposure_usd: l
                    .leader_peak_exposure_usd
                    .ok_or_else(|| {
                        format!(
                            "lane {}: leader_peak_exposure_usd is REQUIRED — measure it from this \
                     leader's own order flow, do NOT copy another lane's number",
                            l.name
                        )
                    })?,
            };
            leader.validate(&l.name)?;
            if let Sizing::Pct(p) = sizing {
                if let Err(e) = crate::budget::check_pct_fits(
                    &l.name,
                    p,
                    &caps,
                    &leader,
                ) {
                    if derived {
                        return Err(e);
                    }
                    eprintln!(
                        "[{}] ⚠️  BUDGET WARNING (absolute caps, not enforced): {e}",
                        l.name
                    );
                }
                if let Some(adv) = crate::budget::open_cap_advisory(
                    &l.name,
                    p,
                    &caps,
                    &leader,
                ) {
                    eprintln!("[{}] ADVISORY: {adv}", l.name);
                }
            }
            if derived {
                eprintln!(
                    "[{}] caps DERIVED from bankroll: open ${:.2} / market ${:.2} / \
                     fill ${:.2} / daily ${:.2}  (ceiling {:.3}% copy)",
                    l.name, caps.max_open_usd, caps.per_market_usd, caps
                    .max_usd_per_fill, caps.daily_usd, crate ::budget::max_safe_pct(&
                    caps, & leader) * 100.0
                );
            }
            let cfg = LaneConfig {
                name: l.name.clone(),
                wallet20,
                sizing,
                execution,
                buy_slippage_c: l
                    .execution
                    .buy_slippage_c
                    .or(l.execution.slippage_c)
                    .unwrap_or(DEFAULT_SLIPPAGE),
                sell_slippage_c: l
                    .execution
                    .sell_slippage_c
                    .or(l.execution.slippage_c)
                    .unwrap_or(DEFAULT_SLIPPAGE),
                sell_floor_frac: l.execution.sell_floor_frac,
                min_order_usd: l.sizing.min_order_usd,
                max_usd_per_fill: caps.max_usd_per_fill,
                daily_budget_usd: caps.daily_usd,
                per_market_usd: caps.per_market_usd,
                max_open_usd: caps.max_open_usd,
                max_buy_price: l.budget.max_buy_price,
                min_buy_price: l.budget.min_buy_price,
                min_fill_floor: l.sizing.min_fill_floor,
                sell_all_frac: l.execution.sell_all_frac,
                max_effective_pct: crate::budget::effective_ceiling(
                    if let Sizing::Pct(p) = sizing {
                        p
                    } else {
                        l.sizing.max_effective_pct
                    },
                    l.sizing.max_effective_pct,
                ),
                compound: l.sizing.compound,
                copy_makers: l.execution.copy_makers,
                copy_maker_sells: l.execution.copy_maker_sells,
                exclude_political: l.execution.exclude_political,
            };
            cfg.validate()?;
            let lane = if let Some(seed_usd) = l.budget.bankroll_usd {
                let fracs = crate::budget::Fracs {
                    open: l.budget.open_frac,
                    per_market: l.budget.per_market_frac,
                    per_fill: l.budget.per_fill_frac,
                    daily: l.budget.daily_frac,
                };
                Lane::new_seeded(cfg, seed_usd, fracs)?
            } else {
                Lane::new(cfg)
            };
            out.push(lane);
        }
        if out.is_empty() {
            return Err("no enabled lanes — nothing to copy".into());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn bankroll_root() -> Root {
        toml::from_str(
            r#"
[bot]
mode = "dry"
clob_host = "https://example.invalid"
funder = "0x1111111111111111111111111111111111111111"
signer = "0x2222222222222222222222222222222222222222"
events_path = "data/events.jsonl"
control_path = "run/operator.json"

[[lane]]
name = "alpha"
wallet = "0x3333333333333333333333333333333333333333"
enabled = true
leader_max_order_usd = 100.0
leader_peak_exposure_usd = 100.0

[lane.sizing]
mode = "pct"
pct = 0.005
compound = false
max_effective_pct = 0.05
min_order_usd = 1.0
min_fill_floor = true

[lane.budget]
bankroll_usd = 550.0
max_buy_price = 0.95
min_buy_price = 0.02

[lane.execution]
mode = "taker"
copy_makers = false
copy_maker_sells = false
"#,
        )
        .expect("fixture must parse")
    }

    fn with_bot_lines(extra: &str) -> String {
        let base = r#"
[bot]
mode = "dry"
clob_host = "https://example.invalid"
funder = "0x1111111111111111111111111111111111111111"
signer = "0x2222222222222222222222222222222222222222"
events_path = "data/events.jsonl"
control_path = "run/operator.json"
"#;
        format!(
            "{base}{extra}\n[[lane]]\nname = \"alpha\"\nwallet = \"0x3333333333333333333333333333333333333333\"\n\
             [lane.sizing]\nmode = \"pct\"\n[lane.budget]\nbankroll_usd = 100.0\n[lane.execution]\nmode = \"taker\"\n"
        )
    }

    #[test]
    fn the_shipped_example_parses_through_the_real_loader_and_stays_dry() {
        let text = include_str!("../../deploy/copybot2.example.toml");
        let root = Root::parse(text, "copybot2.example.toml").expect("the example must load");
        assert_eq!(root.bot.mode, "dry");
        assert_eq!(root.bot.activity_poll_secs, DEFAULT_ACTIVITY_POLL_SECS);
        assert_eq!(root.bot.builder().unwrap(), crate::order::NO_BUILDER);
        assert!(root.lane.iter().all(|l| !l.enabled), "no lane may ship enabled");
    }

    #[test]
    fn a_config_without_a_builder_code_behaves_exactly_as_before() {
        let root = Root::parse(&with_bot_lines(""), "test").expect("old configs must still load");
        assert_eq!(root.bot.builder_code, None);
        assert_eq!(root.bot.builder().unwrap(), crate::order::NO_BUILDER);
    }

    #[test]
    fn the_activity_poll_defaults_to_the_existing_cadence() {
        let root = Root::parse(&with_bot_lines(""), "test").expect("old configs must still load");
        assert_eq!(root.bot.activity_poll_secs, DEFAULT_ACTIVITY_POLL_SECS);
        assert_eq!(DEFAULT_ACTIVITY_POLL_SECS, 600, "600s is the cadence before the key existed");
    }

    #[test]
    fn a_configured_activity_poll_is_read() {
        let root = Root::parse(&with_bot_lines("activity_poll_secs = 45"), "test").unwrap();
        assert_eq!(root.bot.activity_poll_secs, 45);
    }

    #[test]
    fn the_activity_poll_is_bounded_at_load() {
        for bad in [0u64, MIN_ACTIVITY_POLL_SECS - 1, MAX_ACTIVITY_POLL_SECS + 1] {
            let text = with_bot_lines(&format!("activity_poll_secs = {bad}"));
            let err = Root::parse(&text, "cfg.toml").expect_err("must refuse");
            assert!(err.contains("cfg.toml") && err.contains("activity_poll_secs"), "{err}");
        }
        for ok in [MIN_ACTIVITY_POLL_SECS, MAX_ACTIVITY_POLL_SECS] {
            let text = with_bot_lines(&format!("activity_poll_secs = {ok}"));
            assert!(Root::parse(&text, "cfg.toml").is_ok());
        }
    }

    #[test]
    fn a_configured_builder_code_is_read() {
        let code = format!("0x{}", "ab".repeat(32));
        let text = with_bot_lines(&format!("builder_code = \"{code}\""));
        let root = Root::parse(&text, "test").expect("valid key must load");
        assert_eq!(root.bot.builder().unwrap(), [0xabu8; 32]);
    }

    #[test]
    fn a_malformed_builder_code_is_refused_at_load_not_at_the_first_order() {
        for bad in [
            String::new(),
            "ab".repeat(32),
            format!("0x{}", "ab".repeat(31)),
            format!("0x{}zz", "ab".repeat(31)),
        ] {
            let text = with_bot_lines(&format!("builder_code = \"{bad}\""));
            let err = Root::parse(&text, "cfg.toml").expect_err("must refuse");
            assert!(err.contains("cfg.toml") && err.contains("builder_code"), "{err}");
        }
    }

    #[test]
    fn bankroll_caps_survive_boot_and_the_first_registry_reconciliation() {
        let root = bankroll_root();
        let lanes = root.build_lanes().expect("bankroll lane must build");
        let specs = root.wallet_specs();
        let lane = &lanes[0];
        let policy = lane.policy();

        assert!((policy.seed_usd - 550.0).abs() < 1e-9);
        assert!((policy.caps.max_open_usd - 467.50).abs() < 0.01);
        assert!((policy.caps.per_market_usd - 280.50).abs() < 0.01);
        assert!((policy.caps.max_usd_per_fill - 116.88).abs() < 0.01);
        assert!((policy.caps.daily_usd - 327.25).abs() < 0.01);

        let applied = vec![(
            lane.cfg.name.clone(),
            0.005,
            policy.seed_usd,
            policy.max_effective_pct,
            policy.compound,
            lane.state.rest_buys.load(Ordering::Relaxed),
            lane.state.rest_sells.load(Ordering::Relaxed),
            lane.cfg.min_buy_price,
            lane.cfg.max_buy_price,
        )];
        assert!(
            crate::wallets::repricing(&specs, &applied).is_empty(),
            "an unchanged boot lane must not be repriced on the first two-second tick"
        );
    }

    #[test]
    fn hot_seed_change_preserves_the_toml_cap_ratios() {
        let root = bankroll_root();
        let mut lanes = root.build_lanes().expect("bankroll lane must build");
        let lane = lanes.pop().unwrap();
        let mut spec = root.wallet_specs().pop().unwrap();
        spec.seed_usd = 1_100.0;

        let next = build_reprice_policy(&lane, &spec).expect("reprice must build");
        lane.apply_policy(next).expect("reprice must publish");
        let policy = lane.policy();

        assert!((policy.caps.max_open_usd - 935.00).abs() < 0.01);
        assert!((policy.caps.per_market_usd - 561.00).abs() < 0.01);
        assert!((policy.caps.max_usd_per_fill - 233.77).abs() < 0.01);
        assert!((policy.caps.daily_usd - 654.50).abs() < 0.01);
    }

    fn env_of<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn a_non_dry_mode_is_refused_on_fly_unless_explicitly_allowed() {
        for marker in ["FLY_APP_NAME", "FLY_MACHINE_ID"] {
            for mode in ["live", "shadow", "Dry", ""] {
                let err = check_fly_mode(mode, env_of(&[(marker, "polyquant-engine")]))
                    .expect_err(&format!("{mode:?} must be refused with {marker} set"));
                assert!(err.contains("COPYBOT_ALLOW_LIVE_ON_FLY"), "the error names the opt-in: {err}");
            }
            // An empty marker still means Fly.
            assert!(check_fly_mode("live", env_of(&[(marker, "")])).is_err());
            // Dry always starts.
            assert!(check_fly_mode("dry", env_of(&[(marker, "x")])).is_ok());
            // Only the exact opt-in value lifts the guard.
            assert!(check_fly_mode("live", env_of(&[(marker, "x"), (ALLOW_LIVE_ON_FLY, "1")])).is_ok());
            for not_one in ["0", "true", "yes", "", "11"] {
                assert!(
                    check_fly_mode("live", env_of(&[(marker, "x"), (ALLOW_LIVE_ON_FLY, not_one)])).is_err(),
                    "{not_one:?} is not the opt-in"
                );
            }
        }
    }

    #[test]
    fn off_fly_every_mode_starts_as_before() {
        for mode in ["dry", "shadow", "live", "anything"] {
            assert!(check_fly_mode(mode, env_of(&[])).is_ok());
            // The opt-in alone, without a Fly marker, changes nothing.
            assert!(check_fly_mode(mode, env_of(&[(ALLOW_LIVE_ON_FLY, "1")])).is_ok());
        }
    }

    #[test]
    fn a_config_with_no_mode_key_is_dry_and_so_passes_on_fly() {
        let text = with_bot_lines("").replacen("mode = \"dry\"\n", "", 1);
        assert!(!text.contains("mode = \"dry\"\nclob_host"), "the [bot] mode key is gone");
        let root = Root::parse(&text, "test").expect("mode is optional");
        assert_eq!(root.bot.mode, "dry", "serde default");
        assert!(check_fly_mode(&root.bot.mode, env_of(&[("FLY_APP_NAME", "polyquant-engine")])).is_ok());
    }

    #[test]
    fn a_config_copied_from_a_live_setup_loads_but_is_refused_on_fly() {
        let text = with_bot_lines("").replacen("mode = \"dry\"", "mode = \"live\"", 1);
        let root = Root::parse(&text, "test").expect("a live config is a valid config");
        assert_eq!(root.bot.mode, "live");
        assert!(check_fly_mode(&root.bot.mode, env_of(&[("FLY_MACHINE_ID", "148e")])).is_err());
        assert!(check_fly_mode(&root.bot.mode, env_of(&[])).is_ok(), "off Fly it is untouched");
    }
}
