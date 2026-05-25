use alloy_primitives::{Address, B256, Bytes, U256};
use alloy_sol_types::{SolEvent, sol};

use super::types::RpcHop;

sol! {
    struct Hop {
        address pool;
        uint8   dex;
        bool    zeroForOne;
        address tokenIn;
        address tokenOut;
        uint24  feeBps;
        int24   tickSpacing;
        address hooks;
        bytes32 poolId;
        bytes4  selector;
        uint256 idx0;
        uint256 idx1;
        address to;
    }

    function simulate(
        Hop[] calldata route,
        uint256 amountIn
    ) external returns (uint256 amountOut, bytes memory commands, uint256[2][] memory amounts);

    function simulateFlash(
        Hop[] calldata route,
        uint256 amountOut,
        address weth,
        address vault,
        uint16 slippageBips
    ) external returns (uint256 profit, bytes memory calldata_, uint256[2][] memory amounts, uint16[] memory impacts);

    function frontrun(
        Hop[] calldata route,
        uint256 amountIn
    ) external returns (uint256 amountOut, bytes memory commands, uint256[2][] memory amounts, uint16[] memory impacts);

    function backrun(
        address vault,
        uint16 slippageBips
    ) external returns (uint256 amountOut, bytes memory commands, uint256[2][] memory amounts, uint16[] memory impacts);
}

sol! {
    event HopResult(uint256 hopIndex, uint256 amountIn, uint256 amountOut, bytes command);
}

// GreedySimulator ABI — uses GreedyHop (same layout as Hop) to avoid cross-sol! block issues.
sol! {
    struct GreedyHop {
        address pool;
        uint8   dex;
        bool    zeroForOne;
        address tokenIn;
        address tokenOut;
        uint24  feeBps;
        int24   tickSpacing;
        address hooks;
        bytes32 poolId;
        bytes4  selector;
        uint256 idx0;
        uint256 idx1;
        address to;
    }

    struct GreedyResult {
        uint256   profit;
        uint256[] allocations;
        uint256[] amountsOut;
        uint256[] finalFactors;
        bytes     calldata_;
        string    error;
    }

    function simulateGreedyFlash(
        GreedyHop[][] memory routes,
        uint256[] memory initFactors,
        uint256[] memory initLosses,
        uint256          chunks,
        address          weth,
        address          vault,
        uint16           slippageBips
    ) external returns (GreedyResult memory result);
}

/// Convert RpcHop → GreedyHop for ABI encoding.
pub fn rpc_hop_to_greedy(h: &RpcHop) -> GreedyHop {
    use alloy_primitives::aliases::{I24, U24};
    GreedyHop {
        pool: h.pool(),
        dex: h.dex(),
        zeroForOne: h.zero_for_one(),
        tokenIn: h.token_in(),
        tokenOut: h.token_out(),
        feeBps: U24::from(h.fee_bps()),
        tickSpacing: I24::try_from(h.tick_spacing() as i64).unwrap_or(I24::ZERO),
        hooks: h.hooks(),
        poolId: h.pool_id(),
        selector: h.selector().into(),
        idx0: U256::from(h.idx0().max(0) as u16),
        idx1: U256::from(h.idx1().max(0) as u16),
        to: h.to(),
    }
}

/// Decoded HopResult event data.
#[derive(Debug, Clone)]
pub struct HopEvent {
    hop_index: u64,
    amount_in: U256,
    amount_out: U256,
    command: Bytes,
}

impl HopEvent {
    pub fn new(hop_index: u64, amount_in: U256, amount_out: U256, command: Bytes) -> Self {
        Self {
            hop_index,
            amount_in,
            amount_out,
            command,
        }
    }

    pub fn hop_index(&self) -> u64 {
        self.hop_index
    }
    pub fn amount_in(&self) -> U256 {
        self.amount_in
    }
    pub fn amount_out(&self) -> U256 {
        self.amount_out
    }
    pub fn command(&self) -> &Bytes {
        &self.command
    }
}

/// Decode HopResult events from EVM execution logs.
/// Returns Vec<HopEvent> sorted by hop_index.
pub fn decode_hop_results(logs: &[alloy_primitives::Log]) -> eyre::Result<Vec<HopEvent>> {
    let mut events: Vec<HopEvent> = Vec::new();
    for log in logs {
        if log.data.topics().is_empty() {
            continue;
        }
        if log.data.topics()[0] != HopResult::SIGNATURE_HASH {
            continue;
        }
        let decoded = HopResult::decode_log_data(&log.data)
            .map_err(|e| eyre::eyre!("decode HopResult: {e}"))?;
        events.push(HopEvent::new(
            decoded.hopIndex.try_into().unwrap_or_else(|_| {
                tracing::error!(target: "mev::sim", hop_index = %decoded.hopIndex, "[E016] hopIndex overflow");
                metrics::counter!("mev_rpc_error_log_total", "module" => "sim", "error" => "E016").increment(1);
                u64::MAX
            }),
            decoded.amountIn,
            decoded.amountOut,
            decoded.command,
        ));
    }
    events.sort_by_key(|e| e.hop_index());
    Ok(events)
}

/// Convert RpcHop → sol! Hop for ABI encoding.
pub fn rpc_hop_to_sol(h: &RpcHop) -> Hop {
    use alloy_primitives::aliases::{I24, U24};
    Hop {
        pool: h.pool(),
        dex: h.dex(),
        zeroForOne: h.zero_for_one(),
        tokenIn: h.token_in(),
        tokenOut: h.token_out(),
        feeBps: U24::from(h.fee_bps()),
        tickSpacing: I24::try_from(h.tick_spacing() as i64).unwrap_or_else(|_| {
            tracing::error!(target: "mev::sim", tick_spacing = h.tick_spacing(), pool = ?h.pool(), "[E017] tickSpacing overflow");
            metrics::counter!("mev_rpc_error_log_total", "module" => "sim", "error" => "E017").increment(1);
            I24::ZERO
        }),
        hooks: h.hooks(),
        poolId: h.pool_id(),
        selector: h.selector().into(),
        idx0: U256::from(h.idx0().max(0) as u16),
        idx1: U256::from(h.idx1().max(0) as u16),
        to: h.to(),
    }
}

/// Compute WETH9 balanceOf[addr] storage slot.
/// WETH9 layout: name(0), symbol(1), decimals(2), balanceOf(3).
/// Slot = keccak256(abi.encode(addr, 3))
pub fn weth_balance_slot(addr: Address) -> B256 {
    use alloy_primitives::keccak256;
    let mut data = [0u8; 64];
    data[12..32].copy_from_slice(addr.as_slice());
    data[63] = 3;
    keccak256(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::{U256, address, keccak256};

    // ── weth_balance_slot ──

    #[test]
    fn weth_slot_known_address() {
        // Verified against Solidity: keccak256(abi.encode(addr, 3))
        let addr = address!("0x0000000000000000000000000000000000000001");
        let slot = weth_balance_slot(addr);
        // Manually compute: left-pad addr to 32 bytes, concat with uint256(3)
        let mut data = [0u8; 64];
        data[12..32].copy_from_slice(addr.as_slice());
        data[63] = 3;
        assert_eq!(slot, keccak256(data));
    }

    #[test]
    fn weth_slot_zero_address() {
        let slot = weth_balance_slot(Address::ZERO);
        let mut data = [0u8; 64];
        data[63] = 3;
        assert_eq!(slot, keccak256(data));
    }

    #[test]
    fn weth_slot_different_addresses_differ() {
        let a = weth_balance_slot(address!("0x0000000000000000000000000000000000000001"));
        let b = weth_balance_slot(address!("0x0000000000000000000000000000000000000002"));
        assert_ne!(a, b);
    }

    #[test]
    fn weth_slot_deterministic() {
        let addr = address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2");
        assert_eq!(weth_balance_slot(addr), weth_balance_slot(addr));
    }

    // ── rpc_hop_to_sol ──

    fn sample_hop() -> RpcHop {
        RpcHop::new(
            address!("0x0000000000000000000000000000000000000001"),
            2,
            true,
            address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
            address!("0x6B175474E89094C44Da98b954EedeAC495271d0F"),
            30,
            60,
            Address::ZERO,
            B256::ZERO,
            [0xa6, 0x41, 0x7e, 0xd6],
            0i16,
            1i16,
        )
    }

    #[test]
    fn hop_conversion_preserves_all_fields() {
        let rpc = sample_hop();
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.pool, rpc.pool());
        assert_eq!(sol.dex, rpc.dex());
        assert_eq!(sol.zeroForOne, rpc.zero_for_one());
        assert_eq!(sol.tokenIn, rpc.token_in());
        assert_eq!(sol.tokenOut, rpc.token_out());
        assert_eq!(sol.hooks, rpc.hooks());
        assert_eq!(sol.poolId, rpc.pool_id());
        assert_eq!(sol.idx0, U256::from(rpc.idx0() as u16));
        assert_eq!(sol.idx1, U256::from(rpc.idx1() as u16));
    }

    /// Helper to build a hop with custom fee_bps (other fields from sample_hop).
    fn hop_with_fee_bps(fee_bps: u32) -> RpcHop {
        let base = sample_hop();
        RpcHop::new(
            base.pool(),
            base.dex(),
            base.zero_for_one(),
            base.token_in(),
            base.token_out(),
            fee_bps,
            base.tick_spacing(),
            base.hooks(),
            base.pool_id(),
            base.selector(),
            base.idx0(),
            base.idx1(),
        )
    }

    /// Helper to build a hop with custom tick_spacing.
    fn hop_with_tick_spacing(tick_spacing: i32) -> RpcHop {
        let base = sample_hop();
        RpcHop::new(
            base.pool(),
            base.dex(),
            base.zero_for_one(),
            base.token_in(),
            base.token_out(),
            base.fee_bps(),
            tick_spacing,
            base.hooks(),
            base.pool_id(),
            base.selector(),
            base.idx0(),
            base.idx1(),
        )
    }

    /// Helper to build a hop with custom zero_for_one.
    fn hop_with_zfo(zero_for_one: bool) -> RpcHop {
        let base = sample_hop();
        RpcHop::new(
            base.pool(),
            base.dex(),
            zero_for_one,
            base.token_in(),
            base.token_out(),
            base.fee_bps(),
            base.tick_spacing(),
            base.hooks(),
            base.pool_id(),
            base.selector(),
            base.idx0(),
            base.idx1(),
        )
    }

    /// Helper to build a hop with custom dex.
    fn hop_with_dex(dex: u8) -> RpcHop {
        let base = sample_hop();
        RpcHop::new(
            base.pool(),
            dex,
            base.zero_for_one(),
            base.token_in(),
            base.token_out(),
            base.fee_bps(),
            base.tick_spacing(),
            base.hooks(),
            base.pool_id(),
            base.selector(),
            base.idx0(),
            base.idx1(),
        )
    }

    #[test]
    fn hop_fee_bps_conversion() {
        use alloy_primitives::aliases::U24;
        let rpc = hop_with_fee_bps(3000);
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.feeBps, U24::from(3000u32));
    }

    #[test]
    fn hop_fee_bps_zero() {
        use alloy_primitives::aliases::U24;
        let rpc = hop_with_fee_bps(0);
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.feeBps, U24::ZERO);
    }

    #[test]
    fn hop_tick_spacing_positive() {
        use alloy_primitives::aliases::I24;
        let rpc = hop_with_tick_spacing(200);
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.tickSpacing, I24::try_from(200i64).unwrap());
    }

    #[test]
    fn hop_tick_spacing_negative() {
        use alloy_primitives::aliases::I24;
        let rpc = hop_with_tick_spacing(-100);
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.tickSpacing, I24::try_from(-100i64).unwrap());
    }

    #[test]
    fn hop_tick_spacing_zero() {
        use alloy_primitives::aliases::I24;
        let rpc = hop_with_tick_spacing(0);
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.tickSpacing, I24::ZERO);
    }

    #[test]
    fn hop_tick_spacing_overflow_clamps_to_zero() {
        use alloy_primitives::aliases::I24;
        // I24 max is 8_388_607 — values outside range should fall back to ZERO
        let rpc = hop_with_tick_spacing(i32::MAX);
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.tickSpacing, I24::ZERO);
    }

    #[test]
    fn hop_selector_bytes() {
        let rpc = sample_hop();
        let sol = rpc_hop_to_sol(&rpc);
        assert_eq!(sol.selector.0, [0xa6, 0x41, 0x7e, 0xd6]);
    }

    #[test]
    fn hop_zero_for_one_false() {
        let rpc = hop_with_zfo(false);
        let sol = rpc_hop_to_sol(&rpc);
        assert!(!sol.zeroForOne);
    }

    #[test]
    fn hop_all_dex_ids() {
        for dex in [0u8, 1, 2, 3, 10, 11, 255] {
            let rpc = hop_with_dex(dex);
            let sol = rpc_hop_to_sol(&rpc);
            assert_eq!(sol.dex, dex);
        }
    }

    // ── profit calculation from HopResult events ──
    //
    // Regression tests for Bug #1 fix: profit = hops[last].amount_out - hops[0].amount_in
    // Matches geth-mev: CalculateArbitrageProfit = GetCycleAmountOut - GetCycleAmountIn

    /// Build a synthetic alloy_primitives::Log with HopResult event data.
    fn make_hop_log(hop_index: u64, amount_in: u64, amount_out: u64) -> alloy_primitives::Log {
        use alloy_sol_types::SolEvent;
        // ABI-encode: hopIndex(u256) + amountIn(u256) + amountOut(u256) + offset(u256) + len(u256)
        let mut data = Vec::with_capacity(160);
        data.extend_from_slice(&U256::from(hop_index).to_be_bytes::<32>());
        data.extend_from_slice(&U256::from(amount_in).to_be_bytes::<32>());
        data.extend_from_slice(&U256::from(amount_out).to_be_bytes::<32>());
        data.extend_from_slice(&U256::from(128u64).to_be_bytes::<32>()); // offset to bytes
        data.extend_from_slice(&U256::from(0u64).to_be_bytes::<32>()); // empty command bytes

        alloy_primitives::Log {
            address: Address::ZERO,
            data: alloy_primitives::LogData::new_unchecked(
                vec![HopResult::SIGNATURE_HASH],
                Bytes::from(data),
            ),
        }
    }

    #[test]
    fn profit_from_hop_results_3hop_cycle() {
        // 3-hop cycle: hop0(in=1000, out=950), hop1(in=950, out=1100), hop2(in=1100, out=1050)
        // Profit = hops[last].amount_out - hops[0].amount_in = 1050 - 1000 = 50
        let logs = vec![
            make_hop_log(0, 1000, 950),
            make_hop_log(1, 950, 1100),
            make_hop_log(2, 1100, 1050),
        ];
        let hops = decode_hop_results(&logs).unwrap();
        assert_eq!(hops.len(), 3);
        assert_eq!(hops[0].amount_in(), U256::from(1000));
        assert_eq!(hops[2].amount_out(), U256::from(1050));
        let profit = hops[2]
            .amount_out()
            .checked_sub(hops[0].amount_in())
            .unwrap();
        assert_eq!(profit, U256::from(50));
    }

    #[test]
    fn profit_loss_from_hop_results() {
        // Loss: hops[last].amount_out < hops[0].amount_in → underflow = no profit
        let logs = vec![make_hop_log(0, 1000, 950), make_hop_log(1, 950, 900)];
        let hops = decode_hop_results(&logs).unwrap();
        assert_eq!(hops.len(), 2);
        let result = hops[1].amount_out().checked_sub(hops[0].amount_in());
        assert!(
            result.is_none(),
            "underflow means loss — checked_sub returns None"
        );
    }

    #[test]
    fn profit_breakeven_from_hop_results() {
        // Break-even: hops[last].amount_out == hops[0].amount_in → profit = 0
        let logs = vec![make_hop_log(0, 1000, 980), make_hop_log(1, 980, 1000)];
        let hops = decode_hop_results(&logs).unwrap();
        let profit = hops[1]
            .amount_out()
            .checked_sub(hops[0].amount_in())
            .unwrap();
        assert_eq!(profit, U256::ZERO);
    }
}
