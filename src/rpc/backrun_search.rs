use alloy_consensus::Transaction as TxTrait;
use alloy_consensus::transaction::SignerRecoverable;
use alloy_eips::Decodable2718;
use alloy_primitives::{Address, U256};
use revm::context::TxEnv;
use revm::context_interface::result::ExecutionResult;
use revm::database::CacheDB;
use revm::primitives::{TxKind, hardfork::SpecId};
use revm::{ExecuteCommitEvm, MainBuilder, MainContext};

use super::context::SearchContext;
use super::revert::decode_revert_reason;
use super::types::{ArbRouteRequest, FlashArbRouteResult, VictimTx};

use super::BLOCK_GAS_LIMIT;

/// Result of executing a single victim transaction.
#[derive(Debug, Clone)]
pub struct VictimExecResult {
    pub success: bool,
    pub revert_reason: Option<String>,
}

/// Apply victim txs to the CacheDB (commit state changes), then search flash arbitrage.
///
/// Each victim tx is decoded from raw RLP, executed with `transact_commit()`.
/// If allow_revert=false and tx reverts, returns error for that route.
/// After all victims applied, delegates to flash_search for the arbitrage search.
pub fn search_backrun_with_provider<DB: revm::database_interface::DatabaseRef>(
    cache_db: &mut CacheDB<DB>,
    route: &ArbRouteRequest,
    victim_txs: &[VictimTx],
    strategy: super::search::SearchStrategy,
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
    // Step 1: Apply victim txs to state
    for (i, vtx) in victim_txs.iter().enumerate() {
        if ctx.is_expired() {
            return FlashArbRouteResult::new(
                route.chain_id(),
                U256::ZERO,
                String::new(),
                vec![],
                vec![],
                None,
                None,
            );
        }

        match apply_victim_tx(cache_db, vtx, block_number, timestamp, base_fee) {
            Ok(exec) => {
                if !exec.success && !vtx.allow_revert() {
                    return FlashArbRouteResult::new(
                        route.chain_id(),
                        U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        Some(format!("victim_tx[{}] reverted (allow_revert=false)", i)),
                        None,
                    );
                }
            }
            Err(e) => {
                return FlashArbRouteResult::new(
                    route.chain_id(),
                    U256::ZERO,
                    String::new(),
                    vec![],
                    vec![],
                    Some(format!("victim_tx[{}]: {}", i, e)),
                    None,
                );
            }
        }
    }

    // Step 2: Search flash arbitrage on post-victim state
    let sol_hops: Vec<super::simulator::Hop> = route
        .hops()
        .iter()
        .map(super::simulator::rpc_hop_to_sol)
        .collect();

    super::flash_search::search_route_with_provider(
        cache_db,
        route,
        &sol_hops,
        route.hi(),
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
    )
}

/// Decode and execute a single victim tx, committing state changes.
/// Returns VictimExecResult with success/revert status and optional reason.
pub fn apply_victim_tx<DB: revm::database_interface::DatabaseRef>(
    cache_db: &mut CacheDB<DB>,
    vtx: &VictimTx,
    block_number: u64,
    timestamp: u64,
    base_fee: u64,
) -> eyre::Result<VictimExecResult> {
    let envelope = alloy_consensus::TxEnvelope::decode_2718(&mut vtx.signed().as_ref())
        .map_err(|e| eyre::eyre!("decode: {e}"))?;

    let caller = envelope
        .recover_signer_unchecked()
        .map_err(|e| eyre::eyre!("recover_signer: {e}"))?;

    let tx_env = TxEnv {
        caller,
        kind: match envelope.to() {
            Some(to) => TxKind::Call(to),
            None => TxKind::Create,
        },
        data: alloy_primitives::Bytes::from(envelope.input().to_vec()),
        value: envelope.value(),
        gas_limit: envelope.gas_limit(),
        gas_price: u128::from(base_fee),
        nonce: envelope.nonce(),
        ..Default::default()
    };

    // Ensure sender account exists with enough ETH for gas
    let needed_balance = U256::from(envelope.gas_limit()) * U256::from(base_fee) + envelope.value();
    let account = cache_db.cache.accounts.entry(caller).or_default();
    if account.info.balance < needed_balance {
        account.info.balance = needed_balance;
    }
    // Mark as non-empty EOA
    if account.info.nonce == 0 {
        account.info.nonce = envelope.nonce();
    }

    // AUDIT-012: disable_nonce_check required — victim TXs execute in modified state where
    // prior TXs may have incremented nonces. Without this, sequential victims with same
    // sender would fail nonce validation.
    let mut evm = revm::Context::mainnet()
        .with_db(&mut *cache_db)
        .modify_cfg_chained(|cfg| {
            cfg.spec = SpecId::PRAGUE;
            cfg.disable_base_fee = true;
            cfg.disable_balance_check = true;
            cfg.disable_nonce_check = true;
            cfg.disable_eip3607 = true;
        })
        .modify_block_chained(|block| {
            block.gas_limit = BLOCK_GAS_LIMIT;
            block.number = U256::from(block_number);
            block.timestamp = U256::from(timestamp);
            block.basefee = base_fee;
        })
        .build_mainnet();

    let result = evm
        .transact_commit(tx_env)
        .map_err(|e| eyre::eyre!("transact_commit: {e}"))?;

    match result {
        ExecutionResult::Success { .. } => Ok(VictimExecResult {
            success: true,
            revert_reason: None,
        }),
        ExecutionResult::Revert { output, .. } => {
            let reason = decode_revert_reason(&output);
            tracing::debug!(
                caller = %caller,
                reason = %reason,
                "victim tx reverted"
            );
            Ok(VictimExecResult {
                success: false,
                revert_reason: Some(reason),
            })
        }
        ExecutionResult::Halt { reason, .. } => {
            tracing::debug!(caller = %caller, ?reason, "victim tx halted");
            Ok(VictimExecResult {
                success: false,
                revert_reason: Some(format!("HALT:{reason:?}")),
            })
        }
    }
}
