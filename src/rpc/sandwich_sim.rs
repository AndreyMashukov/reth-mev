use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::SolCall;
use reth_revm::database::StateProviderDatabase;
use reth_storage_api::StateProvider;
use revm::{
    Context, ExecuteCommitEvm, ExecuteEvm, MainBuilder, MainContext,
    context::TxEnv,
    context_interface::result::ExecutionResult,
    database::CacheDB,
    primitives::{TxKind, hardfork::SpecId},
    state::AccountInfo,
};

use tracing::{error, info};

use super::execute_sim::apply_overrides;
use super::search::SearchStrategy;
use super::simulator::{frontrunCall, rpc_hop_to_sol, simulateCall};
use super::types::{PoolSandwichCandidate, PoolSandwichResult, RpcHop, StateOverride};

use super::BLOCK_GAS_LIMIT;

/// Extract revert reason from a non-success ExecutionResult for logging.
fn describe_failure(result: &ExecutionResult) -> String {
    match result {
        ExecutionResult::Revert { output, .. } => {
            if output.is_empty() {
                "revert (no data)".to_string()
            } else {
                format!("revert: 0x{}", hex::encode(&output[..output.len().min(64)]))
            }
        }
        ExecutionResult::Halt { reason, .. } => format!("halt: {reason:?}"),
        ExecutionResult::Success { .. } => "success".to_string(),
    }
}

/// Reverse a hop's direction (swap tokenIn ↔ tokenOut, flip zeroForOne).
fn reverse_hop(hop: &RpcHop) -> RpcHop {
    RpcHop::new(
        hop.pool(),
        hop.dex(),
        !hop.zero_for_one(),
        hop.token_out(),
        hop.token_in(),
        hop.fee_bps(),
        hop.tick_spacing(),
        hop.hooks(),
        hop.pool_id(),
        hop.selector(),
        hop.idx0(),
        hop.idx1(),
    )
    .with_to(hop.to())
}

/// Build ABI-encoded calldata for RouteSimulator.simulate([hop], amountIn).
fn build_simulate_calldata(hop: &RpcHop, amount_in: U256) -> Bytes {
    let sol_hop = rpc_hop_to_sol(hop);
    let calldata = simulateCall {
        route: vec![sol_hop],
        amountIn: amount_in,
    }
    .abi_encode();
    Bytes::from(calldata)
}

/// Run a single sandwich simulation (front → victim → back).
/// Returns (victim_ok, back_amount_out).
fn simulate_sandwich_step(
    state_provider: &dyn StateProvider,
    candidate: &PoolSandwichCandidate,
    front_amount: U256,
    simulator_address: Address,
    _weth: Address,
    overrides: &StateOverride,
    block_number: u64,
    timestamp: u64,
    base_fee: u64,
) -> eyre::Result<(bool, U256)> {
    let db = StateProviderDatabase::new(state_provider);
    let mut cache_db = CacheDB::new(db);

    // Apply state overrides from the bot (bytecode, WETH balance).
    apply_overrides(&mut cache_db, overrides)?;

    // Ensure victim sender exists as EOA
    cache_db.insert_account_info(
        candidate.victim().sender(),
        AccountInfo {
            balance: candidate
                .victim()
                .value()
                .saturating_add(U256::from(1_000_000_000_000_000_000u128)),
            nonce: 0,
            code: None,
            code_hash: alloy_primitives::B256::ZERO,
            account_id: None,
        },
    );

    // Ensure caller EOA exists with ETH balance (for EIP-3607 + gas payment).
    // Fund via state override — never disable_balance_check (honeypot-safe).
    let caller = Address::with_last_byte(0xFE);
    cache_db.insert_account_info(
        caller,
        AccountInfo {
            balance: U256::from(1_000_000_000_000_000_000_000u128), // 1000 ETH
            nonce: 0,
            code: None,
            code_hash: alloy_primitives::B256::ZERO,
            account_id: None,
        },
    );

    // --- 1. Front tx: frontrun(WETH→Token, front_amount) — saves state for backrun ---
    let sol_hop = rpc_hop_to_sol(candidate.pool());
    let front_calldata = Bytes::from(
        frontrunCall {
            route: vec![sol_hop],
            amountIn: front_amount,
        }
        .abi_encode(),
    );
    let front_tx = TxEnv {
        caller,
        kind: TxKind::Call(simulator_address),
        data: front_calldata,
        gas_limit: BLOCK_GAS_LIMIT,
        gas_price: u128::from(base_fee),
        ..Default::default()
    };

    let mut evm = Context::mainnet()
        .with_db(cache_db)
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

    let front_result = evm
        .transact_commit(front_tx)
        .map_err(|e| eyre::eyre!("front transact: {e}"))?;

    if !matches!(front_result, ExecutionResult::Success { .. }) {
        error!(
            target: "mev::sandwich",
            pool = ?candidate.pool().pool(),
            step = "front",
            reason = %describe_failure(&front_result),
            "sandwich step reverted"
        );
        return Ok((false, U256::ZERO));
    }

    // --- 2. Victim tx ---
    let victim_calldata_str = candidate.victim().calldata();
    let victim_calldata = hex::decode(
        victim_calldata_str
            .strip_prefix("0x")
            .unwrap_or(victim_calldata_str),
    )
    .map_err(|e| eyre::eyre!("decode victim calldata: {e}"))?;

    let victim_tx = TxEnv {
        caller: candidate.victim().sender(),
        kind: TxKind::Call(candidate.victim().to()),
        data: Bytes::from(victim_calldata),
        value: candidate.victim().value(),
        gas_limit: candidate.victim().gas_limit().max(30_000_000),
        gas_price: u128::from(base_fee),
        ..Default::default()
    };

    let victim_result = evm
        .transact_commit(victim_tx)
        .map_err(|e| eyre::eyre!("victim transact: {e}"))?;

    let victim_ok = matches!(victim_result, ExecutionResult::Success { .. });
    if !victim_ok {
        error!(
            target: "mev::sandwich",
            pool = ?candidate.pool().pool(),
            step = "victim",
            reason = %describe_failure(&victim_result),
            "sandwich step reverted"
        );
        return Ok((false, U256::ZERO));
    }

    // --- 3. Back tx: simulate(Token→WETH, U256::MAX) ---
    let back_hop = reverse_hop(candidate.pool());
    let back_calldata = build_simulate_calldata(&back_hop, U256::MAX);
    let back_tx = TxEnv {
        caller,
        kind: TxKind::Call(simulator_address),
        data: back_calldata,
        gas_limit: BLOCK_GAS_LIMIT,
        gas_price: u128::from(base_fee),
        nonce: 1, // front tx committed → caller nonce incremented to 1
        ..Default::default()
    };

    let back_result = evm
        .transact(back_tx)
        .map_err(|e| eyre::eyre!("back transact: {e}"))?;

    match back_result.result {
        ExecutionResult::Success { output, .. } => {
            let data = output.into_data();
            let decoded = simulateCall::abi_decode_returns(&data)
                .map_err(|e| eyre::eyre!("decode back result: {e}"))?;
            Ok((true, decoded.amountOut))
        }
        other => {
            error!(
                target: "mev::sandwich",
                pool = ?candidate.pool().pool(),
                step = "back",
                reason = %describe_failure(&other),
                "sandwich step reverted"
            );
            Ok((false, U256::ZERO))
        }
    }
}

/// Search for optimal front-run amount for a single sandwich candidate.
/// Uses the specified search strategy.
pub fn search_pool_sandwich(
    state_provider: &dyn StateProvider,
    index: usize,
    candidate: &PoolSandwichCandidate,
    max_front_run: U256,
    strategy: SearchStrategy,
    simulator_address: Address,
    weth: Address,
    overrides: &StateOverride,
    block_number: u64,
    timestamp: u64,
    base_fee: u64,
) -> PoolSandwichResult {
    let mut best_profit = U256::ZERO;
    let mut best_amount = U256::ZERO;

    super::search::search(
        strategy,
        max_front_run,
        &mut |test_amount| match simulate_sandwich_step(
            state_provider,
            candidate,
            test_amount,
            simulator_address,
            weth,
            overrides,
            block_number,
            timestamp,
            base_fee,
        ) {
            Ok((victim_ok, back_amount_out)) => {
                if !victim_ok {
                    return Some(false);
                }
                let profit = back_amount_out.saturating_sub(test_amount);
                if profit > U256::ZERO && profit >= best_profit {
                    best_profit = profit;
                    best_amount = test_amount;
                    Some(true)
                } else {
                    Some(false)
                }
            }
            Err(e) => {
                tracing::error!(target: "mev::sandwich", index, error = %e, "[E018] sandwich sim step failed");
                metrics::counter!("mev_rpc_error_log_total", "module" => "sandwich", "error" => "E018").increment(1);
                Some(false)
            }
        },
        &super::context::SearchContext::no_deadline(),
    );

    info!(
        target: "mev::sandwich",
        index,
        best_amount_in = %best_amount,
        best_profit = %best_profit,
        "sandwich search done"
    );

    PoolSandwichResult::new(index, best_amount, best_profit, None)
}

#[cfg(test)]
mod tests {
    use super::super::execute_sim::apply_overrides;
    use super::super::simulator::weth_balance_slot;
    use super::*;
    use alloy_primitives::{B256, Bytes as AlBytes, address};
    use alloy_rpc_types_eth::state::AccountOverride;
    use revm::database_interface::EmptyDB;

    const SIM_ADDR: Address = address!("0x0000000000000000000000000000000000C0FFEE");
    const WETH: Address = address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2");

    fn sample_hop() -> RpcHop {
        RpcHop::new(
            address!("0x0000000000000000000000000000000000000001"),
            0,
            true,
            address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
            address!("0x6B175474E89094C44Da98b954EedeAC495271d0F"),
            30,
            60,
            Address::ZERO,
            B256::ZERO,
            [0u8; 4],
            0i16,
            0i16,
        )
    }

    #[test]
    fn test_reverse_hop_flips_direction() {
        let hop = sample_hop();
        let rev = reverse_hop(&hop);
        assert!(!rev.zero_for_one());
        assert_eq!(rev.token_in(), hop.token_out());
        assert_eq!(rev.token_out(), hop.token_in());
        assert_eq!(rev.pool(), hop.pool());
        assert_eq!(rev.dex(), hop.dex());
        assert_eq!(rev.fee_bps(), hop.fee_bps());
    }

    #[test]
    fn test_reverse_hop_double_reverse_is_identity() {
        let hop = sample_hop();
        let rev2 = reverse_hop(&reverse_hop(&hop));
        assert_eq!(rev2.zero_for_one(), hop.zero_for_one());
        assert_eq!(rev2.token_in(), hop.token_in());
        assert_eq!(rev2.token_out(), hop.token_out());
    }

    #[test]
    fn test_build_simulate_calldata_valid_abi() {
        let hop = sample_hop();
        let calldata = build_simulate_calldata(&hop, U256::from(1_000_000u64));
        // Must have 4-byte selector
        assert!(calldata.len() >= 4);
        assert_eq!(&calldata[..4], simulateCall::SELECTOR);
    }

    #[test]
    fn test_build_simulate_calldata_roundtrip() {
        let hop = sample_hop();
        let amount = U256::from(1_000_000_000_000_000_000u128);
        let calldata = build_simulate_calldata(&hop, amount);
        let decoded = simulateCall::abi_decode(&calldata).unwrap();
        assert_eq!(decoded.amountIn, amount);
        assert_eq!(decoded.route.len(), 1);
    }

    fn test_overrides() -> StateOverride {
        let mut weth_slots = alloy_primitives::map::B256HashMap::default();
        weth_slots.insert(weth_balance_slot(SIM_ADDR), B256::from(U256::MAX));

        let mut overrides = StateOverride::default();
        overrides.insert(SIM_ADDR, AccountOverride::default());
        overrides.insert(
            WETH,
            AccountOverride {
                state_diff: Some(weth_slots),
                ..Default::default()
            },
        );
        overrides
    }

    fn sample_candidate() -> PoolSandwichCandidate {
        use super::super::types::RpcVictimTx;
        PoolSandwichCandidate::new(
            RpcVictimTx::new(
                address!("0x0000000000000000000000000000000000000099"),
                address!("0x0000000000000000000000000000000000000001"),
                U256::ZERO,
                "0x".to_string(),
                300_000,
            ),
            sample_hop(),
            true,
        )
    }

    /// Back-run revert must return victim_ok=false (not true).
    /// When the back-run fails, the sandwich is unprofitable — the search loop
    /// must see victim_ok=false to stop exploring this direction.
    #[test]
    fn describe_failure_revert_no_data() {
        let result = ExecutionResult::Revert {
            output: AlBytes::new(),
            gas_used: 0,
        };
        assert_eq!(describe_failure(&result), "revert (no data)");
    }

    #[test]
    fn describe_failure_revert_with_data() {
        let result = ExecutionResult::Revert {
            output: AlBytes::from(vec![0xde, 0xad, 0xbe, 0xef]),
            gas_used: 100,
        };
        assert!(describe_failure(&result).starts_with("revert: 0x"));
        assert!(describe_failure(&result).contains("deadbeef"));
    }

    /// Regression: simulate_sandwich_step with nonzero basefee must NOT fail
    /// with "gas price is less than basefee". All TxEnvs must set
    /// gas_price = base_fee (honeypot-safe, same as flash_search::eval).
    #[test]
    fn sandwich_step_with_basefee_must_not_reject_gas_price() {
        let db = CacheDB::new(EmptyDB::default());
        let mut cache_db = CacheDB::new(db);
        apply_overrides(&mut cache_db, &test_overrides()).unwrap();

        // Use CacheDB as a mock StateProvider isn't available, so call the
        // internals directly: build the same EVM that simulate_sandwich_step
        // builds, with base_fee = 30 gwei.
        let base_fee: u64 = 30_000_000_000;
        let candidate = sample_candidate();
        let caller = Address::with_last_byte(0xFE);

        // Fund caller + victim sender
        cache_db.insert_account_info(
            caller,
            AccountInfo {
                balance: U256::from(1_000_000_000_000_000_000_000u128),
                nonce: 0,
                code: None,
                code_hash: alloy_primitives::B256::ZERO,
                account_id: None,
            },
        );
        cache_db.insert_account_info(
            candidate.victim().sender(),
            AccountInfo {
                balance: U256::from(1_000_000_000_000_000_000u128),
                nonce: 0,
                code: None,
                code_hash: alloy_primitives::B256::ZERO,
                account_id: None,
            },
        );

        // Front tx
        let sol_hop = rpc_hop_to_sol(candidate.pool());
        let front_calldata = Bytes::from(
            frontrunCall {
                route: vec![sol_hop],
                amountIn: U256::from(1_000_000_000_000_000_000u128),
            }
            .abi_encode(),
        );
        let front_tx = TxEnv {
            caller,
            kind: TxKind::Call(SIM_ADDR),
            data: front_calldata,
            gas_limit: BLOCK_GAS_LIMIT,
            gas_price: u128::from(base_fee),
            ..Default::default()
        };

        let mut evm = Context::mainnet()
            .with_db(cache_db)
            .modify_cfg_chained(|cfg| {
                cfg.spec = SpecId::PRAGUE;
            })
            .modify_block_chained(|block| {
                block.gas_limit = BLOCK_GAS_LIMIT;
                block.number = alloy_primitives::U256::from(1u64);
                block.timestamp = alloy_primitives::U256::from(1000u64);
                block.basefee = base_fee;
            })
            .build_mainnet();

        // Must not return TransactErr (gas_price < basefee)
        let result = evm.transact_commit(front_tx);
        assert!(
            result.is_ok(),
            "front tx rejected before execution (gas_price < basefee?): {:?}",
            result.err()
        );

        // Victim tx
        let victim_tx = TxEnv {
            caller: candidate.victim().sender(),
            kind: TxKind::Call(candidate.victim().to()),
            data: Bytes::new(),
            value: U256::ZERO,
            gas_limit: 30_000_000,
            gas_price: u128::from(base_fee),
            ..Default::default()
        };
        let result = evm.transact_commit(victim_tx);
        assert!(
            result.is_ok(),
            "victim tx rejected before execution (gas_price < basefee?): {:?}",
            result.err()
        );

        // Back tx (nonce=1 after front committed)
        let back_hop = reverse_hop(candidate.pool());
        let back_calldata = build_simulate_calldata(&back_hop, U256::MAX);
        let back_tx = TxEnv {
            caller,
            kind: TxKind::Call(SIM_ADDR),
            data: back_calldata,
            gas_limit: BLOCK_GAS_LIMIT,
            gas_price: u128::from(base_fee),
            nonce: 1,
            ..Default::default()
        };
        let result = evm.transact(back_tx);
        assert!(
            result.is_ok(),
            "back tx rejected before execution (gas_price < basefee?): {:?}",
            result.err()
        );
    }
}
