use alloy_primitives::{Address, U256};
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
use super::simulator::{GreedyHop, rpc_hop_to_greedy, simulateGreedyFlashCall};
use super::types::{DeadlineTiming, GreedyComboRequest, GreedyComboResult, GreedyDiagnostics};

/// Gas limit for greedy simulation.
const GREEDY_GAS_LIMIT: u64 = 30_000_000;
use super::BLOCK_GAS_LIMIT;

/// Execute a single greedy combo simulation via revm.
pub fn execute_greedy_combo<DB: revm::database_interface::DatabaseRef>(
    cache_db: &mut CacheDB<DB>,
    combo: &GreedyComboRequest,
    weth: Address,
    vault: Address,
    operator: Address,
    mev_contract: Address,
    block_number: u64,
    timestamp: u64,
    base_fee: u64,
    timeout_ms: u64,
    ctx: &SearchContext,
    slippage_bips: u16,
) -> GreedyComboResult {
    let start = Instant::now();
    let routes_count = combo.routes().len();

    // Check deadline before execution
    if ctx.is_expired() {
        let diag = GreedyDiagnostics::new(
            routes_count,
            true,
            0,
            None,
            Some(DeadlineTiming {
                start: timeout_ms,
                finish: 0,
            }),
            slippage_bips,
        );
        return GreedyComboResult::new(
            combo.combo_id(),
            U256::ZERO,
            String::new(),
            vec![],
            vec![],
            None,
            Some(diag),
        );
    }

    // Convert routes: Vec<Vec<RpcHop>> → Vec<Vec<GreedyHop>>
    let sol_routes: Vec<Vec<GreedyHop>> = combo
        .routes()
        .iter()
        .map(|route| route.iter().map(rpc_hop_to_greedy).collect())
        .collect();

    // ABI-encode simulateGreedyFlash call
    let calldata = simulateGreedyFlashCall {
        routes: sol_routes,
        initFactors: combo.init_factors().to_vec(),
        initLosses: combo.init_losses().to_vec(),
        chunks: U256::from(combo.chunks()),
        weth,
        vault,
        slippageBips: slippage_bips,
    }
    .abi_encode();

    // Execute via revm
    let tx_env = TxEnv {
        caller: operator,
        kind: TxKind::Call(mev_contract),
        data: calldata.into(),
        value: U256::ZERO,
        gas_limit: GREEDY_GAS_LIMIT,
        gas_price: base_fee as u128,
        ..Default::default()
    };

    let mut evm = Context::mainnet()
        .with_db(cache_db)
        .modify_cfg_chained(|cfg| {
            cfg.spec = SpecId::PRAGUE;
            cfg.disable_base_fee = true;
            cfg.disable_block_gas_limit = true;
            cfg.disable_balance_check = true;
            cfg.disable_nonce_check = true;
            cfg.disable_eip3607 = true;
        })
        .modify_block_chained(|block| {
            block.number = U256::from(block_number);
            block.timestamp = U256::from(timestamp);
            block.basefee = base_fee;
            block.gas_limit = BLOCK_GAS_LIMIT;
        })
        .build_mainnet();

    let result = match evm.transact(tx_env) {
        Ok(r) => r,
        Err(e) => {
            let elapsed_ms = start.elapsed().as_millis() as u64;
            let diag = GreedyDiagnostics::new(
                routes_count,
                false,
                elapsed_ms,
                Some(format!("evm: {e}")),
                None,
                slippage_bips,
            );
            return GreedyComboResult::new(
                combo.combo_id(),
                U256::ZERO,
                String::new(),
                vec![],
                vec![],
                Some(format!("evm: {e}")),
                Some(diag),
            );
        }
    };

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let remaining_ms = ctx.remaining().map(|d| d.as_millis() as u64).unwrap_or(0);

    match result.result {
        ExecutionResult::Success { output, .. } => {
            let output_bytes = match output {
                revm::context_interface::result::Output::Call(bytes) => bytes,
                _ => {
                    let diag = GreedyDiagnostics::new(
                        routes_count,
                        false,
                        elapsed_ms,
                        Some("unexpected output type".into()),
                        Some(DeadlineTiming {
                            start: timeout_ms,
                            finish: remaining_ms,
                        }),
                        slippage_bips,
                    );
                    return GreedyComboResult::new(
                        combo.combo_id(),
                        U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        Some("unexpected output type".into()),
                        Some(diag),
                    );
                }
            };

            // Decode GreedyResult
            match simulateGreedyFlashCall::abi_decode_returns(&output_bytes) {
                Ok(decoded) => {
                    // Check contract-level error
                    if !decoded.error.is_empty() {
                        let diag = GreedyDiagnostics::new(
                            routes_count,
                            false,
                            elapsed_ms,
                            Some(decoded.error.clone()),
                            Some(DeadlineTiming {
                                start: timeout_ms,
                                finish: remaining_ms,
                            }),
                            slippage_bips,
                        );
                        return GreedyComboResult::new(
                            combo.combo_id(),
                            U256::ZERO,
                            String::new(),
                            vec![],
                            vec![],
                            Some(decoded.error),
                            Some(diag),
                        );
                    }

                    let calldata_hex =
                        format!("0x{}", alloy_primitives::hex::encode(&decoded.calldata_));
                    let diag = GreedyDiagnostics::new(
                        routes_count,
                        false,
                        elapsed_ms,
                        None,
                        Some(DeadlineTiming {
                            start: timeout_ms,
                            finish: remaining_ms,
                        }),
                        slippage_bips,
                    );
                    GreedyComboResult::new(
                        combo.combo_id(),
                        decoded.profit,
                        calldata_hex,
                        decoded.allocations,
                        decoded.amountsOut,
                        None,
                        Some(diag),
                    )
                }
                Err(e) => {
                    let diag = GreedyDiagnostics::new(
                        routes_count,
                        false,
                        elapsed_ms,
                        Some(format!("decode: {e}")),
                        Some(DeadlineTiming {
                            start: timeout_ms,
                            finish: remaining_ms,
                        }),
                        slippage_bips,
                    );
                    GreedyComboResult::new(
                        combo.combo_id(),
                        U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        Some(format!("decode: {e}")),
                        Some(diag),
                    )
                }
            }
        }
        ExecutionResult::Revert { output, .. } => {
            let reason = decode_revert_reason(&output);
            let diag = GreedyDiagnostics::new(
                routes_count,
                false,
                elapsed_ms,
                Some(reason.clone()),
                Some(DeadlineTiming {
                    start: timeout_ms,
                    finish: remaining_ms,
                }),
                slippage_bips,
            );
            GreedyComboResult::new(
                combo.combo_id(),
                U256::ZERO,
                String::new(),
                vec![],
                vec![],
                Some(reason),
                Some(diag),
            )
        }
        ExecutionResult::Halt { reason, .. } => {
            let msg = format!("halt: {reason:?}");
            let diag = GreedyDiagnostics::new(
                routes_count,
                false,
                elapsed_ms,
                Some(msg.clone()),
                Some(DeadlineTiming {
                    start: timeout_ms,
                    finish: remaining_ms,
                }),
                slippage_bips,
            );
            GreedyComboResult::new(
                combo.combo_id(),
                U256::ZERO,
                String::new(),
                vec![],
                vec![],
                Some(msg),
                Some(diag),
            )
        }
    }
}
