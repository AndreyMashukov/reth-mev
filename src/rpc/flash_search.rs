use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::SolCall;
use revm::{
    Context, ExecuteEvm, MainBuilder, MainContext,
    context::TxEnv,
    context_interface::result::ExecutionResult,
    database::CacheDB,
    primitives::{TxKind, hardfork::SpecId},
};

use std::time::Instant;

use super::context::SearchContext;
use super::revert::decode_revert_reason;
use super::search::SearchStrategy;
use super::simulator::{Hop, simulateFlashCall};
use super::types::{ArbRouteRequest, FlashArbRouteResult, SearchDiagnostics};

/// Realistic gas limits for honeypot-safe simulation.
const SIM_GAS_LIMIT: u64 = 10_000_000;
use super::BLOCK_GAS_LIMIT;

/// Search a route using any DatabaseRef-backed CacheDB (e.g. StateProviderDatabase).
/// Each thread opens its own MDBX read tx → isolated state, no shared cache.
/// Deadline cuts search short, returning best-so-far.
pub fn search_route_with_provider<DB: revm::database_interface::DatabaseRef>(
    cache_db: &mut CacheDB<DB>,
    route: &ArbRouteRequest,
    sol_hops: &[Hop],
    hi: U256,
    strategy: SearchStrategy,
    operator: Address,
    vault: Address,
    mev_contract: Address,
    weth: Address,
    block_number: u64,
    timestamp: u64,
    base_fee: u64,
    ctx: &SearchContext,
    slippage_bips: u16,
) -> FlashArbRouteResult {
    match search_route_common(
        cache_db,
        route,
        sol_hops,
        hi,
        strategy,
        operator,
        vault,
        mev_contract,
        weth,
        block_number,
        timestamp,
        base_fee,
        ctx,
        slippage_bips,
    ) {
        Ok(result) => result,
        Err(e) => FlashArbRouteResult::new(
            route.chain_id(),
            U256::ZERO,
            String::new(),
            vec![],
            vec![],
            Some(e.to_string()),
            None,
        ),
    }
}

/// Core search logic — generic over any DatabaseRef backend.
fn search_route_common<DB: revm::database_interface::DatabaseRef>(
    mut cache_db: &mut CacheDB<DB>,
    route: &ArbRouteRequest,
    sol_hops: &[Hop],
    hi: U256,
    strategy: SearchStrategy,
    operator: Address,
    vault: Address,
    mev_contract: Address,
    weth: Address,
    block_number: u64,
    timestamp: u64,
    base_fee: u64,
    ctx: &SearchContext,
    slippage_bips: u16,
) -> eyre::Result<FlashArbRouteResult> {
    let mut best_profit = U256::ZERO;
    let mut best_calldata = String::new();
    let mut best_amounts: Vec<[U256; 2]> = vec![];
    let mut max_impacts: Vec<u16> = vec![];
    let mut diag = SearchDiagnostics::new(strategy, sol_hops.len(), slippage_bips);
    let search_start = Instant::now();

    let search_stats = super::search::search(
        strategy,
        hi,
        &mut |test_amount| {
            let step_start = Instant::now();
            let (result, outcome) = eval(
                &mut cache_db,
                &sol_hops,
                test_amount,
                operator,
                vault,
                mev_contract,
                weth,
                block_number,
                timestamp,
                base_fee,
                slippage_bips,
            );
            let step_ms = step_start.elapsed().as_millis() as u64;
            let (step_profit, step_revert) = outcome.to_diagnostics(&result);
            let step_amounts = result
                .as_ref()
                .map(|(_, _, _, a, _)| a.clone())
                .unwrap_or_default();
            let step_impacts = result
                .as_ref()
                .map(|(_, _, _, _, i)| i.clone())
                .unwrap_or_default();

            diag.add_step(
                test_amount,
                step_profit,
                step_revert,
                step_ms,
                step_amounts,
                step_impacts.clone(),
            );
            if let Some(remaining) = ctx.remaining() {
                diag.set_step_deadline(remaining.as_millis() as u64);
            }

            // Track max impact per hop across ALL steps (for sandwich targeting).
            if !step_impacts.is_empty() {
                if max_impacts.len() < step_impacts.len() {
                    max_impacts.resize(step_impacts.len(), 0);
                }
                for (i, &v) in step_impacts.iter().enumerate() {
                    if v > max_impacts[i] {
                        max_impacts[i] = v;
                    }
                }
            }

            match result {
                Some((_amount_out, profit, calldata, amounts, _impacts)) => {
                    if profit > U256::ZERO && profit >= best_profit {
                        best_profit = profit;
                        best_calldata = calldata;
                        best_amounts = amounts;
                        Some(true)
                    } else {
                        Some(false)
                    }
                }
                None => Some(false),
            }
        },
        ctx,
    );

    let elapsed_ms = search_start.elapsed().as_millis() as u64;
    let remaining_ms = ctx.remaining().map(|d| d.as_millis() as u64).unwrap_or(0);
    diag.finalize(
        elapsed_ms,
        search_stats.deadline_hit,
        remaining_ms + elapsed_ms,
        remaining_ms,
    );

    // If zero profit and search steps had reverts, propagate first revert as error
    // so the bot records it as "reverted" (not silent "zero").
    let error = if best_profit.is_zero() {
        diag.reverts().first().cloned()
    } else {
        None
    };

    Ok(FlashArbRouteResult::new(
        route.chain_id(),
        best_profit,
        best_calldata,
        best_amounts,
        max_impacts,
        error,
        Some(diag),
    ))
}

/// Outcome of a single eval() call for diagnostic tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EvalOutcome {
    Profitable,
    /// No profit (loss, break-even, or zero output).
    NoProfitFound,
    Revert(String),
    Halt(String),
    TransactErr(String),
    DecodeErr,
}

impl EvalOutcome {
    /// Extract (profit, revert_reason) for diagnostics.
    fn to_diagnostics(
        &self,
        result: &Option<(U256, U256, String, Vec<[U256; 2]>, Vec<u16>)>,
    ) -> (U256, Option<String>) {
        match self {
            Self::Revert(reason) => (U256::ZERO, Some(reason.clone())),
            Self::Halt(reason) => (U256::ZERO, Some(format!("HALT:{reason}"))),
            Self::NoProfitFound => (U256::ZERO, None),
            Self::TransactErr(reason) => (U256::ZERO, Some(format!("TRANSACT:{reason}"))),
            Self::DecodeErr => (U256::ZERO, Some("DECODE_ERR".into())),
            Self::Profitable => {
                let p = result
                    .as_ref()
                    .map(|(_, profit, _, _, _)| *profit)
                    .unwrap_or(U256::ZERO);
                (p, None)
            }
        }
    }
}

/// Evaluate profit at a single borrow amount.
/// Calls simulateFlash(route, amountOut=borrow, weth) which:
///   1. Flash borrows non-WETH token from route[0]
///   2. Runs route[1..N] forward: TokenA → TokenB → ... → WETH
///   3. Repays WETH to flash pool
///   4. Returns (profit, calldata, amounts) — complete packed calldata for MEV.huff
/// Returns (amount_out, profit, calldata_hex, amounts) when profitable, None otherwise.
/// Uses transact() (no commit) so CacheDB state is unchanged.
/// Evaluate a single amount via RouteSimulator.simulateFlash().
/// `operator` = tx.caller (EOA that signs the TX on-chain).
/// `vault` = profit recipient (Vault contract address, RouteSimulator.sol:367 transfer_erc20).
fn eval<DB: revm::database_interface::DatabaseRef>(
    cache_db: &mut CacheDB<DB>,
    sol_hops: &[Hop],
    amount_out: U256,
    operator: Address,
    vault: Address,
    mev_contract: Address,
    weth: Address,
    block_number: u64,
    timestamp: u64,
    base_fee: u64,
    slippage_bips: u16,
) -> (
    Option<(U256, U256, String, Vec<[U256; 2]>, Vec<u16>)>,
    EvalOutcome,
) {
    // RouteSimulator.sol simulateFlash(route, amountOut, weth, vault, slippageBips)
    // vault = profit recipient, operator = caller (tx.origin)
    let calldata = simulateFlashCall {
        route: sol_hops.to_vec(),
        amountOut: amount_out,
        weth,
        vault,
        slippageBips: slippage_bips,
    }
    .abi_encode();

    let tx = TxEnv {
        caller: operator,
        kind: TxKind::Call(mev_contract),
        data: Bytes::from(calldata),
        gas_limit: SIM_GAS_LIMIT,
        gas_price: u128::from(base_fee),
        ..Default::default()
    };

    let mut evm = Context::mainnet()
        .with_db(&mut *cache_db)
        .modify_cfg_chained(|cfg| {
            cfg.spec = SpecId::PRAGUE;
            cfg.disable_eip3607 = true;
        })
        .modify_block_chained(|block| {
            block.gas_limit = BLOCK_GAS_LIMIT;
            block.number = alloy_primitives::U256::from(block_number);
            block.timestamp = alloy_primitives::U256::from(timestamp);
            block.basefee = base_fee;
        })
        .build_mainnet();

    let result = match evm.transact(tx) {
        Ok(r) => r,
        Err(e) => return (None, EvalOutcome::TransactErr(format!("{e}"))),
    };

    match result.result {
        ExecutionResult::Success { output, .. } => {
            let return_data = output.into_data();
            // ABI-decode: (uint256 profit, bytes calldata_, uint256[2][] amounts, uint16[] impacts)
            match simulateFlashCall::abi_decode_returns(&return_data) {
                Ok(decoded) => {
                    let profit = decoded.profit;
                    let calldata_hex = format!("0x{}", hex::encode(&decoded.calldata_));
                    let amounts: Vec<[U256; 2]> = decoded
                        .amounts
                        .iter()
                        .map(|pair| [pair[0], pair[1]])
                        .collect();
                    let impacts: Vec<u16> = decoded.impacts.to_vec();
                    if profit > U256::ZERO {
                        (
                            Some((amount_out, profit, calldata_hex, amounts, impacts)),
                            EvalOutcome::Profitable,
                        )
                    } else {
                        (
                            Some((amount_out, U256::ZERO, calldata_hex, amounts, impacts)),
                            EvalOutcome::NoProfitFound,
                        )
                    }
                }
                Err(_) => (None, EvalOutcome::DecodeErr),
            }
        }
        ExecutionResult::Revert { output, .. } => {
            (None, EvalOutcome::Revert(decode_revert_reason(&output)))
        }
        ExecutionResult::Halt { reason, .. } => (None, EvalOutcome::Halt(format!("{reason:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::super::execute_sim::apply_overrides;
    use super::super::simulator::{rpc_hop_to_sol, weth_balance_slot};
    use super::super::types::{RpcHop, StateOverride};
    use super::*;
    use alloy_primitives::{B256, Bytes as AlBytes, address};
    use alloy_rpc_types_eth::state::AccountOverride;
    use revm::database_interface::EmptyDB;

    /// MEV contract address for tests (RouteSimulator bytecode deployed here).
    const SIM_ADDR: Address = address!("0x0000000000000000000000000000000000C0FFEE");
    /// Operator EOA for tests (tx.caller, funded with ETH).
    const OPERATOR: Address = address!("0x0000000000000000000000000000000000000001");
    const WETH: Address = address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2");

    fn sample_hop() -> RpcHop {
        RpcHop::new(
            address!("0x0000000000000000000000000000000000000001"),
            0,
            true,
            WETH,
            address!("0x6B175474E89094C44Da98b954EedeAC495271d0F"),
            30,
            60,
            Address::ZERO,
            B256::ZERO,
            [0x00; 4],
            0i16,
            0i16,
        )
    }

    /// Build test overrides (simple bytecode that reverts — enough for testing eval behavior).
    fn test_overrides() -> StateOverride {
        let slot = weth_balance_slot(SIM_ADDR);
        let mut weth_slots = alloy_primitives::map::B256HashMap::default();
        weth_slots.insert(slot, B256::from(U256::MAX));

        let mut overrides = StateOverride::default();
        // RouteSimulator bytecode at SIM_ADDR — use REVERT opcode (0xFD)
        overrides.insert(
            SIM_ADDR,
            AccountOverride {
                code: Some(AlBytes::from(vec![0xfd])),
                ..Default::default()
            },
        );
        // Operator with 1000 ETH
        overrides.insert(
            OPERATOR,
            AccountOverride {
                balance: Some(U256::from(1_000_000_000_000_000_000_000u128)),
                ..Default::default()
            },
        );
        // WETH balance slot
        overrides.insert(
            WETH,
            AccountOverride {
                state_diff: Some(weth_slots),
                ..Default::default()
            },
        );
        overrides
    }

    fn setup_cache_db() -> CacheDB<EmptyDB> {
        let mut cache_db = CacheDB::new(EmptyDB::default());
        apply_overrides(&mut cache_db, &test_overrides()).unwrap();
        cache_db
    }

    #[test]
    fn empty_route_returns_zero() {
        let mut db = setup_cache_db();
        let (result, _outcome) = eval(
            &mut db,
            &[],
            U256::ZERO,
            OPERATOR,
            OPERATOR,
            SIM_ADDR,
            WETH,
            1,
            1000,
            30_000_000_000,
            0,
        );
        match result {
            Some((_, profit, _, _, _)) => assert_eq!(profit, U256::ZERO),
            None => {} // revert is acceptable
        }
    }

    #[test]
    fn nonexistent_pool_returns_zero() {
        let mut db = setup_cache_db();
        let hops: Vec<Hop> = vec![sample_hop()].iter().map(rpc_hop_to_sol).collect();
        let (result, outcome) = eval(
            &mut db,
            &hops,
            U256::from(1_000_000_000_000_000_000u128),
            OPERATOR,
            OPERATOR,
            SIM_ADDR,
            WETH,
            1,
            1000,
            30_000_000_000,
            0,
        );
        assert!(result.is_none());
        assert!(matches!(
            outcome,
            EvalOutcome::Revert(_) | EvalOutcome::Halt(_)
        ));
    }

    #[test]
    fn eval_revert_treated_as_not_found() {
        let mut db = setup_cache_db();
        let sol_hops: Vec<Hop> = vec![sample_hop()].iter().map(rpc_hop_to_sol).collect();
        let (result, _outcome) = eval(
            &mut db,
            &sol_hops,
            U256::from(1_000_000_000u128),
            OPERATOR,
            OPERATOR,
            SIM_ADDR,
            WETH,
            1,
            1000,
            30_000_000_000,
            0,
        );
        let profit = result.map(|(_, p, _, _, _)| p).unwrap_or(U256::ZERO);
        assert_eq!(profit, U256::ZERO);
    }

    #[test]
    fn simulate_uses_10m_gas_not_max() {
        assert_eq!(SIM_GAS_LIMIT, 10_000_000);
        assert_ne!(SIM_GAS_LIMIT, u64::MAX);
    }

    #[test]
    fn block_gas_limit_is_36m() {
        assert_eq!(BLOCK_GAS_LIMIT, 36_000_000);
    }

    #[test]
    fn commands_are_hex_encoded() {
        let cmd = Bytes::from(vec![0xab, 0xcd, 0xef]);
        let hex_str = format!("0x{}", hex::encode(&cmd));
        assert!(hex_str.starts_with("0x"));
        assert_eq!(hex_str, "0xabcdef");
    }

    /// Reproduce: eval() with nonzero basefee returns TransactErr instead of Revert.
    /// When block.basefee > 0 and TxEnv gas_price = 0, revm rejects the tx before
    /// execution (gas_price < basefee). The pool doesn't exist so we expect Revert,
    /// but TransactErr means the EVM never even ran the code.
    #[test]
    fn eval_with_basefee_must_not_transact_err() {
        let mut db = setup_cache_db();
        let hops: Vec<Hop> = vec![sample_hop()].iter().map(rpc_hop_to_sol).collect();
        // base_fee = 30 gwei (realistic mainnet value)
        let (result, outcome) = eval(
            &mut db,
            &hops,
            U256::from(1_000_000_000_000_000_000u128),
            OPERATOR,
            OPERATOR,
            SIM_ADDR,
            WETH,
            1,
            1000,
            30_000_000_000,
            0,
        );
        assert!(
            result.is_none(),
            "nonexistent pool should not return a result"
        );
        // Must reach execution (Revert/Halt), NOT fail at tx validation (TransactErr)
        assert!(
            !matches!(outcome, EvalOutcome::TransactErr(_)),
            "eval returned TransactErr — basefee validation rejects tx before execution: {outcome:?}"
        );
    }
}
