use alloy_primitives::U256;
use serde::{Deserialize, Serialize};

use super::context::SearchContext;

/// Search strategy — matches geth-mev search modes + RouteSimulator ternary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchStrategy {
    /// Binary search in wei space [1, hi] — 1 wei precision (default).
    Binary,
    /// Ternary search over [0, value] — narrows by 1/3 per iteration.
    Ternary,
    /// Brute descend: drop one digit per step (geth-mev BruteModeTen).
    Brute,
    /// Brute descend: halve each step (geth-mev BruteModeHalf).
    BruteHalf,
    /// Brute descend: subtract 15% each step (geth-mev BruteModePercent).
    BrutePercent,
    /// Golden section search over [0, value].
    Golden,
}

impl Default for SearchStrategy {
    fn default() -> Self {
        Self::Binary
    }
}

/// Statistics from a search operation.
#[derive(Debug, Clone, Default)]
pub struct SearchStats {
    pub best: Option<U256>,
    pub iterations: u32,
    /// True if the search was cut short because the deadline was reached.
    pub deadline_hit: bool,
}

/// Dispatch to the appropriate search algorithm based on strategy.
/// If `deadline` is provided, search will stop early when time runs out,
/// returning best-so-far. This releases MDBX read transactions faster.
pub fn search(
    strategy: SearchStrategy,
    value: U256,
    eval: &mut impl FnMut(U256) -> Option<bool>,
    ctx: &SearchContext,
) -> SearchStats {
    match strategy {
        SearchStrategy::Binary => binary_search(value, eval, ctx),
        SearchStrategy::Ternary => ternary_search(value, eval, ctx),
        SearchStrategy::Brute => brute_search(value, eval, BruteMode::Ten, ctx),
        SearchStrategy::BruteHalf => brute_search(value, eval, BruteMode::Half, ctx),
        SearchStrategy::BrutePercent => brute_search(value, eval, BruteMode::Percent, ctx),
        SearchStrategy::Golden => golden_section_search(value, eval, ctx),
    }
}

/// Binary search directly in wei space [1, hi] — 1 wei precision.
/// For hi = 100 ETH (1e20) this is ~67 iterations at ~1ms each = ~67ms.
pub fn binary_search(
    hi: U256,
    eval: &mut impl FnMut(U256) -> Option<bool>,
    ctx: &SearchContext,
) -> SearchStats {
    let mut stats = SearchStats::default();

    let mut left = U256::from(1);
    let mut right = hi;

    while left <= right {
        if ctx.is_expired() {
            stats.deadline_hit = true;
            break;
        }
        stats.iterations += 1;

        let mid = (left + right) / U256::from(2);
        if mid.is_zero() {
            break;
        }

        match eval(mid) {
            Some(true) => {
                left = mid + U256::from(1);
                stats.best = Some(mid);
            }
            _ => {
                right = mid - U256::from(1);
            }
        }
    }

    stats
}

/// Ternary search over [0, value] — narrows by 1/3 per iteration.
/// Evaluates two points per iteration, narrows range by 1/3 each step.
/// Converges to 1 wei precision (loop until lo >= hi).
fn ternary_search(
    value: U256,
    eval: &mut impl FnMut(U256) -> Option<bool>,
    ctx: &SearchContext,
) -> SearchStats {
    let mut stats = SearchStats::default();
    let mut lo = U256::ZERO;
    let mut hi = value;

    loop {
        if ctx.is_expired() {
            stats.deadline_hit = true;
            break;
        }
        if lo >= hi {
            break;
        }
        stats.iterations += 1;

        let range = hi - lo;
        if range < U256::from(3) {
            break;
        }
        let m1 = lo + range / U256::from(3);
        let m2 = hi - range / U256::from(3);

        let f1 = eval(m1).unwrap_or(false);
        let f2 = eval(m2).unwrap_or(false);

        // Both found → both profitable, narrow to upper third
        // f1 && !f2 → m1 profitable, m2 not → narrow to lower third
        // !f1 && f2 → m2 profitable → narrow to upper third
        // Neither → narrow from top (reduce hi)
        match (f1, f2) {
            (_, true) => lo = m1,
            (true, false) => hi = m2,
            (false, false) => hi = m2,
        }
    }

    let best = if lo >= hi {
        lo
    } else {
        (lo + hi) / U256::from(2)
    };
    // Final eval at best to confirm
    if eval(best).unwrap_or(false) {
        stats.best = Some(best);
    } else if stats.best.is_none() {
        // Try lo as fallback
        if eval(lo).unwrap_or(false) {
            stats.best = Some(lo);
        }
    }

    stats
}

#[derive(Debug, Clone, Copy)]
enum BruteMode {
    Ten,
    Half,
    Percent,
}

/// Brute search: descend from value, matching geth-mev SuperBruteSearch.
fn brute_search(
    value: U256,
    eval: &mut impl FnMut(U256) -> Option<bool>,
    mode: BruteMode,
    ctx: &SearchContext,
) -> SearchStats {
    let mut stats = SearchStats::default();
    let mut current = value;
    let mut found = false;

    loop {
        if current.is_zero() {
            break;
        }
        if ctx.is_expired() {
            stats.deadline_hit = true;
            break;
        }
        stats.iterations += 1;

        match eval(current) {
            Some(true) => {
                stats.best = Some(current);
                if !found {
                    found = true;
                }
            }
            _ => {
                if found {
                    break; // crossed back to not-found after finding
                }
            }
        }

        match decrease_digit(current, found, mode) {
            Some(next) => current = next,
            None => break,
        }
    }

    stats
}

/// Decrease a value for brute search, matching geth-mev DecreaseDigit.
fn decrease_digit(value: U256, found: bool, mode: BruteMode) -> Option<U256> {
    let s = format!("{value}");
    let digits: Vec<u8> = s.bytes().map(|b| b - b'0').collect();

    if digits.len() == 1 && (digits[0] <= 1) {
        return None; // _STOP
    }

    if found {
        // Decrease first digit, zero the rest
        if digits[0] != 1 {
            let mut new_digits = digits.clone();
            new_digits[0] -= 1;
            for i in 1..new_digits.len() {
                new_digits[i] = 0;
            }
            return digits_to_u256(&new_digits);
        }
        // First digit is 1: drop it, set next to 9, zero rest
        let mut new_digits = digits[1..].to_vec();
        if new_digits.is_empty() {
            return None;
        }
        new_digits[0] = 9;
        for i in 1..new_digits.len() {
            new_digits[i] = 0;
        }
        return digits_to_u256(&new_digits);
    }

    match mode {
        BruteMode::Ten => {
            // Drop leading digit, set next to 1, zero rest
            let mut new_digits = digits[1..].to_vec();
            if new_digits.is_empty() {
                return None;
            }
            new_digits[0] = 1;
            for i in 1..new_digits.len() {
                new_digits[i] = 0;
            }
            digits_to_u256(&new_digits)
        }
        BruteMode::Half => Some(value / U256::from(2)),
        BruteMode::Percent => {
            if value <= U256::from(20u64) {
                return Some(value / U256::from(2));
            }
            let fifteen_pct = value * U256::from(15u64) / U256::from(100u64);
            Some(value.saturating_sub(fifteen_pct))
        }
    }
}

fn digits_to_u256(digits: &[u8]) -> Option<U256> {
    let s: String = digits.iter().map(|d| (d + b'0') as char).collect();
    s.parse::<U256>().ok()
}

/// Golden section search over [0, value].
/// Narrows by golden ratio φ ≈ 0.618 per iteration, 1 new eval per step.
/// Reuses one cached eval from the previous iteration.
fn golden_section_search(
    value: U256,
    eval: &mut impl FnMut(U256) -> Option<bool>,
    ctx: &SearchContext,
) -> SearchStats {
    let mut stats = SearchStats::default();
    if value.is_zero() {
        return stats;
    }

    // φ ≈ 0.6180 scaled to integer: 6180/10000
    let scale = U256::from(10000u64);
    let phi = U256::from(6180u64);
    let one_minus_phi = U256::from(3820u64);

    let mut lo = U256::ZERO;
    let mut hi = value;

    let mut x1 = lo + (hi - lo) * one_minus_phi / scale;
    let mut x2 = lo + (hi - lo) * phi / scale;

    let mut f1 = eval(x1).unwrap_or(false);
    let mut f2 = eval(x2).unwrap_or(false);
    stats.iterations += 2;

    if f1 {
        stats.best = Some(x1);
    }
    if f2 {
        stats.best = Some(x2);
    }

    loop {
        if ctx.is_expired() {
            stats.deadline_hit = true;
            break;
        }
        if hi.saturating_sub(lo) <= U256::from(1u64) {
            break;
        }

        // Same narrowing logic as ternary: stateful eval returns true only when
        // profit improves. If f2=true, x2 improved profit → discard left.
        // If only f1=true or neither, discard right.
        match (f1, f2) {
            (_, true) => {
                lo = x1;
                x1 = x2;
                f1 = f2;
                x2 = lo + (hi - lo) * phi / scale;
                if x2 == x1 {
                    break;
                }
                f2 = eval(x2).unwrap_or(false);
                if f2 {
                    stats.best = Some(x2);
                }
            }
            _ => {
                hi = x2;
                x2 = x1;
                f2 = f1;
                x1 = lo + (hi - lo) * one_minus_phi / scale;
                if x1 == x2 {
                    break;
                }
                f1 = eval(x1).unwrap_or(false);
                if f1 {
                    stats.best = Some(x1);
                }
            }
        }

        stats.iterations += 1;
    }

    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Ported from geth-mev/tests/binary_search_test.go ──

    #[test]
    fn geth_precision_all_false() {
        let start_budget = U256::from(100u64) * U256::from(10u64).pow(U256::from(18u64));
        let stats = binary_search(
            start_budget,
            &mut |_| Some(false),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
        assert!(stats.iterations > 0);
    }

    #[test]
    fn geth_finds_exact_threshold() {
        let start_budget = U256::from(21u64);
        let stats = binary_search(
            start_budget,
            &mut |test| Some(test <= U256::from(12u64)),
            &SearchContext::no_deadline(),
        );
        assert_eq!(stats.best, Some(U256::from(12u64)));
    }

    #[test]
    fn geth_no_loop_complex_pattern() {
        // Wei-precision binary search on a large value — must terminate and find threshold.
        let start_budget = U256::from(620564450142545062u128);
        let threshold = start_budget / U256::from(3);
        let stats = binary_search(
            start_budget,
            &mut |test| Some(test <= threshold),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
        assert_eq!(stats.best.unwrap(), threshold);
        // log2(6.2e17) ≈ 60
        assert!(
            stats.iterations <= 65,
            "took {} iterations",
            stats.iterations
        );
    }

    // ── Binary search tests ──

    #[test]
    fn nothing_found() {
        let stats = binary_search(
            U256::from(10000u64),
            &mut |_| Some(false),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
    }

    #[test]
    fn all_found() {
        let stats = binary_search(
            U256::from(10000u64),
            &mut |_| Some(true),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.unwrap() >= U256::from(9990u64));
    }

    #[test]
    fn eval_errors_treated_as_not_found() {
        let stats = binary_search(
            U256::from(10000u64),
            &mut |_| None,
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
    }

    #[test]
    fn zero_value() {
        let stats = binary_search(
            U256::ZERO,
            &mut |_| Some(true),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
    }

    #[test]
    fn iterations_bounded() {
        let stats = binary_search(
            U256::from(1_000_000u64),
            &mut |test| Some(test <= U256::from(500_000u64)),
            &SearchContext::no_deadline(),
        );
        assert!(stats.iterations > 0 && stats.iterations <= 25);
    }

    // ── Brute search tests ──

    #[test]
    fn brute_ten_finds_threshold() {
        let threshold = U256::from(5000u64);
        let stats = brute_search(
            U256::from(100_000u64),
            &mut |test| Some(test <= threshold),
            BruteMode::Ten,
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
        assert!(stats.best.unwrap() <= threshold);
    }

    #[test]
    fn brute_half_finds_threshold() {
        let threshold = U256::from(5000u64);
        let stats = brute_search(
            U256::from(100_000u64),
            &mut |test| Some(test <= threshold),
            BruteMode::Half,
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
        assert!(stats.best.unwrap() <= threshold);
    }

    #[test]
    fn brute_percent_finds_threshold() {
        let threshold = U256::from(5000u64);
        let stats = brute_search(
            U256::from(100_000u64),
            &mut |test| Some(test <= threshold),
            BruteMode::Percent,
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
        assert!(stats.best.unwrap() <= threshold);
    }

    #[test]
    fn brute_nothing_found() {
        let stats = brute_search(
            U256::from(10000u64),
            &mut |_| Some(false),
            BruteMode::Half,
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
    }

    // ── Strategy dispatcher tests ──

    #[test]
    fn strategy_binary() {
        let stats = search(
            SearchStrategy::Binary,
            U256::from(21u64),
            &mut |test| Some(test <= U256::from(12u64)),
            &SearchContext::no_deadline(),
        );
        assert_eq!(stats.best, Some(U256::from(12u64)));
    }

    #[test]
    fn strategy_brute() {
        let stats = search(
            SearchStrategy::Brute,
            U256::from(100_000u64),
            &mut |test| Some(test <= U256::from(5000u64)),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
    }

    #[test]
    fn strategy_brute_half() {
        let stats = search(
            SearchStrategy::BruteHalf,
            U256::from(100_000u64),
            &mut |test| Some(test <= U256::from(5000u64)),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
    }

    #[test]
    fn strategy_brute_percent() {
        let stats = search(
            SearchStrategy::BrutePercent,
            U256::from(100_000u64),
            &mut |test| Some(test <= U256::from(5000u64)),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
    }

    // ── Golden section tests ──

    #[test]
    fn golden_finds_threshold() {
        let threshold = U256::from(5000u64);
        let stats = search(
            SearchStrategy::Golden,
            U256::from(100_000u64),
            &mut |test| Some(test <= threshold),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some(), "golden should find threshold");
        assert!(stats.best.unwrap() <= threshold);
    }

    #[test]
    fn golden_nothing_found() {
        let stats = search(
            SearchStrategy::Golden,
            U256::from(10000u64),
            &mut |_| Some(false),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
    }

    #[test]
    fn golden_all_found() {
        let stats = search(
            SearchStrategy::Golden,
            U256::from(10000u64),
            &mut |_| Some(true),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
    }

    #[test]
    fn golden_zero_value() {
        let stats = golden_section_search(
            U256::ZERO,
            &mut |_| Some(true),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
    }

    #[test]
    fn golden_large_range() {
        let value = U256::from(10u64).pow(U256::from(18u64));
        let threshold = value / U256::from(3);
        let stats = search(
            SearchStrategy::Golden,
            value,
            &mut |test| Some(test <= threshold),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
        assert!(stats.best.unwrap() <= threshold);
    }

    /// Compare strategies: all find the same threshold.
    #[test]
    fn all_strategies_find_threshold() {
        let threshold = U256::from(5000u64);
        let value = U256::from(100_000u64);

        for strategy in [
            SearchStrategy::Binary,
            SearchStrategy::Brute,
            SearchStrategy::BruteHalf,
            SearchStrategy::BrutePercent,
            SearchStrategy::Golden,
        ] {
            let stats = search(
                strategy,
                value,
                &mut |test| Some(test <= threshold),
                &SearchContext::no_deadline(),
            );
            assert!(
                stats.best.is_some(),
                "{strategy:?} failed to find threshold"
            );
            assert!(
                stats.best.unwrap() <= threshold,
                "{strategy:?} exceeded threshold"
            );
        }
    }

    // ── Brute decrease_digit tests ──

    #[test]
    fn decrease_digit_ten_mode() {
        // 100000 → drop digit → 10000
        let result = decrease_digit(U256::from(100_000u64), false, BruteMode::Ten);
        assert_eq!(result, Some(U256::from(10000u64)));
    }

    #[test]
    fn decrease_digit_half_mode() {
        let result = decrease_digit(U256::from(100u64), false, BruteMode::Half);
        assert_eq!(result, Some(U256::from(50u64)));
    }

    #[test]
    fn decrease_digit_percent_mode() {
        // 100 - 15% = 85
        let result = decrease_digit(U256::from(100u64), false, BruteMode::Percent);
        assert_eq!(result, Some(U256::from(85u64)));
    }

    #[test]
    fn decrease_digit_found_shrinks() {
        // Found: 5000 → 4000
        let result = decrease_digit(U256::from(5000u64), true, BruteMode::Ten);
        assert_eq!(result, Some(U256::from(4000u64)));
    }

    #[test]
    fn decrease_digit_found_leading_one() {
        // Found: 1000 → 900
        let result = decrease_digit(U256::from(1000u64), true, BruteMode::Ten);
        assert_eq!(result, Some(U256::from(900u64)));
    }

    #[test]
    fn large_value_no_overflow() {
        let value = U256::from(10u64).pow(U256::from(18u64));
        let stats = binary_search(
            value,
            &mut |test| Some(test <= value / U256::from(2)),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
    }

    /// SearchStrategy serde roundtrip.
    #[test]
    fn strategy_serde() {
        let json = serde_json::to_string(&SearchStrategy::BrutePercent).unwrap();
        assert_eq!(json, "\"brutePercent\"");
        let decoded: SearchStrategy = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, SearchStrategy::BrutePercent);
    }

    #[test]
    fn strategy_default_is_binary() {
        assert_eq!(SearchStrategy::default(), SearchStrategy::Binary);
    }

    // ── Ternary search tests ──

    #[test]
    fn ternary_finds_threshold() {
        let threshold = U256::from(5000u64);
        let value = U256::from(100_000u64);
        let stats = search(
            SearchStrategy::Ternary,
            value,
            &mut |test| Some(test <= threshold),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some(), "ternary should find threshold");
        assert!(stats.best.unwrap() <= threshold);
    }

    #[test]
    fn ternary_nothing_found() {
        let stats = search(
            SearchStrategy::Ternary,
            U256::from(10000u64),
            &mut |_| Some(false),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_none());
    }

    #[test]
    fn ternary_all_found() {
        let stats = search(
            SearchStrategy::Ternary,
            U256::from(10000u64),
            &mut |_| Some(true),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
    }

    #[test]
    fn ternary_large_range() {
        let value = U256::from(10u64).pow(U256::from(18u64));
        let threshold = value / U256::from(3);
        let stats = search(
            SearchStrategy::Ternary,
            value,
            &mut |test| Some(test <= threshold),
            &SearchContext::no_deadline(),
        );
        assert!(stats.best.is_some());
        assert!(stats.best.unwrap() <= threshold);
    }

    // ── Strategy comparison tests ──

    /// Helper: threshold callback that counts eval calls.
    fn make_threshold_eval(
        threshold: U256,
        counter: &mut u32,
    ) -> impl FnMut(U256) -> Option<bool> + '_ {
        move |test| {
            *counter += 1;
            Some(test <= threshold)
        }
    }

    /// Compare all strategies on the same threshold problem.
    #[test]
    fn compare_strategies_100k_threshold_5k() {
        let value = U256::from(100_000u64);
        let threshold = U256::from(5_000u64);

        let strategies = [
            SearchStrategy::Binary,
            SearchStrategy::Ternary,
            SearchStrategy::Brute,
            SearchStrategy::BruteHalf,
            SearchStrategy::BrutePercent,
            SearchStrategy::Golden,
        ];

        for strategy in strategies {
            let mut evals = 0u32;
            let stats = search(
                strategy,
                value,
                &mut make_threshold_eval(threshold, &mut evals),
                &SearchContext::no_deadline(),
            );

            let best = stats.best.unwrap_or(U256::ZERO);
            let distance = threshold.saturating_sub(best);

            eprintln!(
                "{:15?}  evals={:4}  iters={:3}  best={:>8}  distance={:>8}",
                strategy, evals, stats.iterations, best, distance,
            );

            assert!(
                stats.best.is_some(),
                "{strategy:?} failed to find threshold"
            );
            assert!(
                best <= threshold,
                "{strategy:?} exceeded threshold: {best} > {threshold}"
            );
        }
    }

    /// Compare on a large 1e18 range with threshold at 37%.
    #[test]
    fn compare_strategies_1e18_threshold_37pct() {
        let value = U256::from(10u64).pow(U256::from(18u64));
        let threshold = value * U256::from(37u64) / U256::from(100u64);

        let strategies = [
            SearchStrategy::Binary,
            SearchStrategy::Ternary,
            SearchStrategy::Brute,
            SearchStrategy::BruteHalf,
            SearchStrategy::BrutePercent,
            SearchStrategy::Golden,
        ];

        for strategy in strategies {
            let mut evals = 0u32;
            let stats = search(
                strategy,
                value,
                &mut make_threshold_eval(threshold, &mut evals),
                &SearchContext::no_deadline(),
            );

            let best = stats.best.unwrap_or(U256::ZERO);
            let distance = threshold.saturating_sub(best);

            eprintln!(
                "{:15?}  evals={:4}  iters={:3}  best={:>24}  distance={:>24}",
                strategy, evals, stats.iterations, best, distance,
            );

            assert!(stats.best.is_some(), "{strategy:?} failed on 1e18 range");
            assert!(best <= threshold, "{strategy:?} exceeded threshold");
        }
    }

    /// Compare precision: which strategy gets closest to the exact threshold?
    #[test]
    fn compare_precision_21_threshold_12() {
        let value = U256::from(21u64);
        let threshold = U256::from(12u64);

        let strategies = [
            SearchStrategy::Binary,
            SearchStrategy::Ternary,
            SearchStrategy::Brute,
            SearchStrategy::BruteHalf,
            SearchStrategy::BrutePercent,
            SearchStrategy::Golden,
        ];

        let mut best_distance = U256::MAX;
        let mut best_strategy = SearchStrategy::Binary;

        for strategy in strategies {
            let mut evals = 0u32;
            let stats = search(
                strategy,
                value,
                &mut make_threshold_eval(threshold, &mut evals),
                &SearchContext::no_deadline(),
            );

            let best = stats.best.unwrap_or(U256::ZERO);
            let distance = threshold.saturating_sub(best);

            eprintln!(
                "{:15?}  evals={:4}  best={:>4}  distance={:>4}",
                strategy, evals, best, distance,
            );

            if distance < best_distance {
                best_distance = distance;
                best_strategy = strategy;
            }

            assert!(stats.best.is_some(), "{strategy:?} failed on small range");
        }

        eprintln!("Best precision: {best_strategy:?} (distance={best_distance})");
    }

    /// Binary search in wei space: log2(1e18) ≈ 60 iterations, 1 wei precision.
    #[test]
    fn binary_convergence_speed() {
        let value = U256::from(10u64).pow(U256::from(18u64));
        let threshold = value / U256::from(2);
        let mut evals = 0u32;
        let stats = binary_search(
            value,
            &mut make_threshold_eval(threshold, &mut evals),
            &SearchContext::no_deadline(),
        );
        // log2(1e18) ≈ 60
        assert!(
            stats.iterations <= 65,
            "binary took {} iterations",
            stats.iterations
        );
        assert!(stats.best.is_some());
        // 1 wei precision — best should equal threshold exactly
        assert_eq!(stats.best.unwrap(), threshold);
    }

    /// Ternary search precision on a large range — converges to 1 wei.
    #[test]
    fn ternary_precision_1e18() {
        let value = U256::from(10u64).pow(U256::from(18u64));
        let threshold = value * U256::from(42u64) / U256::from(100u64);
        let mut evals = 0u32;
        let stats = search(
            SearchStrategy::Ternary,
            value,
            &mut make_threshold_eval(threshold, &mut evals),
            &SearchContext::no_deadline(),
        );
        let best = stats.best.unwrap_or(U256::ZERO);
        let distance = threshold.saturating_sub(best);
        // Ternary now converges to 1 wei
        assert!(
            distance <= U256::from(1u64),
            "ternary distance {distance} > 1 wei"
        );
    }

    /// Realistic flash scenario: profit increases monotonically with borrow amount
    /// until slippage causes revert. Binary search finds the exact cliff edge.
    #[test]
    fn binary_finds_exact_cliff_edge() {
        let cliff = 4_738_291_056_482u64; // max viable borrow
        let hi = 10_000_000_000_000u64;
        let best_profit = std::cell::Cell::new(0u64);

        let mut eval = |test: U256| -> Option<bool> {
            let x = test.to::<u64>();
            if x > cliff {
                return Some(false); // revert — too much slippage
            }
            // Monotonically increasing profit: profit = x (more borrow = more profit)
            if x > best_profit.get() {
                best_profit.set(x);
                Some(true)
            } else {
                Some(false)
            }
        };

        let stats = binary_search(U256::from(hi), &mut eval, &SearchContext::no_deadline());
        let best = stats.best.unwrap().to::<u64>();

        eprintln!(
            "binary: best={best} cliff={cliff} iterations={}",
            stats.iterations
        );

        // 1 wei precision — must find exact cliff edge
        assert_eq!(best, cliff, "binary search must find exact cliff");
        // log2(1e13) ≈ 43
        assert!(
            stats.iterations <= 50,
            "took {} iterations",
            stats.iterations
        );
    }
}
