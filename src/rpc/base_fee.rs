/// EIP-1559 next block base fee calculation.
/// Deterministic given current block's base_fee, gas_used, gas_limit.
pub fn calc_next_base_fee(base_fee: u64, gas_used: u64, gas_limit: u64) -> u64 {
    let gas_target = gas_limit / 2;
    if gas_used == gas_target {
        base_fee
    } else if gas_used > gas_target {
        let delta = base_fee * (gas_used - gas_target) / gas_target / 8;
        base_fee + delta.max(1)
    } else {
        let delta = base_fee * (gas_target - gas_used) / gas_target / 8;
        base_fee.saturating_sub(delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_base_fee_at_target() {
        let bf = calc_next_base_fee(1000, 15_000_000, 30_000_000);
        assert_eq!(bf, 1000);
    }

    #[test]
    fn test_base_fee_full_block() {
        // gas_used == gas_limit (100% full) → max increase 12.5%
        let bf = calc_next_base_fee(1_000_000_000, 30_000_000, 30_000_000);
        assert_eq!(bf, 1_125_000_000);
    }

    #[test]
    fn test_base_fee_empty_block() {
        // gas_used == 0 → max decrease 12.5%
        let bf = calc_next_base_fee(1_000_000_000, 0, 30_000_000);
        assert_eq!(bf, 875_000_000);
    }

    #[test]
    fn test_base_fee_slightly_above_target() {
        let bf = calc_next_base_fee(1_000_000_000, 16_000_000, 30_000_000);
        assert_eq!(bf, 1_008_333_333);
    }

    #[test]
    fn test_base_fee_min_increase() {
        // Very low base fee + slightly above target → delta rounds to 0, clamped to 1
        let bf = calc_next_base_fee(1, 15_000_001, 30_000_000);
        assert_eq!(bf, 2);
    }

    #[test]
    fn test_base_fee_saturating_sub() {
        let bf = calc_next_base_fee(1, 0, 30_000_000);
        assert_eq!(bf, 1);
        let bf2 = calc_next_base_fee(8, 0, 30_000_000);
        assert_eq!(bf2, 7);
    }
}
