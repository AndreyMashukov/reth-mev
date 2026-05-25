use std::time::Instant;

use alloy_primitives::U256;
use jsonrpsee::core::RpcResult;
use jsonrpsee::tracing::{debug, info, warn};
use jsonrpsee::types::ErrorObjectOwned;
use rayon::prelude::*;
use reth_provider::HeaderProvider;
use reth_revm::database::StateProviderDatabase;
use reth_storage_api::StateProviderFactory;
use revm::context::TxEnv;
use revm::context_interface::result::ExecutionResult;
use revm::database::CacheDB;
use revm::primitives::{TxKind, hardfork::SpecId};
use revm::{ExecuteCommitEvm, ExecuteEvm, InspectEvm, MainBuilder, MainContext};
use revm_inspectors::access_list::AccessListInspector;

use super::base_fee::calc_next_base_fee;
use super::context::SearchContext;
use super::mev_api::MevApiServer;
use super::types::*;

/// Default gas limit for access list simulation when caller doesn't specify.
const ACCESS_LIST_GAS_LIMIT: u64 = 10_000_000;
/// Block gas limit for access list simulation — large enough to not interfere.
const ACCESS_LIST_BLOCK_GAS_LIMIT: u64 = 100_000_000;

/// Resolved block context — all fields required, no fallbacks.
///
/// Two distinct concepts:
/// - `state_block` — which block's state (storage slots, balances) to load from DB.
///   Always uses `history_by_block_number(n)`.
/// - `block_number`, `timestamp`, `base_fee` — what the EVM sees during execution
///   (NUMBER, TIMESTAMP, BASEFEE opcodes). This is the block environment for the contract.
pub(super) struct BlockContext {
    pub(super) block_number: u64,
    pub(super) timestamp: u64,
    pub(super) base_fee: u64,
    /// Which block's state to load via history_by_block_number.
    pub(super) state_block: u64,
}

/// Require all BlockOverride fields — bot always knows the correct values.
/// RPC is dumb, bot is smart: never guess or compute defaults.
pub(super) fn require_block_context(
    state_block: u64,
    block_override: Option<&BlockOverride>,
) -> Result<BlockContext, ErrorObjectOwned> {
    let bo = block_override.ok_or_else(|| internal_err("blockOverride is required"))?;
    let target_block = bo
        .block_number
        .ok_or_else(|| internal_err("blockOverride.blockNumber is required"))?;
    let timestamp = bo
        .timestamp
        .ok_or_else(|| internal_err("blockOverride.timestamp is required"))?;
    let base_fee = bo
        .base_fee
        .ok_or_else(|| internal_err("blockOverride.baseFee is required"))?;

    Ok(BlockContext {
        block_number: target_block,
        timestamp,
        base_fee,
        state_block,
    })
}

pub struct MevHandler<Provider> {
    provider: Provider,
}

impl<Provider> MevHandler<Provider> {
    pub fn new(provider: Provider) -> Self {
        Self { provider }
    }
}

fn internal_err(msg: impl Into<String>) -> ErrorObjectOwned {
    ErrorObjectOwned::owned(-32000, msg.into(), None::<()>)
}

impl<Provider> MevApiServer for MevHandler<Provider>
where
    Provider: HeaderProvider + StateProviderFactory + Clone + Send + Sync + 'static,
{
    fn search_flash_arbitrage(
        &self,
        req: SearchFlashArbitrageRequest,
    ) -> RpcResult<SearchFlashArbitrageResponse> {
        let start = Instant::now();
        let route_count = req.routes().len();
        let threads = req.threads() as usize;
        let timeout_ms = req.timeout_ms();
        debug!(
            target: "mev::rpc",
            routes = route_count,
            threads,
            timeout_ms,
            "searchFlashArbitrage request"
        );

        let blk = require_block_context(req.state_block(), req.block_override())?;
        let search_ctx = SearchContext::with_timeout(timeout_ms);

        let threads = if threads > 0 {
            threads
        } else {
            std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(4)
        };
        let strategy = req.strategy();
        let operator = req.operator();
        let vault = req.vault();
        let mev_contract = req.mev_contract();
        let weth = req.weth();
        let slippage_bips = req.slippage_bips();
        let state_overrides = req.state_overrides().clone();
        let state_block = blk.state_block;
        let routes = req.into_routes();

        // Per-route parallel search: each thread opens its own MDBX read tx.
        // Like eth_simulateV1 — isolated State per thread, no shared cache.
        // Deadline cuts search short → MDBX read tx released faster.
        let results: Vec<FlashArbRouteResult> = routes
            .par_iter()
            .map(|route| {
                // Deadline expired — skip route silently (not an error).
                // Bot takes whatever profitable results were found.
                if search_ctx.is_expired() {
                    return FlashArbRouteResult::new(
                        route.chain_id(),
                        alloy_primitives::U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        None,
                        None,
                    );
                }

                // Each route gets its own StateProvider → own MDBX read tx
                let state = match self.provider.history_by_block_number(state_block) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!(
                            target: "mev::rpc",
                            chain_id = route.chain_id(),
                            error = %e,
                            "searchFlashArbitrage state_provider error"
                        );
                        return FlashArbRouteResult::new(
                            route.chain_id(),
                            alloy_primitives::U256::ZERO,
                            String::new(),
                            vec![],
                            vec![],
                            Some(format!("state_provider: {e}")),
                            None,
                        );
                    }
                };

                let mut cache_db = CacheDB::new(StateProviderDatabase::new(state));
                if let Err(e) = super::execute_sim::apply_overrides(&mut cache_db, &state_overrides)
                {
                    return FlashArbRouteResult::new(
                        route.chain_id(),
                        alloy_primitives::U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        Some(format!("overrides: {e}")),
                        None,
                    );
                }

                let sol_hops: Vec<super::simulator::Hop> = route
                    .hops()
                    .iter()
                    .map(super::simulator::rpc_hop_to_sol)
                    .collect();

                super::flash_search::search_route_with_provider(
                    &mut cache_db,
                    route,
                    &sol_hops,
                    route.hi(),
                    strategy,
                    operator,
                    vault,
                    mev_contract,
                    weth,
                    blk.block_number,
                    blk.timestamp,
                    blk.base_fee,
                    &search_ctx,
                    slippage_bips,
                )
                // MDBX read tx drops here when `cache_db` goes out of scope
            })
            .collect();

        let elapsed = start.elapsed();
        let errors = results.iter().filter(|r| r.error().is_some()).count();
        let profitable = results
            .iter()
            .filter(|r| r.best_amount_profit() > alloy_primitives::U256::ZERO)
            .count();
        let zero_no_error = results
            .iter()
            .filter(|r| r.best_amount_profit().is_zero() && r.error().is_none())
            .count();

        info!(
            target: "mev::rpc",
            routes = route_count,
            threads,
            profitable,
            errors,
            strategy = ?strategy,
            block = blk.block_number,
            timeout_ms,
            elapsed_ms = elapsed.as_millis() as u64,
            "searchFlashArbitrage done"
        );

        for r in &results {
            if let Some(err) = r.error() {
                debug!(
                    target: "mev::rpc",
                    chain_id = r.chain_id(),
                    error = %err,
                    "searchFlashArbitrage route error"
                );
            } else if r.best_amount_profit() > alloy_primitives::U256::ZERO {
                info!(
                    target: "mev::rpc",
                    chain_id = r.chain_id(),
                    profit = %r.best_amount_profit(),
                    calldata_len = r.calldata().len(),
                    "searchFlashArbitrage profitable route"
                );
            }
        }

        super::metrics::record_batch(start, results.len(), errors, profitable, zero_no_error);

        Ok(SearchFlashArbitrageResponse::new(results))
    }

    fn search_pool_sandwich(
        &self,
        req: SearchPoolSandwichRequest,
    ) -> RpcResult<SearchPoolSandwichResponse> {
        let start = std::time::Instant::now();
        let candidate_count = req.candidates().len();
        debug!(
            target: "mev::rpc",
            candidates = candidate_count,
            "searchPoolSandwich request"
        );

        let ctx = require_block_context(req.state_block(), req.block_override())?;
        let strategy = req.strategy();

        let results: Vec<PoolSandwichResult> = req
            .candidates()
            .par_iter()
            .enumerate()
            .map(|(i, candidate)| {
                let state = match self.provider.history_by_block_number(ctx.state_block) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!(
                            target: "mev::rpc",
                            index = i,
                            error = %e,
                            "searchPoolSandwich state_provider error"
                        );
                        return PoolSandwichResult::new(
                            i,
                            alloy_primitives::U256::ZERO,
                            alloy_primitives::U256::ZERO,
                            Some(format!("state_provider: {e}")),
                        );
                    }
                };
                super::sandwich_sim::search_pool_sandwich(
                    &*state,
                    i,
                    candidate,
                    req.max_front_run(),
                    req.strategy(),
                    req.simulator_address(),
                    req.weth(),
                    req.state_overrides(),
                    ctx.block_number,
                    ctx.timestamp,
                    ctx.base_fee,
                )
            })
            .collect();

        let elapsed = start.elapsed();
        let errors = results.iter().filter(|r| r.error().is_some()).count();
        let profitable = results
            .iter()
            .filter(|r| r.best_profit() > alloy_primitives::U256::ZERO)
            .count();

        info!(
            target: "mev::rpc",
            candidates = candidate_count,
            profitable,
            errors,
            strategy = ?strategy,
            block = ctx.block_number,
            elapsed_ms = elapsed.as_millis() as u64,
            "searchPoolSandwich done"
        );

        super::metrics::record_pool_sandwich_batch(start, results.len(), errors);

        Ok(SearchPoolSandwichResponse::new(results))
    }

    fn next_base_fee(&self, req: NextBaseFeeRequest) -> RpcResult<NextBaseFeeResponse> {
        use alloy_consensus::BlockHeader;

        let header = self
            .provider
            .header_by_number(req.state_block())
            .map_err(|e| internal_err(format!("header_by_number: {e}")))?
            .ok_or_else(|| internal_err(format!("block header {} not found", req.state_block())))?;

        let base_fee = header
            .base_fee_per_gas()
            .ok_or_else(|| internal_err("block has no baseFeePerGas (pre-London?)"))?;

        let next = calc_next_base_fee(base_fee, header.gas_used(), header.gas_limit());

        Ok(NextBaseFeeResponse::new(next, req.state_block()))
    }

    fn create_access_list(
        &self,
        req: CreateAccessListRequest,
    ) -> RpcResult<CreateAccessListResponse> {
        let start = Instant::now();
        let blk = require_block_context(req.state_block(), req.block_override())?;

        let tx = req.tx();
        let caller = tx.from.unwrap_or_default();
        let to = tx.to.and_then(|t| t.to().copied());
        let value = tx.value.unwrap_or_default();
        let input = tx.input.clone().into_input().unwrap_or_default();
        let gas_limit = tx.gas.unwrap_or(ACCESS_LIST_GAS_LIMIT);
        let gas_price = tx.max_fee_per_gas.unwrap_or(blk.base_fee as u128);
        let gas_priority_fee = tx.max_priority_fee_per_gas;

        let tx_kind = match to {
            Some(addr) => TxKind::Call(addr),
            None => TxKind::Create,
        };

        let build_tx_env =
            |data: alloy_primitives::Bytes, al: Option<alloy_eips::eip2930::AccessList>| -> TxEnv {
                let mut env = TxEnv {
                    caller,
                    kind: tx_kind,
                    data,
                    value,
                    gas_limit,
                    gas_price,
                    gas_priority_fee,
                    ..Default::default()
                };
                if let Some(list) = al {
                    env.access_list = list.into();
                }
                env
            };

        let load_state =
            |label: &str| -> Result<CacheDB<StateProviderDatabase<_>>, ErrorObjectOwned> {
                let state = self
                    .provider
                    .history_by_block_number(blk.state_block)
                    .map_err(|e| internal_err(format!("state_provider {label}: {e}")))?;
                let mut db = CacheDB::new(StateProviderDatabase::new(state));
                super::execute_sim::apply_overrides(&mut db, req.state_overrides())
                    .map_err(|e| internal_err(format!("overrides {label}: {e}")))?;
                Ok(db)
            };

        // --- Pass 1: collect access list with inspector ---
        let mut cache_db_1 = load_state("pass1")?;

        // Seed with from+to so they appear in touched_slots (not excluded)
        let initial_al = alloy_rpc_types_eth::AccessList::from(
            [caller, to.unwrap_or_default()]
                .iter()
                .map(|&addr| alloy_rpc_types_eth::AccessListItem {
                    address: addr,
                    storage_keys: vec![],
                })
                .collect::<Vec<_>>(),
        );
        let inspector = AccessListInspector::new(initial_al);

        let mut evm_1 = revm::Context::mainnet()
            .with_db(&mut cache_db_1)
            .modify_cfg_chained(|cfg| {
                cfg.spec = SpecId::PRAGUE;
                cfg.disable_base_fee = true;
                cfg.disable_block_gas_limit = true;
            })
            .modify_block_chained(|block| {
                block.number = U256::from(blk.block_number);
                block.timestamp = U256::from(blk.timestamp);
                block.basefee = blk.base_fee;
                block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
            })
            .build_mainnet_with_inspector(inspector);

        // CRITICAL: inspect_tx (not transact) — fires inspector hooks (step/call)
        // so AccessListInspector captures SLOAD/SSTORE → storage slots.
        // transact() from ExecuteEvm skips inspector entirely → 0 slots.
        let result_1 = evm_1
            .inspect_tx(build_tx_env(input.clone(), None))
            .map_err(|e| internal_err(format!("pass1 inspect_tx: {e}")))?;

        let access_list = evm_1.inspector.into_access_list();

        // MEV.huff must succeed — revert means chain isn't actually profitable
        require_success(&result_1.result, "pass1")?;

        // --- Pass 2: transact with access list to get accurate gas ---
        let mut cache_db_2 = load_state("pass2")?;

        let mut evm_2 = revm::Context::mainnet()
            .with_db(&mut cache_db_2)
            .modify_cfg_chained(|cfg| {
                cfg.spec = SpecId::PRAGUE;
                cfg.disable_base_fee = true;
                cfg.disable_block_gas_limit = true;
            })
            .modify_block_chained(|block| {
                block.number = U256::from(blk.block_number);
                block.timestamp = U256::from(blk.timestamp);
                block.basefee = blk.base_fee;
                block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
            })
            .build_mainnet();

        let result_2 = evm_2
            .transact(build_tx_env(input, Some(access_list.clone())))
            .map_err(|e| internal_err(format!("pass2 transact: {e}")))?;

        require_success(&result_2.result, "pass2")?;

        let gas_used = result_2.result.gas_used();
        let slots: usize = access_list
            .0
            .iter()
            .map(|item| item.storage_keys.len())
            .sum();
        info!(
            target: "mev::rpc",
            addresses = access_list.0.len(),
            slots,
            gas_used,
            block = blk.block_number,
            elapsed_ms = start.elapsed().as_millis() as u64,
            "createAccessList done"
        );

        Ok(CreateAccessListResponse::new(access_list, gas_used))
    }

    fn simulate_backrun(&self, req: SimulateBackrunRequest) -> RpcResult<SimulateBackrunResponse> {
        let start = Instant::now();
        let route_count = req.routes().len();
        let victim_count = req.victim_txs().len();
        let threads = req.threads() as usize;
        let timeout_ms = req.timeout_ms();
        debug!(
            target: "mev::rpc",
            routes = route_count,
            victims = victim_count,
            threads,
            timeout_ms,
            "simulateBackrun request"
        );

        let blk = require_block_context(req.state_block(), req.block_override())?;
        let search_ctx = SearchContext::with_timeout(timeout_ms);

        let threads = if threads > 0 {
            threads
        } else {
            std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(4)
        };
        let strategy = req.strategy();
        let operator = req.operator();
        let vault = req.vault();
        let mev_contract = req.mev_contract();
        let weth = req.weth();
        let slippage_bips = req.slippage_bips();
        let state_overrides = req.state_overrides().clone();
        let state_block = blk.state_block;
        let victim_txs = req.victim_txs().to_vec();
        let routes = req.into_routes();

        // Per-route parallel search: each thread opens its own MDBX read tx,
        // applies victim txs to get post-victim state, then searches arbitrage.
        let results: Vec<FlashArbRouteResult> = routes
            .par_iter()
            .map(|route| {
                if search_ctx.is_expired() {
                    return FlashArbRouteResult::new(
                        route.chain_id(),
                        alloy_primitives::U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        None,
                        None,
                    );
                }

                let state = match self.provider.history_by_block_number(state_block) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!(
                            target: "mev::rpc",
                            chain_id = route.chain_id(),
                            error = %e,
                            "simulateBackrun state_provider error"
                        );
                        return FlashArbRouteResult::new(
                            route.chain_id(),
                            alloy_primitives::U256::ZERO,
                            String::new(),
                            vec![],
                            vec![],
                            Some(format!("state_provider: {e}")),
                            None,
                        );
                    }
                };

                let mut cache_db = CacheDB::new(StateProviderDatabase::new(state));
                if let Err(e) = super::execute_sim::apply_overrides(&mut cache_db, &state_overrides)
                {
                    return FlashArbRouteResult::new(
                        route.chain_id(),
                        alloy_primitives::U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        Some(format!("overrides: {e}")),
                        None,
                    );
                }

                // Apply victim txs first, then search arbitrage on post-victim state
                super::backrun_search::search_backrun_with_provider(
                    &mut cache_db,
                    route,
                    &victim_txs,
                    strategy,
                    operator,
                    vault,
                    mev_contract,
                    weth,
                    blk.block_number,
                    blk.timestamp,
                    blk.base_fee,
                    &search_ctx,
                    slippage_bips,
                )
            })
            .collect();

        let elapsed = start.elapsed();
        let errors = results.iter().filter(|r| r.error().is_some()).count();
        let profitable = results
            .iter()
            .filter(|r| r.best_amount_profit() > alloy_primitives::U256::ZERO)
            .count();
        let zero_no_error = results
            .iter()
            .filter(|r| r.best_amount_profit().is_zero() && r.error().is_none())
            .count();

        info!(
            target: "mev::rpc",
            routes = route_count,
            victims = victim_count,
            threads,
            profitable,
            errors,
            strategy = ?strategy,
            block = blk.block_number,
            timeout_ms,
            elapsed_ms = elapsed.as_millis() as u64,
            "simulateBackrun done"
        );

        for r in &results {
            if let Some(err) = r.error() {
                debug!(
                    target: "mev::rpc",
                    chain_id = r.chain_id(),
                    error = %err,
                    "simulateBackrun route error"
                );
            } else if r.best_amount_profit() > alloy_primitives::U256::ZERO {
                info!(
                    target: "mev::rpc",
                    chain_id = r.chain_id(),
                    profit = %r.best_amount_profit(),
                    calldata_len = r.calldata().len(),
                    "simulateBackrun profitable route"
                );
            }
        }

        super::metrics::record_backrun_batch(
            start,
            results.len(),
            errors,
            profitable,
            zero_no_error,
        );

        Ok(SimulateBackrunResponse::new(results))
    }

    fn backrun_create_access_list(
        &self,
        req: BackrunCreateAccessListRequest,
    ) -> RpcResult<CreateAccessListResponse> {
        let start = Instant::now();
        let victim_count = req.victim_txs().len();
        let blk = require_block_context(req.state_block(), req.block_override())?;

        debug!(
            target: "mev::rpc",
            victims = victim_count,
            block = blk.block_number,
            "backrunCreateAccessList request"
        );

        let tx = req.tx();
        let caller = tx.from.unwrap_or_default();
        let to = tx.to.and_then(|t| t.to().copied());
        let value = tx.value.unwrap_or_default();
        let input = tx.input.clone().into_input().unwrap_or_default();
        let gas_limit = tx.gas.unwrap_or(ACCESS_LIST_GAS_LIMIT);
        let gas_price = tx.max_fee_per_gas.unwrap_or(blk.base_fee as u128);
        let gas_priority_fee = tx.max_priority_fee_per_gas;

        let tx_kind = match to {
            Some(addr) => TxKind::Call(addr),
            None => TxKind::Create,
        };

        let build_tx_env =
            |data: alloy_primitives::Bytes, al: Option<alloy_eips::eip2930::AccessList>| -> TxEnv {
                let mut env = TxEnv {
                    caller,
                    kind: tx_kind,
                    data,
                    value,
                    gas_limit,
                    gas_price,
                    gas_priority_fee,
                    ..Default::default()
                };
                if let Some(list) = al {
                    env.access_list = list.into();
                }
                env
            };

        let victim_txs = req.victim_txs();

        // Load state, apply overrides, then apply victim txs (committed to state).
        let load_state_with_victims =
            |label: &str| -> Result<CacheDB<StateProviderDatabase<_>>, ErrorObjectOwned> {
                let state = self
                    .provider
                    .history_by_block_number(blk.state_block)
                    .map_err(|e| internal_err(format!("state_provider {label}: {e}")))?;
                let mut db = CacheDB::new(StateProviderDatabase::new(state));
                super::execute_sim::apply_overrides(&mut db, req.state_overrides())
                    .map_err(|e| internal_err(format!("overrides {label}: {e}")))?;

                // Apply victim txs to get post-victim state
                for (i, vtx) in victim_txs.iter().enumerate() {
                    match super::backrun_search::apply_victim_tx(
                        &mut db,
                        vtx,
                        blk.block_number,
                        blk.timestamp,
                        blk.base_fee,
                    ) {
                        Ok(exec) => {
                            if !exec.success && !vtx.allow_revert() {
                                return Err(internal_err(format!(
                                    "{label}: victim_tx[{i}] reverted (allow_revert=false)"
                                )));
                            }
                        }
                        Err(e) => {
                            return Err(internal_err(format!("{label}: victim_tx[{i}]: {e}")));
                        }
                    }
                }
                Ok(db)
            };

        // --- Pass 1: collect access list with inspector on post-victim state ---
        let mut cache_db_1 = load_state_with_victims("pass1")?;

        let initial_al = alloy_rpc_types_eth::AccessList::from(
            [caller, to.unwrap_or_default()]
                .iter()
                .map(|&addr| alloy_rpc_types_eth::AccessListItem {
                    address: addr,
                    storage_keys: vec![],
                })
                .collect::<Vec<_>>(),
        );
        let inspector = AccessListInspector::new(initial_al);

        let mut evm_1 = revm::Context::mainnet()
            .with_db(&mut cache_db_1)
            .modify_cfg_chained(|cfg| {
                cfg.spec = SpecId::PRAGUE;
                cfg.disable_base_fee = true;
                cfg.disable_balance_check = true;
                cfg.disable_block_gas_limit = true;
                cfg.disable_nonce_check = true;
                cfg.disable_eip3607 = true;
            })
            .modify_block_chained(|block| {
                block.number = U256::from(blk.block_number);
                block.timestamp = U256::from(blk.timestamp);
                block.basefee = blk.base_fee;
                block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
            })
            .build_mainnet_with_inspector(inspector);

        // inspect_tx fires AccessListInspector hooks to capture storage slots
        let result_1 = evm_1
            .inspect_tx(build_tx_env(input.clone(), None))
            .map_err(|e| internal_err(format!("pass1 inspect_tx: {e}")))?;

        let access_list = evm_1.inspector.into_access_list();
        require_success(&result_1.result, "pass1")?;

        // --- Pass 2: transact with access list on post-victim state for accurate gas ---
        let mut cache_db_2 = load_state_with_victims("pass2")?;

        let mut evm_2 = revm::Context::mainnet()
            .with_db(&mut cache_db_2)
            .modify_cfg_chained(|cfg| {
                cfg.spec = SpecId::PRAGUE;
                cfg.disable_base_fee = true;
                cfg.disable_balance_check = true;
                cfg.disable_block_gas_limit = true;
                cfg.disable_nonce_check = true;
                cfg.disable_eip3607 = true;
            })
            .modify_block_chained(|block| {
                block.number = U256::from(blk.block_number);
                block.timestamp = U256::from(blk.timestamp);
                block.basefee = blk.base_fee;
                block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
            })
            .build_mainnet();

        let result_2 = evm_2
            .transact(build_tx_env(input, Some(access_list.clone())))
            .map_err(|e| internal_err(format!("pass2 transact: {e}")))?;

        require_success(&result_2.result, "pass2")?;

        let gas_used = result_2.result.gas_used();
        let slots: usize = access_list
            .0
            .iter()
            .map(|item| item.storage_keys.len())
            .sum();
        info!(
            target: "mev::rpc",
            victims = victim_count,
            addresses = access_list.0.len(),
            slots,
            gas_used,
            block = blk.block_number,
            elapsed_ms = start.elapsed().as_millis() as u64,
            "backrunCreateAccessList done"
        );

        super::metrics::record_backrun_access_list(start);

        Ok(CreateAccessListResponse::new(access_list, gas_used))
    }

    fn search_sandwich(&self, req: SearchSandwichRequest) -> RpcResult<SearchSandwichResponse> {
        let start = Instant::now();
        let route_count = req.routes().len();
        let timeout_ms = req.timeout_ms();
        debug!(
            target: "mev::rpc",
            routes = route_count,
            timeout_ms,
            "searchSandwich request"
        );

        let blk = require_block_context(req.state_block(), req.block_override())?;
        let search_ctx = SearchContext::with_timeout(timeout_ms);

        let strategy = req.strategy();
        let operator = req.operator();
        let vault = req.vault();
        let mev_contract = req.mev_contract();
        let slippage_bips = req.slippage_bips();
        let state_overrides = req.state_overrides().clone();
        let state_block = blk.state_block;
        let routes = req.into_routes();

        // Sequential per-route: each eval step creates its own fresh CacheDB
        // (frontrun COMMIT → victims COMMIT → backrun NON-COMMIT).
        let results: Vec<SandwichRouteResult> = routes
            .iter()
            .map(|route| {
                if search_ctx.is_expired() {
                    return SandwichRouteResult::empty(route.chain_id());
                }

                let state = match self.provider.history_by_block_number(state_block) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!(
                            target: "mev::rpc",
                            chain_id = route.chain_id(),
                            error = %e,
                            "searchSandwich state_provider error"
                        );
                        return SandwichRouteResult::with_error(
                            route.chain_id(),
                            format!("state_provider: {e}"),
                        );
                    }
                };

                let sol_hops: Vec<super::simulator::Hop> = route
                    .hops()
                    .iter()
                    .map(super::simulator::rpc_hop_to_sol)
                    .collect();

                super::sandwich_search::search_sandwich(
                    &*state,
                    route,
                    &sol_hops,
                    strategy,
                    operator,
                    vault,
                    mev_contract,
                    &state_overrides,
                    blk.block_number,
                    blk.timestamp,
                    blk.base_fee,
                    &search_ctx,
                    slippage_bips,
                )
            })
            .collect();

        let elapsed = start.elapsed();
        let errors = results.iter().filter(|r| r.error().is_some()).count();
        let profitable = results
            .iter()
            .filter(|r| r.front_profit() > U256::ZERO || r.back_profit() > U256::ZERO)
            .count();

        info!(
            target: "mev::rpc",
            routes = route_count,
            profitable,
            errors,
            strategy = ?strategy,
            block = blk.block_number,
            timeout_ms,
            elapsed_ms = elapsed.as_millis() as u64,
            "searchSandwich done"
        );

        for r in &results {
            if let Some(err) = r.error() {
                debug!(
                    target: "mev::rpc",
                    chain_id = r.chain_id(),
                    error = %err,
                    "searchSandwich route error"
                );
            } else if r.front_profit() > U256::ZERO || r.back_profit() > U256::ZERO {
                info!(
                    target: "mev::rpc",
                    chain_id = r.chain_id(),
                    front_profit = %r.front_profit(),
                    back_profit = %r.back_profit(),
                    "searchSandwich profitable route"
                );
            }
        }

        Ok(SearchSandwichResponse::new(results))
    }

    fn sandwich_access_list(
        &self,
        req: SandwichAccessListRequest,
    ) -> RpcResult<SandwichAccessListResponse> {
        let start = Instant::now();
        let victim_count = req.victim_txs().len();
        let blk = require_block_context(req.state_block(), req.block_override())?;

        debug!(
            target: "mev::rpc",
            victims = victim_count,
            block = blk.block_number,
            "sandwichAccessList request"
        );

        // Extract front tx fields (same pattern as create_access_list handler)
        let front_caller = req.front_tx().from.unwrap_or_default();
        let front_to = req.front_tx().to.and_then(|t| t.to().copied());
        let front_value = req.front_tx().value.unwrap_or_default();
        let front_input = req
            .front_tx()
            .input
            .clone()
            .into_input()
            .unwrap_or_default();
        let front_gas_price = req
            .front_tx()
            .max_fee_per_gas
            .unwrap_or(blk.base_fee as u128);
        let front_gas_priority_fee = req.front_tx().max_priority_fee_per_gas;
        let front_kind = match front_to {
            Some(addr) => TxKind::Call(addr),
            None => TxKind::Create,
        };

        // Extract back tx fields
        let back_caller = req.back_tx().from.unwrap_or_default();
        let back_to = req.back_tx().to.and_then(|t| t.to().copied());
        let back_value = req.back_tx().value.unwrap_or_default();
        let back_input = req.back_tx().input.clone().into_input().unwrap_or_default();
        let back_gas_price = req
            .back_tx()
            .max_fee_per_gas
            .unwrap_or(blk.base_fee as u128);
        let back_gas_priority_fee = req.back_tx().max_priority_fee_per_gas;
        let back_kind = match back_to {
            Some(addr) => TxKind::Call(addr),
            None => TxKind::Create,
        };

        let front_calldata = front_input;
        let back_calldata = back_input;
        let victim_txs = req.victim_txs();

        let build_front_tx =
            |data: alloy_primitives::Bytes, al: Option<alloy_eips::eip2930::AccessList>| -> TxEnv {
                let mut env = TxEnv {
                    caller: front_caller,
                    kind: front_kind,
                    data,
                    value: front_value,
                    gas_limit: ACCESS_LIST_GAS_LIMIT,
                    gas_price: front_gas_price,
                    gas_priority_fee: front_gas_priority_fee,
                    ..Default::default()
                };
                if let Some(list) = al {
                    env.access_list = list.into();
                }
                env
            };

        let build_back_tx =
            |data: alloy_primitives::Bytes, al: Option<alloy_eips::eip2930::AccessList>| -> TxEnv {
                let mut env = TxEnv {
                    caller: back_caller,
                    kind: back_kind,
                    data,
                    value: back_value,
                    gas_limit: ACCESS_LIST_GAS_LIMIT,
                    gas_price: back_gas_price,
                    gas_priority_fee: back_gas_priority_fee,
                    ..Default::default()
                };
                if let Some(list) = al {
                    env.access_list = list.into();
                }
                env
            };

        let initial_al = alloy_rpc_types_eth::AccessList::from(
            [front_caller, front_to.unwrap_or_default()]
                .iter()
                .map(|&addr| alloy_rpc_types_eth::AccessListItem {
                    address: addr,
                    storage_keys: vec![],
                })
                .collect::<Vec<_>>(),
        );

        // --- Pass 1: collect access lists ---
        let state_1 = self
            .provider
            .history_by_block_number(blk.state_block)
            .map_err(|e| internal_err(format!("state_provider pass1: {e}")))?;
        let mut cache_db_1 = CacheDB::new(StateProviderDatabase::new(state_1));
        super::execute_sim::apply_overrides(&mut cache_db_1, req.state_overrides())
            .map_err(|e| internal_err(format!("overrides pass1: {e}")))?;

        // AUDIT-012: ALL EVM contexts in sandwich_access_list MUST have disable_nonce_check=true.
        // Front TX increments operator nonce from 0→1. Without disabled check, back TX with
        // nonce=0 fails: "nonce 0 too low, expected 1". Same applies to victim TXs between
        // front and back. See: sandwich_search.rs already uses disable_nonce_check=true.

        // Pass 1a: front with inspector
        let front_access_list = {
            let front_inspector = AccessListInspector::new(initial_al.clone());
            let mut evm = revm::Context::mainnet()
                .with_db(&mut cache_db_1)
                .modify_cfg_chained(|cfg| {
                    cfg.spec = SpecId::PRAGUE;
                    cfg.disable_base_fee = true;
                    cfg.disable_block_gas_limit = true;
                    cfg.disable_nonce_check = true;
                    cfg.disable_eip3607 = true;
                })
                .modify_block_chained(|block| {
                    block.number = U256::from(blk.block_number);
                    block.timestamp = U256::from(blk.timestamp);
                    block.basefee = blk.base_fee;
                    block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
                })
                .build_mainnet_with_inspector(front_inspector);

            // inspect_tx fires AccessListInspector hooks to capture storage slots
            let result = evm
                .inspect_tx(build_front_tx(front_calldata.clone(), None))
                .map_err(|e| internal_err(format!("pass1 front inspect_tx: {e}")))?;
            let al = evm.inspector.into_access_list();
            require_success(&result.result, "pass1 front")?;
            al
        };

        // Commit front to state
        {
            let mut evm = revm::Context::mainnet()
                .with_db(&mut cache_db_1)
                .modify_cfg_chained(|cfg| {
                    cfg.spec = SpecId::PRAGUE;
                    cfg.disable_base_fee = true;
                    cfg.disable_balance_check = true;
                    cfg.disable_block_gas_limit = true;
                    cfg.disable_nonce_check = true;
                    cfg.disable_eip3607 = true;
                })
                .modify_block_chained(|block| {
                    block.number = U256::from(blk.block_number);
                    block.timestamp = U256::from(blk.timestamp);
                    block.basefee = blk.base_fee;
                    block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
                })
                .build_mainnet();
            let result = evm
                .transact_commit(build_front_tx(front_calldata.clone(), None))
                .map_err(|e| internal_err(format!("pass1 front commit: {e}")))?;
            require_success(&result, "pass1 front commit")?;
        }

        // Commit victim txs
        for (i, vtx) in victim_txs.iter().enumerate() {
            match super::backrun_search::apply_victim_tx(
                &mut cache_db_1,
                vtx,
                blk.block_number,
                blk.timestamp,
                blk.base_fee,
            ) {
                Ok(exec) => {
                    if !exec.success && !vtx.allow_revert() {
                        return Err(internal_err(format!(
                            "pass1: victim_tx[{i}] reverted (allow_revert=false)"
                        )));
                    }
                }
                Err(e) => {
                    return Err(internal_err(format!("pass1: victim_tx[{i}]: {e}")));
                }
            }
        }

        // Pass 1b: back with inspector on post-front-post-victim state
        let back_access_list = {
            let back_inspector = AccessListInspector::new(initial_al);
            let mut evm = revm::Context::mainnet()
                .with_db(&mut cache_db_1)
                .modify_cfg_chained(|cfg| {
                    cfg.spec = SpecId::PRAGUE;
                    cfg.disable_base_fee = true;
                    cfg.disable_block_gas_limit = true;
                    cfg.disable_nonce_check = true;
                    cfg.disable_eip3607 = true;
                })
                .modify_block_chained(|block| {
                    block.number = U256::from(blk.block_number);
                    block.timestamp = U256::from(blk.timestamp);
                    block.basefee = blk.base_fee;
                    block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
                })
                .build_mainnet_with_inspector(back_inspector);

            // inspect_tx fires AccessListInspector hooks to capture storage slots
            let result = evm
                .inspect_tx(build_back_tx(back_calldata.clone(), None))
                .map_err(|e| internal_err(format!("pass1 back inspect_tx: {e}")))?;
            let al = evm.inspector.into_access_list();
            require_success(&result.result, "pass1 back")?;
            al
        };

        // --- Pass 2: validate with access lists applied ---
        let state_2 = self
            .provider
            .history_by_block_number(blk.state_block)
            .map_err(|e| internal_err(format!("state_provider pass2: {e}")))?;
        let mut cache_db_2 = CacheDB::new(StateProviderDatabase::new(state_2));
        super::execute_sim::apply_overrides(&mut cache_db_2, req.state_overrides())
            .map_err(|e| internal_err(format!("overrides pass2: {e}")))?;

        // Pass 2a: front with access list → gas measurement
        let front_gas_used = {
            let mut evm = revm::Context::mainnet()
                .with_db(&mut cache_db_2)
                .modify_cfg_chained(|cfg| {
                    cfg.spec = SpecId::PRAGUE;
                    cfg.disable_base_fee = true;
                    cfg.disable_block_gas_limit = true;
                    cfg.disable_nonce_check = true;
                    cfg.disable_eip3607 = true;
                })
                .modify_block_chained(|block| {
                    block.number = U256::from(blk.block_number);
                    block.timestamp = U256::from(blk.timestamp);
                    block.basefee = blk.base_fee;
                    block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
                })
                .build_mainnet();

            let result = evm
                .transact(build_front_tx(
                    front_calldata.clone(),
                    Some(front_access_list.clone()),
                ))
                .map_err(|e| internal_err(format!("pass2 front transact: {e}")))?;
            require_success(&result.result, "pass2 front")?;
            result.result.gas_used()
        };

        // Commit front to state
        {
            let mut evm = revm::Context::mainnet()
                .with_db(&mut cache_db_2)
                .modify_cfg_chained(|cfg| {
                    cfg.spec = SpecId::PRAGUE;
                    cfg.disable_base_fee = true;
                    cfg.disable_balance_check = true;
                    cfg.disable_block_gas_limit = true;
                    cfg.disable_nonce_check = true;
                    cfg.disable_eip3607 = true;
                })
                .modify_block_chained(|block| {
                    block.number = U256::from(blk.block_number);
                    block.timestamp = U256::from(blk.timestamp);
                    block.basefee = blk.base_fee;
                    block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
                })
                .build_mainnet();
            let result = evm
                .transact_commit(build_front_tx(front_calldata, None))
                .map_err(|e| internal_err(format!("pass2 front commit: {e}")))?;
            require_success(&result, "pass2 front commit")?;
        }

        // Commit victim txs again
        for (i, vtx) in victim_txs.iter().enumerate() {
            match super::backrun_search::apply_victim_tx(
                &mut cache_db_2,
                vtx,
                blk.block_number,
                blk.timestamp,
                blk.base_fee,
            ) {
                Ok(exec) => {
                    if !exec.success && !vtx.allow_revert() {
                        return Err(internal_err(format!(
                            "pass2: victim_tx[{i}] reverted (allow_revert=false)"
                        )));
                    }
                }
                Err(e) => {
                    return Err(internal_err(format!("pass2: victim_tx[{i}]: {e}")));
                }
            }
        }

        // Pass 2b: back with access list → gas measurement
        let back_gas_used = {
            let mut evm = revm::Context::mainnet()
                .with_db(&mut cache_db_2)
                .modify_cfg_chained(|cfg| {
                    cfg.spec = SpecId::PRAGUE;
                    cfg.disable_base_fee = true;
                    cfg.disable_block_gas_limit = true;
                    cfg.disable_nonce_check = true;
                    cfg.disable_eip3607 = true;
                })
                .modify_block_chained(|block| {
                    block.number = U256::from(blk.block_number);
                    block.timestamp = U256::from(blk.timestamp);
                    block.basefee = blk.base_fee;
                    block.gas_limit = ACCESS_LIST_BLOCK_GAS_LIMIT;
                })
                .build_mainnet();

            let result = evm
                .transact(build_back_tx(back_calldata, Some(back_access_list.clone())))
                .map_err(|e| internal_err(format!("pass2 back transact: {e}")))?;
            require_success(&result.result, "pass2 back")?;
            result.result.gas_used()
        };

        let front_slots: usize = front_access_list
            .0
            .iter()
            .map(|item| item.storage_keys.len())
            .sum();
        let back_slots: usize = back_access_list
            .0
            .iter()
            .map(|item| item.storage_keys.len())
            .sum();
        info!(
            target: "mev::rpc",
            victims = victim_count,
            front_addresses = front_access_list.0.len(),
            front_slots,
            front_gas_used,
            back_addresses = back_access_list.0.len(),
            back_slots,
            back_gas_used,
            block = blk.block_number,
            elapsed_ms = start.elapsed().as_millis() as u64,
            "sandwichAccessList done"
        );

        super::metrics::record_sandwich_access_list(start);

        Ok(SandwichAccessListResponse::new(
            front_access_list,
            front_gas_used,
            back_access_list,
            back_gas_used,
        ))
    }

    fn search_greedy_flash(
        &self,
        req: SearchGreedyFlashRequest,
    ) -> RpcResult<SearchGreedyFlashResponse> {
        let start = Instant::now();
        let combo_count = req.combos().len();
        let threads = req.threads() as usize;
        let timeout_ms = req.timeout_ms();
        debug!(
            target: "mev::rpc",
            combos = combo_count,
            threads,
            timeout_ms,
            "searchGreedyFlash request"
        );

        let blk = require_block_context(req.state_block(), req.block_override())?;
        let search_ctx = SearchContext::with_timeout(timeout_ms);

        let operator = req.operator();
        let vault = req.vault();
        let mev_contract = req.mev_contract();
        let weth = req.weth();
        let slippage_bips = req.slippage_bips();
        let state_overrides = req.state_overrides().clone();
        let state_block = blk.state_block;
        let combos = req.into_combos();

        let results: Vec<GreedyComboResult> = combos
            .par_iter()
            .map(|combo| {
                if search_ctx.is_expired() {
                    return GreedyComboResult::new(
                        combo.combo_id(),
                        U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        None,
                        None,
                    );
                }

                let state = match self.provider.history_by_block_number(state_block) {
                    Ok(s) => s,
                    Err(e) => {
                        warn!(
                            target: "mev::rpc",
                            combo_id = combo.combo_id(),
                            error = %e,
                            "searchGreedyFlash state_provider error"
                        );
                        return GreedyComboResult::new(
                            combo.combo_id(),
                            U256::ZERO,
                            String::new(),
                            vec![],
                            vec![],
                            Some(format!("state_provider: {e}")),
                            None,
                        );
                    }
                };

                let mut cache_db = CacheDB::new(StateProviderDatabase::new(state));
                if let Err(e) = super::execute_sim::apply_overrides(&mut cache_db, &state_overrides)
                {
                    return GreedyComboResult::new(
                        combo.combo_id(),
                        U256::ZERO,
                        String::new(),
                        vec![],
                        vec![],
                        Some(format!("overrides: {e}")),
                        None,
                    );
                }

                super::greedy_search::execute_greedy_combo(
                    &mut cache_db,
                    combo,
                    weth,
                    vault,
                    operator,
                    mev_contract,
                    blk.block_number,
                    blk.timestamp,
                    blk.base_fee,
                    timeout_ms,
                    &search_ctx,
                    slippage_bips,
                )
            })
            .collect();

        let elapsed = start.elapsed();
        let errors = results.iter().filter(|r| r.error().is_some()).count();
        let profitable = results.iter().filter(|r| r.profit() > U256::ZERO).count();

        info!(
            target: "mev::rpc",
            combos = combo_count,
            profitable,
            errors,
            block = blk.block_number,
            timeout_ms,
            elapsed_ms = elapsed.as_millis() as u64,
            "searchGreedyFlash done"
        );

        for r in &results {
            if let Some(err) = r.error() {
                debug!(
                    target: "mev::rpc",
                    combo_id = r.combo_id(),
                    error = %err,
                    "searchGreedyFlash combo error"
                );
            } else if r.profit() > U256::ZERO {
                info!(
                    target: "mev::rpc",
                    combo_id = r.combo_id(),
                    profit = %r.profit(),
                    calldata_len = r.calldata().len(),
                    "searchGreedyFlash profitable combo"
                );
            }
        }

        super::metrics::record_greedy_flash_batch(start, results.len(), errors, profitable);

        Ok(SearchGreedyFlashResponse::new(results))
    }
}

/// Require EVM execution success — revert/halt returns RPC error.
fn require_success(result: &ExecutionResult, label: &str) -> Result<(), ErrorObjectOwned> {
    match result {
        ExecutionResult::Success { .. } => Ok(()),
        ExecutionResult::Revert { output, .. } => {
            let reason = super::revert::decode_revert_reason(output);
            Err(internal_err(format!("{label}: revert: {reason}")))
        }
        ExecutionResult::Halt { reason, .. } => {
            Err(internal_err(format!("{label}: halt: {reason:?}")))
        }
    }
}
