use alloy_primitives::{Address, B256, U256};
pub use alloy_rpc_types_eth::state::StateOverride;
use serde::{Deserialize, Serialize};

use super::search::SearchStrategy;

/// EVM block environment overrides for simulation.
///
/// Controls what the EVM sees during execution (NUMBER, TIMESTAMP, BASEFEE opcodes).
/// NOT used for DB state selection — that's `state_block` on each request type.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BlockOverride {
    /// EVM block.number — what contracts see via NUMBER opcode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_number: Option<u64>,
    /// EVM block.timestamp — what contracts see via TIMESTAMP opcode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<u64>,
    /// EVM block.basefee — what contracts see via BASEFEE opcode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_fee: Option<u64>,
}

/// A single hop in an arbitrage route.
/// Fields match RouteSimulator.sol Hop struct exactly.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcHop {
    pool: Address,
    dex: u8,
    zero_for_one: bool,
    token_in: Address,
    token_out: Address,
    fee_bps: u32,
    tick_spacing: i32,
    hooks: Address,
    pool_id: B256,
    #[serde(with = "selector_hex")]
    selector: [u8; 4],
    idx0: i16,
    idx1: i16,
    #[serde(default)]
    to: Address,
}

impl RpcHop {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: Address,
        dex: u8,
        zero_for_one: bool,
        token_in: Address,
        token_out: Address,
        fee_bps: u32,
        tick_spacing: i32,
        hooks: Address,
        pool_id: B256,
        selector: [u8; 4],
        idx0: i16,
        idx1: i16,
    ) -> Self {
        Self {
            pool,
            dex,
            zero_for_one,
            token_in,
            token_out,
            fee_bps,
            tick_spacing,
            hooks,
            pool_id,
            selector,
            idx0,
            idx1,
            to: Address::ZERO,
        }
    }
    pub fn with_to(mut self, to: Address) -> Self {
        self.to = to;
        self
    }
    pub fn pool(&self) -> Address {
        self.pool
    }
    pub fn dex(&self) -> u8 {
        self.dex
    }
    pub fn zero_for_one(&self) -> bool {
        self.zero_for_one
    }
    pub fn token_in(&self) -> Address {
        self.token_in
    }
    pub fn token_out(&self) -> Address {
        self.token_out
    }
    pub fn fee_bps(&self) -> u32 {
        self.fee_bps
    }
    pub fn tick_spacing(&self) -> i32 {
        self.tick_spacing
    }
    pub fn hooks(&self) -> Address {
        self.hooks
    }
    pub fn pool_id(&self) -> B256 {
        self.pool_id
    }
    pub fn selector(&self) -> [u8; 4] {
        self.selector
    }
    pub fn idx0(&self) -> i16 {
        self.idx0
    }
    pub fn idx1(&self) -> i16 {
        self.idx1
    }
    pub fn to(&self) -> Address {
        self.to
    }
}

/// A single arbitrage route to simulate.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbRouteRequest {
    chain_id: u64,
    hops: Vec<RpcHop>,
    /// Per-route upper bound for binary search (based on chain liquidity depth).
    hi: U256,
}

impl ArbRouteRequest {
    pub fn new(chain_id: u64, hops: Vec<RpcHop>, hi: U256) -> Self {
        Self { chain_id, hops, hi }
    }
    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }
    pub fn hops(&self) -> &[RpcHop] {
        &self.hops
    }
    pub fn hi(&self) -> U256 {
        self.hi
    }
}

/// Batch request for mev_searchFlashArbitrage.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchFlashArbitrageRequest {
    routes: Vec<ArbRouteRequest>,
    #[serde(default)]
    strategy: SearchStrategy,
    simulator_address: Address,
    weth: Address,
    /// Operator EOA — used as tx.caller in simulation (same as on-chain tx.origin).
    operator: Address,
    /// Vault contract address — WETH profit recipient.
    /// RouteSimulator.sol:367 packs `transfer_erc20(weth, vault, profit)` as last command.
    vault: Address,
    /// MEV contract address — RouteSimulator bytecode deployed here so pools see
    /// the same msg.sender as on-chain execution. Honeypot-safe.
    mev_contract: Address,
    /// Which block's DB state (storage, balances) to load via history_by_block_number(n).
    /// Separate from block_override.block_number (EVM environment).
    state_block: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    /// State overrides — bot builds, node applies blindly.
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
    /// Number of rayon threads. 0 or absent = use all CPUs.
    #[serde(default)]
    threads: u64,
    /// Deadline in milliseconds from now. 0 or absent = no deadline.
    /// When deadline is reached, search stops and returns best-so-far.
    #[serde(default)]
    timeout_ms: u64,
    /// On-chain slippage guard in basis points (e.g. 50 = 0.5%).
    /// balance_check(minWeth) inserted before sweep in packed calldata.
    #[serde(default)]
    slippage_bips: u16,
}

impl SearchFlashArbitrageRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        routes: Vec<ArbRouteRequest>,
        strategy: SearchStrategy,
        simulator_address: Address,
        weth: Address,
        operator: Address,
        vault: Address,
        mev_contract: Address,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
        threads: u64,
        timeout_ms: u64,
        slippage_bips: u16,
    ) -> Self {
        Self {
            routes,
            strategy,
            simulator_address,
            weth,
            operator,
            vault,
            mev_contract,
            state_block,
            block_override,
            state_overrides,
            threads,
            timeout_ms,
            slippage_bips,
        }
    }

    pub fn routes(&self) -> &[ArbRouteRequest] {
        &self.routes
    }
    pub fn into_routes(self) -> Vec<ArbRouteRequest> {
        self.routes
    }
    pub fn strategy(&self) -> SearchStrategy {
        self.strategy
    }
    pub fn simulator_address(&self) -> Address {
        self.simulator_address
    }
    pub fn weth(&self) -> Address {
        self.weth
    }
    /// Operator EOA — tx.caller in simulation.
    pub fn operator(&self) -> Address {
        self.operator
    }
    /// Vault contract — WETH profit recipient.
    pub fn vault(&self) -> Address {
        self.vault
    }
    pub fn mev_contract(&self) -> Address {
        self.mev_contract
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
    pub fn threads(&self) -> u64 {
        self.threads
    }
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
    pub fn slippage_bips(&self) -> u16 {
        self.slippage_bips
    }
}

/// Serialize U256 as decimal string (human-readable in DB).
mod u256_decimal {
    use alloy_primitives::U256;
    use serde::{self, Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(val: &U256, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&format!("{val}"))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<U256, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s: String = String::deserialize(deserializer)?;
        s.parse::<U256>().map_err(serde::de::Error::custom)
    }
}

/// Serde for Vec<[U256; 2]> as decimal strings: [["123", "456"], ...]
mod amounts_decimal {
    use alloy_primitives::U256;
    use serde::{self, Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(val: &Vec<[U256; 2]>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let pairs: Vec<[String; 2]> = val
            .iter()
            .map(|[a, b]| [format!("{a}"), format!("{b}")])
            .collect();
        pairs.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<[U256; 2]>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let pairs: Vec<[String; 2]> = Vec::deserialize(deserializer)?;
        pairs
            .iter()
            .map(|[a, b]| {
                let a = a.parse::<U256>().map_err(serde::de::Error::custom)?;
                let b = b.parse::<U256>().map_err(serde::de::Error::custom)?;
                Ok([a, b])
            })
            .collect()
    }
}

/// Single binary search step diagnostic.
/// Mirrored by the client side — keep field names / serde attrs identical with: SearchStep (serialize side)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchStep {
    #[serde(with = "u256_decimal")]
    amount: U256,
    #[serde(with = "u256_decimal")]
    profit: U256,
    #[serde(skip_serializing_if = "Option::is_none")]
    revert: Option<String>,
    elapsed_ms: u64,
    /// Deadline remaining when this step finished (ms).
    #[serde(skip_serializing_if = "Option::is_none")]
    deadline_ms: Option<u64>,
    /// Per-hop amounts [[usedAmountIn, amountOut], ...] for this step.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "amounts_decimal"
    )]
    amounts: Vec<[U256; 2]>,
    /// Per-hop price impact in bips (e.g. 150 = 1.5%).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    impacts: Vec<u16>,
}

impl SearchStep {
    pub fn new(amount: U256, profit: U256, revert: Option<String>, elapsed_ms: u64) -> Self {
        Self {
            amount,
            profit,
            revert,
            elapsed_ms,
            deadline_ms: None,
            amounts: vec![],
            impacts: vec![],
        }
    }
    pub fn set_amounts(&mut self, amounts: Vec<[U256; 2]>) {
        self.amounts = amounts;
    }
    pub fn set_impacts(&mut self, impacts: Vec<u16>) {
        self.impacts = impacts;
    }
}

/// Search diagnostics — collected during binary search, returned per route.
/// Mirrored by the client side — keep field names / serde attrs identical with: SearchDiagnostics (serialize side)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchDiagnostics {
    /// Search strategy used.
    strategy: super::search::SearchStrategy,
    /// Number of hops in the route.
    #[serde(default)]
    hops: usize,
    /// True if search was cut short by context deadline.
    #[serde(default)]
    cancelled: bool,
    /// Total search time for this route (ms).
    elapsed_ms: u64,
    /// Best borrow amount (wei decimal string).
    #[serde(with = "u256_decimal")]
    best_amount_in: U256,
    /// Best profit (wei decimal string).
    #[serde(with = "u256_decimal")]
    best_profit: U256,
    /// Index in steps[] where best profit was found.
    #[serde(skip_serializing_if = "Option::is_none")]
    best_step_idx: Option<usize>,
    /// Unique revert reasons in order of first appearance.
    reverts: Vec<String>,
    /// Per-iteration diagnostics.
    steps: Vec<SearchStep>,
    /// Deadline timing: start = timeout_ms given, finish = ms remaining when search ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    deadline_ms: Option<DeadlineTiming>,
    /// Slippage guard in bips passed to simulateFlash.
    #[serde(default)]
    slippage_bips: u16,
}

/// Deadline timing info for diagnostics.
/// Mirrored by the client side — keep field names / serde attrs identical with: DeadlineTiming
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadlineTiming {
    /// Timeout given (ms).
    pub start: u64,
    /// Milliseconds remaining when search finished.
    pub finish: u64,
}

impl SearchDiagnostics {
    pub fn new(strategy: super::search::SearchStrategy, hops: usize, slippage_bips: u16) -> Self {
        Self {
            strategy,
            hops,
            reverts: Vec::new(),
            steps: Vec::new(),
            elapsed_ms: 0,
            cancelled: false,
            best_amount_in: U256::ZERO,
            best_profit: U256::ZERO,
            best_step_idx: None,
            deadline_ms: None,
            slippage_bips,
        }
    }

    pub fn add_step(
        &mut self,
        amount: U256,
        profit: U256,
        revert: Option<String>,
        elapsed_ms: u64,
        amounts: Vec<[U256; 2]>,
        impacts: Vec<u16>,
    ) {
        let idx = self.steps.len();
        if let Some(ref reason) = revert {
            if !self.reverts.contains(reason) {
                self.reverts.push(reason.clone());
            }
        }
        if profit > self.best_profit {
            self.best_profit = profit;
            self.best_amount_in = amount;
            self.best_step_idx = Some(idx);
        }
        let mut step = SearchStep::new(amount, profit, revert, elapsed_ms);
        if !amounts.is_empty() {
            step.set_amounts(amounts);
        }
        if !impacts.is_empty() {
            step.set_impacts(impacts);
        }
        self.steps.push(step);
    }

    /// Set deadline_ms on the last step (call right after add_step).
    pub fn set_step_deadline(&mut self, deadline_ms: u64) {
        if let Some(step) = self.steps.last_mut() {
            step.deadline_ms = Some(deadline_ms);
        }
    }

    /// Finalize diagnostics after search completes.
    pub fn finalize(
        &mut self,
        elapsed_ms: u64,
        deadline_hit: bool,
        timeout_ms: u64,
        remaining_ms: u64,
    ) {
        self.elapsed_ms = elapsed_ms;
        self.cancelled = deadline_hit;
        self.deadline_ms = Some(DeadlineTiming {
            start: timeout_ms,
            finish: remaining_ms,
        });
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled
    }
    pub fn reverts(&self) -> &[String] {
        &self.reverts
    }
    pub fn steps(&self) -> &[SearchStep] {
        &self.steps
    }
}

/// Result for a single flash arbitrage route search.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlashArbRouteResult {
    chain_id: u64,
    /// Gross profit (wei).
    best_amount_profit: U256,
    /// Complete packed calldata for MEV.huff dispatcher (hex "0x...").
    /// Replaces per-hop `commands` — calldata is ready-to-use with innerLen already inserted.
    calldata: String,
    /// Per-hop amounts: `[[usedAmountIn, amountOut], ...]` for each hop.
    /// Index 0 = flash hop (amountIn=0, amountOut=borrowed).
    amounts: Vec<[U256; 2]>,
    /// Per-hop price impact in bips (e.g. 150 = 1.5%). From RouteSimulator.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    impacts: Vec<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// Search diagnostics — hops, steps, reverts, timing, best amounts.
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<SearchDiagnostics>,
}

impl FlashArbRouteResult {
    pub fn new(
        chain_id: u64,
        best_amount_profit: U256,
        calldata: String,
        amounts: Vec<[U256; 2]>,
        impacts: Vec<u16>,
        error: Option<String>,
        diagnostics: Option<SearchDiagnostics>,
    ) -> Self {
        Self {
            chain_id,
            best_amount_profit,
            calldata,
            amounts,
            impacts,
            error,
            diagnostics,
        }
    }
    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }
    pub fn best_amount_profit(&self) -> U256 {
        self.best_amount_profit
    }
    pub fn calldata(&self) -> &str {
        &self.calldata
    }
    pub fn amounts(&self) -> &[[U256; 2]] {
        &self.amounts
    }
    pub fn impacts(&self) -> &[u16] {
        &self.impacts
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub fn diagnostics(&self) -> Option<&SearchDiagnostics> {
        self.diagnostics.as_ref()
    }
}

/// Response from mev_searchFlashArbitrage.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchFlashArbitrageResponse {
    results: Vec<FlashArbRouteResult>,
}

impl SearchFlashArbitrageResponse {
    pub fn new(results: Vec<FlashArbRouteResult>) -> Self {
        Self { results }
    }
    pub fn results(&self) -> &[FlashArbRouteResult] {
        &self.results
    }
}

/// Request for mev_nextBaseFee.
/// Bot provides `state_block` — RPC never guesses which block to read.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextBaseFeeRequest {
    /// Which block's header to use for EIP-1559 base fee calculation.
    state_block: u64,
}

impl NextBaseFeeRequest {
    pub fn new(state_block: u64) -> Self {
        Self { state_block }
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
}

/// Response from mev_nextBaseFee.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextBaseFeeResponse {
    base_fee: u64,
    block_number: u64,
}

impl NextBaseFeeResponse {
    pub fn new(base_fee: u64, block_number: u64) -> Self {
        Self {
            base_fee,
            block_number,
        }
    }
    pub fn base_fee(&self) -> u64 {
        self.base_fee
    }
    pub fn block_number(&self) -> u64 {
        self.block_number
    }
}

// === Pool Sandwich RPC types (for mev_searchPoolSandwich) ===

/// Raw victim transaction for sandwich simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcVictimTx {
    sender: Address,
    to: Address,
    value: U256,
    calldata: String, // hex-encoded "0x..."
    gas_limit: u64,
}

impl RpcVictimTx {
    pub fn new(
        sender: Address,
        to: Address,
        value: U256,
        calldata: String,
        gas_limit: u64,
    ) -> Self {
        Self {
            sender,
            to,
            value,
            calldata,
            gas_limit,
        }
    }
    pub fn sender(&self) -> Address {
        self.sender
    }
    pub fn to(&self) -> Address {
        self.to
    }
    pub fn value(&self) -> U256 {
        self.value
    }
    pub fn calldata(&self) -> &str {
        &self.calldata
    }
    pub fn gas_limit(&self) -> u64 {
        self.gas_limit
    }
}

/// A single sandwich candidate: victim tx + target pool.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolSandwichCandidate {
    victim: RpcVictimTx,
    pool: RpcHop,
    weth_is_token0: bool,
}

impl PoolSandwichCandidate {
    pub fn new(victim: RpcVictimTx, pool: RpcHop, weth_is_token0: bool) -> Self {
        Self {
            victim,
            pool,
            weth_is_token0,
        }
    }
    pub fn victim(&self) -> &RpcVictimTx {
        &self.victim
    }
    pub fn pool(&self) -> &RpcHop {
        &self.pool
    }
    pub fn weth_is_token0(&self) -> bool {
        self.weth_is_token0
    }
}

/// Batch request for mev_searchPoolSandwich.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPoolSandwichRequest {
    candidates: Vec<PoolSandwichCandidate>,
    max_front_run: U256,
    #[serde(default)]
    strategy: SearchStrategy,
    simulator_address: Address,
    weth: Address,
    /// Which block's DB state to load via history_by_block_number(n).
    state_block: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    /// State overrides — bot builds, node applies blindly.
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
}

impl SearchPoolSandwichRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        candidates: Vec<PoolSandwichCandidate>,
        max_front_run: U256,
        simulator_address: Address,
        weth: Address,
        strategy: SearchStrategy,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
    ) -> Self {
        Self {
            candidates,
            max_front_run,
            simulator_address,
            weth,
            strategy,
            state_block,
            block_override,
            state_overrides,
        }
    }
    pub fn candidates(&self) -> &[PoolSandwichCandidate] {
        &self.candidates
    }
    pub fn max_front_run(&self) -> U256 {
        self.max_front_run
    }
    pub fn strategy(&self) -> SearchStrategy {
        self.strategy
    }
    pub fn simulator_address(&self) -> Address {
        self.simulator_address
    }
    pub fn weth(&self) -> Address {
        self.weth
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
}

/// Result for a single sandwich candidate simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolSandwichResult {
    index: usize,
    best_amount_in: U256,
    best_profit: U256,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl PoolSandwichResult {
    pub fn new(
        index: usize,
        best_amount_in: U256,
        best_profit: U256,
        error: Option<String>,
    ) -> Self {
        Self {
            index,
            best_amount_in,
            best_profit,
            error,
        }
    }
    pub fn index(&self) -> usize {
        self.index
    }
    pub fn best_amount_in(&self) -> U256 {
        self.best_amount_in
    }
    pub fn best_profit(&self) -> U256 {
        self.best_profit
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// Response from mev_searchPoolSandwich.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPoolSandwichResponse {
    results: Vec<PoolSandwichResult>,
}

impl SearchPoolSandwichResponse {
    pub fn new(results: Vec<PoolSandwichResult>) -> Self {
        Self { results }
    }
    pub fn results(&self) -> &[PoolSandwichResult] {
        &self.results
    }
}

// === Backrun RPC types (for mev_simulateBackrun) ===

/// A victim transaction to execute before the backrun search.
/// Contains the raw signed tx and whether it reverted in the bot's simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VictimTx {
    /// Raw RLP-encoded signed tx bytes.
    signed: alloy_primitives::Bytes,
    /// True if this tx reverted in the bot's mempool simulation.
    /// Included with allow_revert=true to reproduce exact state.
    allow_revert: bool,
}

impl VictimTx {
    pub fn new(signed: alloy_primitives::Bytes, allow_revert: bool) -> Self {
        Self {
            signed,
            allow_revert,
        }
    }
    pub fn signed(&self) -> &alloy_primitives::Bytes {
        &self.signed
    }
    pub fn allow_revert(&self) -> bool {
        self.allow_revert
    }
}

/// Batch request for mev_simulateBackrun.
/// Like SearchFlashArbitrageRequest but with victim txs applied first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulateBackrunRequest {
    victim_txs: Vec<VictimTx>,
    routes: Vec<ArbRouteRequest>,
    #[serde(default)]
    strategy: SearchStrategy,
    simulator_address: Address,
    weth: Address,
    operator: Address,
    /// Vault contract address — WETH profit recipient.
    vault: Address,
    mev_contract: Address,
    state_block: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
    #[serde(default)]
    threads: u64,
    #[serde(default)]
    timeout_ms: u64,
    #[serde(default)]
    slippage_bips: u16,
}

impl SimulateBackrunRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        victim_txs: Vec<VictimTx>,
        routes: Vec<ArbRouteRequest>,
        strategy: SearchStrategy,
        simulator_address: Address,
        weth: Address,
        operator: Address,
        vault: Address,
        mev_contract: Address,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
        threads: u64,
        timeout_ms: u64,
        slippage_bips: u16,
    ) -> Self {
        Self {
            victim_txs,
            routes,
            strategy,
            simulator_address,
            weth,
            operator,
            vault,
            mev_contract,
            state_block,
            block_override,
            state_overrides,
            threads,
            timeout_ms,
            slippage_bips,
        }
    }

    pub fn victim_txs(&self) -> &[VictimTx] {
        &self.victim_txs
    }
    pub fn routes(&self) -> &[ArbRouteRequest] {
        &self.routes
    }
    pub fn into_routes(self) -> Vec<ArbRouteRequest> {
        self.routes
    }
    pub fn strategy(&self) -> SearchStrategy {
        self.strategy
    }
    pub fn simulator_address(&self) -> Address {
        self.simulator_address
    }
    pub fn weth(&self) -> Address {
        self.weth
    }
    /// Operator EOA — tx.caller in simulation.
    pub fn operator(&self) -> Address {
        self.operator
    }
    /// Vault contract — WETH profit recipient.
    pub fn vault(&self) -> Address {
        self.vault
    }
    pub fn mev_contract(&self) -> Address {
        self.mev_contract
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
    pub fn threads(&self) -> u64 {
        self.threads
    }
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
    pub fn slippage_bips(&self) -> u16 {
        self.slippage_bips
    }
}

/// Response from mev_simulateBackrun — same shape as SearchFlashArbitrageResponse.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulateBackrunResponse {
    results: Vec<FlashArbRouteResult>,
}

impl SimulateBackrunResponse {
    pub fn new(results: Vec<FlashArbRouteResult>) -> Self {
        Self { results }
    }
    pub fn results(&self) -> &[FlashArbRouteResult] {
        &self.results
    }
}

// === CreateAccessList RPC types (for mev_createAccessList) ===

/// Request for mev_createAccessList.
/// Like eth_createAccessList but with state + block overrides.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAccessListRequest {
    /// Transaction to simulate.
    tx: alloy_rpc_types_eth::TransactionRequest,
    /// Which block's DB state to load via history_by_block_number(n).
    state_block: u64,
    /// Block environment overrides (NUMBER, TIMESTAMP, BASEFEE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    /// State overrides (bytecode, balances, storage).
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
}

impl CreateAccessListRequest {
    pub fn new(
        tx: alloy_rpc_types_eth::TransactionRequest,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
    ) -> Self {
        Self {
            tx,
            state_block,
            block_override,
            state_overrides,
        }
    }
    pub fn tx(&self) -> &alloy_rpc_types_eth::TransactionRequest {
        &self.tx
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
}

/// Response from mev_createAccessList.
/// Always success — if MEV.huff reverts, it's an RPC error (chain was supposed to be profitable).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAccessListResponse {
    access_list: alloy_eips::eip2930::AccessList,
    gas_used: u64,
}

impl CreateAccessListResponse {
    pub fn new(access_list: alloy_eips::eip2930::AccessList, gas_used: u64) -> Self {
        Self {
            access_list,
            gas_used,
        }
    }
    pub fn access_list(&self) -> &alloy_eips::eip2930::AccessList {
        &self.access_list
    }
    pub fn gas_used(&self) -> u64 {
        self.gas_used
    }
}

// === BackrunCreateAccessList RPC types (for mev_backrunCreateAccessList) ===

/// Request for mev_backrunCreateAccessList.
/// Like CreateAccessListRequest but with victim txs applied to state first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackrunCreateAccessListRequest {
    /// Victim txs to execute before creating access list (committed to state).
    victim_txs: Vec<VictimTx>,
    /// Our backrun transaction to create access list for.
    tx: alloy_rpc_types_eth::TransactionRequest,
    /// Which block's DB state to load via history_by_block_number(n).
    state_block: u64,
    /// Block environment overrides (NUMBER, TIMESTAMP, BASEFEE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    /// State overrides (bytecode, balances, storage).
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
}

impl BackrunCreateAccessListRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        victim_txs: Vec<VictimTx>,
        tx: alloy_rpc_types_eth::TransactionRequest,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
    ) -> Self {
        Self {
            victim_txs,
            tx,
            state_block,
            block_override,
            state_overrides,
        }
    }
    pub fn victim_txs(&self) -> &[VictimTx] {
        &self.victim_txs
    }
    pub fn tx(&self) -> &alloy_rpc_types_eth::TransactionRequest {
        &self.tx
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
}

// === Sandwich RPC types (for mev_searchSandwich) ===

/// A single sandwich route: chain + victim txs.
/// Node executes: front (simulateFlash + binary search) → victims → back (flashBack).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandwichRouteRequest {
    /// Chain ID from DB (for tracking).
    chain_id: u64,
    /// The arbitrage chain hops (same as flash arb — flash pool first).
    hops: Vec<RpcHop>,
    /// Upper bound for binary search on front borrow amount.
    hi: U256,
    /// Victim txs to execute between front and back legs.
    victim_txs: Vec<VictimTx>,
}

impl SandwichRouteRequest {
    pub fn new(chain_id: u64, hops: Vec<RpcHop>, hi: U256, victim_txs: Vec<VictimTx>) -> Self {
        Self {
            chain_id,
            hops,
            hi,
            victim_txs,
        }
    }
    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }
    pub fn hops(&self) -> &[RpcHop] {
        &self.hops
    }
    pub fn hi(&self) -> U256 {
        self.hi
    }
    pub fn victim_txs(&self) -> &[VictimTx] {
        &self.victim_txs
    }
}

/// Batch request for mev_searchSandwich.
/// Like SearchFlashArbitrageRequest but each route carries victim txs
/// and the node executes front → victims → back on shared EVM state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSandwichRequest {
    routes: Vec<SandwichRouteRequest>,
    #[serde(default)]
    strategy: SearchStrategy,
    simulator_address: Address,
    weth: Address,
    operator: Address,
    /// Vault contract address — WETH profit recipient.
    vault: Address,
    mev_contract: Address,
    state_block: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
    #[serde(default)]
    timeout_ms: u64,
    #[serde(default)]
    slippage_bips: u16,
}

impl SearchSandwichRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        routes: Vec<SandwichRouteRequest>,
        strategy: SearchStrategy,
        simulator_address: Address,
        weth: Address,
        operator: Address,
        vault: Address,
        mev_contract: Address,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
        timeout_ms: u64,
        slippage_bips: u16,
    ) -> Self {
        Self {
            routes,
            strategy,
            simulator_address,
            weth,
            operator,
            vault,
            mev_contract,
            state_block,
            block_override,
            state_overrides,
            timeout_ms,
            slippage_bips,
        }
    }

    pub fn routes(&self) -> &[SandwichRouteRequest] {
        &self.routes
    }
    pub fn into_routes(self) -> Vec<SandwichRouteRequest> {
        self.routes
    }
    pub fn strategy(&self) -> SearchStrategy {
        self.strategy
    }
    pub fn simulator_address(&self) -> Address {
        self.simulator_address
    }
    pub fn weth(&self) -> Address {
        self.weth
    }
    /// Operator EOA — tx.caller in simulation.
    pub fn operator(&self) -> Address {
        self.operator
    }
    /// Vault contract — WETH profit recipient.
    pub fn vault(&self) -> Address {
        self.vault
    }
    pub fn mev_contract(&self) -> Address {
        self.mev_contract
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
    pub fn slippage_bips(&self) -> u16 {
        self.slippage_bips
    }
}

// === Sandwich Diagnostics ===

/// Result of a single victim tx execution within a sandwich step.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VictimResult {
    /// "ok" or "revert"
    status: String,
    /// Whether this victim was marked allow_revert=true.
    allowed_revert: bool,
    /// Revert reason if status="revert".
    #[serde(skip_serializing_if = "Option::is_none")]
    revert_reason: Option<String>,
}

impl VictimResult {
    pub fn new(status: String, allowed_revert: bool, revert_reason: Option<String>) -> Self {
        Self {
            status,
            allowed_revert,
            revert_reason,
        }
    }
    pub fn revert_reason(&self) -> Option<&str> {
        self.revert_reason.as_deref()
    }
}

/// Front or back leg result within a sandwich step.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandwichLegResult {
    /// Per-hop amounts [[amountIn, amountOut], ...].
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "amounts_decimal"
    )]
    amounts: Vec<[U256; 2]>,
    /// Per-hop price impact in bips.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    impacts: Vec<u16>,
    /// Revert reason if this leg failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    revert: Option<String>,
}

impl SandwichLegResult {
    pub fn new(amounts: Vec<[U256; 2]>, impacts: Vec<u16>, revert: Option<String>) -> Self {
        Self {
            amounts,
            impacts,
            revert,
        }
    }
    pub fn empty() -> Self {
        Self {
            amounts: vec![],
            impacts: vec![],
            revert: None,
        }
    }
    pub fn amounts(&self) -> &[[U256; 2]] {
        &self.amounts
    }
    pub fn impacts(&self) -> &[u16] {
        &self.impacts
    }
    pub fn revert(&self) -> Option<&str> {
        self.revert.as_deref()
    }
}

/// Single binary search step for sandwich — includes front/victims/back breakdown.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandwichStep {
    #[serde(with = "u256_decimal")]
    amount: U256,
    #[serde(with = "u256_decimal")]
    profit: U256,
    elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    deadline_ms: Option<u64>,
    front: SandwichLegResult,
    victims: Vec<VictimResult>,
    back: SandwichLegResult,
}

/// Sandwich-specific diagnostics — per-step front/victims/back breakdown.
/// Mirrored by the client side — keep field names / serde attrs identical with: SandwichDiagnostics (serialize side)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandwichDiagnostics {
    strategy: super::search::SearchStrategy,
    #[serde(default)]
    hops: usize,
    #[serde(default)]
    cancelled: bool,
    elapsed_ms: u64,
    #[serde(with = "u256_decimal")]
    best_amount_in: U256,
    #[serde(with = "u256_decimal")]
    best_profit: U256,
    reverts: Vec<String>,
    steps: Vec<SandwichStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deadline_ms: Option<DeadlineTiming>,
    #[serde(default)]
    slippage_bips: u16,
}

impl SandwichDiagnostics {
    pub fn new(strategy: super::search::SearchStrategy, hops: usize, slippage_bips: u16) -> Self {
        Self {
            strategy,
            hops,
            cancelled: false,
            elapsed_ms: 0,
            best_amount_in: U256::ZERO,
            best_profit: U256::ZERO,
            reverts: Vec::new(),
            steps: Vec::new(),
            deadline_ms: None,
            slippage_bips,
        }
    }

    pub fn add_step(
        &mut self,
        amount: U256,
        profit: U256,
        elapsed_ms: u64,
        front: SandwichLegResult,
        victims: Vec<VictimResult>,
        back: SandwichLegResult,
    ) {
        // Collect unique reverts from all sources
        if let Some(ref reason) = front.revert {
            if !self.reverts.contains(reason) {
                self.reverts.push(reason.clone());
            }
        }
        if let Some(ref reason) = back.revert {
            if !self.reverts.contains(reason) {
                self.reverts.push(reason.clone());
            }
        }
        for vr in &victims {
            if let Some(ref reason) = vr.revert_reason {
                if !self.reverts.contains(reason) {
                    self.reverts.push(reason.clone());
                }
            }
        }

        if profit > self.best_profit {
            self.best_profit = profit;
            self.best_amount_in = amount;
        }

        self.steps.push(SandwichStep {
            amount,
            profit,
            elapsed_ms,
            deadline_ms: None,
            front,
            victims,
            back,
        });
    }

    /// Set deadline_ms on the last step (call right after add_step).
    pub fn set_step_deadline(&mut self, deadline_ms: u64) {
        if let Some(step) = self.steps.last_mut() {
            step.deadline_ms = Some(deadline_ms);
        }
    }

    /// Finalize diagnostics after search completes.
    pub fn finalize(
        &mut self,
        elapsed_ms: u64,
        deadline_hit: bool,
        timeout_ms: u64,
        remaining_ms: u64,
    ) {
        self.elapsed_ms = elapsed_ms;
        self.cancelled = deadline_hit;
        self.deadline_ms = Some(DeadlineTiming {
            start: timeout_ms,
            finish: remaining_ms,
        });
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled
    }
    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms
    }
    pub fn reverts(&self) -> &[String] {
        &self.reverts
    }
}

/// Result for a single sandwich route (front + back).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandwichRouteResult {
    chain_id: u64,
    /// Front leg profit (wei).
    front_profit: U256,
    /// Back leg profit (wei).
    back_profit: U256,
    /// Front leg packed MEV calldata (hex "0x...").
    front_calldata: String,
    /// Back leg packed MEV calldata (hex "0x...").
    back_calldata: String,
    /// Front leg per-hop amounts.
    front_amounts: Vec<[U256; 2]>,
    /// Back leg per-hop amounts.
    back_amounts: Vec<[U256; 2]>,
    /// Front leg per-hop price impacts (bips).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    front_impacts: Vec<u16>,
    /// Back leg per-hop price impacts (bips).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    back_impacts: Vec<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// Sandwich search diagnostics (front/victims/back per step).
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<SandwichDiagnostics>,
}

impl SandwichRouteResult {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        chain_id: u64,
        front_profit: U256,
        back_profit: U256,
        front_calldata: String,
        back_calldata: String,
        front_amounts: Vec<[U256; 2]>,
        back_amounts: Vec<[U256; 2]>,
        front_impacts: Vec<u16>,
        back_impacts: Vec<u16>,
        error: Option<String>,
        diagnostics: Option<SandwichDiagnostics>,
    ) -> Self {
        Self {
            chain_id,
            front_profit,
            back_profit,
            front_calldata,
            back_calldata,
            front_amounts,
            back_amounts,
            front_impacts,
            back_impacts,
            error,
            diagnostics,
        }
    }
    pub fn empty(chain_id: u64) -> Self {
        Self::new(
            chain_id,
            U256::ZERO,
            U256::ZERO,
            String::new(),
            String::new(),
            vec![],
            vec![],
            vec![],
            vec![],
            None,
            None,
        )
    }
    pub fn with_error(chain_id: u64, error: String) -> Self {
        Self::new(
            chain_id,
            U256::ZERO,
            U256::ZERO,
            String::new(),
            String::new(),
            vec![],
            vec![],
            vec![],
            vec![],
            Some(error),
            None,
        )
    }
    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }
    pub fn front_profit(&self) -> U256 {
        self.front_profit
    }
    pub fn back_profit(&self) -> U256 {
        self.back_profit
    }
    pub fn front_calldata(&self) -> &str {
        &self.front_calldata
    }
    pub fn back_calldata(&self) -> &str {
        &self.back_calldata
    }
    pub fn front_amounts(&self) -> &[[U256; 2]] {
        &self.front_amounts
    }
    pub fn back_amounts(&self) -> &[[U256; 2]] {
        &self.back_amounts
    }
    pub fn front_impacts(&self) -> &[u16] {
        &self.front_impacts
    }
    pub fn back_impacts(&self) -> &[u16] {
        &self.back_impacts
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub fn diagnostics(&self) -> Option<&SandwichDiagnostics> {
        self.diagnostics.as_ref()
    }
}

/// Response from mev_searchSandwich.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSandwichResponse {
    results: Vec<SandwichRouteResult>,
}

impl SearchSandwichResponse {
    pub fn new(results: Vec<SandwichRouteResult>) -> Self {
        Self { results }
    }
    pub fn results(&self) -> &[SandwichRouteResult] {
        &self.results
    }
}

// === SandwichAccessList RPC types (for mev_sandwichAccessList) ===

/// Request for mev_sandwichAccessList.
/// Bot builds front/back txs via build_access_list_tx (correct value, gas_price, operator_index).
/// Node just executes them — same pattern as BackrunCreateAccessListRequest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandwichAccessListRequest {
    front_tx: alloy_rpc_types_eth::TransactionRequest,
    back_tx: alloy_rpc_types_eth::TransactionRequest,
    victim_txs: Vec<VictimTx>,
    state_block: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
}

impl SandwichAccessListRequest {
    pub fn new(
        front_tx: alloy_rpc_types_eth::TransactionRequest,
        back_tx: alloy_rpc_types_eth::TransactionRequest,
        victim_txs: Vec<VictimTx>,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
    ) -> Self {
        Self {
            front_tx,
            back_tx,
            victim_txs,
            state_block,
            block_override,
            state_overrides,
        }
    }
    pub fn front_tx(&self) -> &alloy_rpc_types_eth::TransactionRequest {
        &self.front_tx
    }
    pub fn back_tx(&self) -> &alloy_rpc_types_eth::TransactionRequest {
        &self.back_tx
    }
    pub fn victim_txs(&self) -> &[VictimTx] {
        &self.victim_txs
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
}

/// Response from mev_sandwichAccessList.
/// Two access lists + two gas values — one per sandwich leg.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandwichAccessListResponse {
    front_access_list: alloy_eips::eip2930::AccessList,
    front_gas_used: u64,
    back_access_list: alloy_eips::eip2930::AccessList,
    back_gas_used: u64,
}

impl SandwichAccessListResponse {
    pub fn new(
        front_access_list: alloy_eips::eip2930::AccessList,
        front_gas_used: u64,
        back_access_list: alloy_eips::eip2930::AccessList,
        back_gas_used: u64,
    ) -> Self {
        Self {
            front_access_list,
            front_gas_used,
            back_access_list,
            back_gas_used,
        }
    }
    pub fn front_access_list(&self) -> &alloy_eips::eip2930::AccessList {
        &self.front_access_list
    }
    pub fn front_gas_used(&self) -> u64 {
        self.front_gas_used
    }
    pub fn back_access_list(&self) -> &alloy_eips::eip2930::AccessList {
        &self.back_access_list
    }
    pub fn back_gas_used(&self) -> u64 {
        self.back_gas_used
    }
}

// === Greedy Flash RPC types (for mev_searchGreedyFlash) ===

/// A single combo (group of alternative chains) for greedy flash simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GreedyComboRequest {
    combo_id: u64,
    routes: Vec<Vec<RpcHop>>,
    init_factors: Vec<U256>,
    init_losses: Vec<U256>,
    chunks: u32,
}

impl GreedyComboRequest {
    pub fn new(
        combo_id: u64,
        routes: Vec<Vec<RpcHop>>,
        init_factors: Vec<U256>,
        init_losses: Vec<U256>,
        chunks: u32,
    ) -> Self {
        Self {
            combo_id,
            routes,
            init_factors,
            init_losses,
            chunks,
        }
    }
    pub fn combo_id(&self) -> u64 {
        self.combo_id
    }
    pub fn routes(&self) -> &[Vec<RpcHop>] {
        &self.routes
    }
    pub fn init_factors(&self) -> &[U256] {
        &self.init_factors
    }
    pub fn init_losses(&self) -> &[U256] {
        &self.init_losses
    }
    pub fn chunks(&self) -> u32 {
        self.chunks
    }
}

/// Batch request for mev_searchGreedyFlash.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchGreedyFlashRequest {
    combos: Vec<GreedyComboRequest>,
    weth: Address,
    vault: Address,
    operator: Address,
    mev_contract: Address,
    state_block: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_override: Option<BlockOverride>,
    #[serde(default, skip_serializing_if = "StateOverride::is_empty")]
    state_overrides: StateOverride,
    #[serde(default)]
    threads: u64,
    #[serde(default)]
    timeout_ms: u64,
    #[serde(default)]
    slippage_bips: u16,
}

impl SearchGreedyFlashRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        combos: Vec<GreedyComboRequest>,
        weth: Address,
        vault: Address,
        operator: Address,
        mev_contract: Address,
        state_block: u64,
        block_override: Option<BlockOverride>,
        state_overrides: StateOverride,
        threads: u64,
        timeout_ms: u64,
        slippage_bips: u16,
    ) -> Self {
        Self {
            combos,
            weth,
            vault,
            operator,
            mev_contract,
            state_block,
            block_override,
            state_overrides,
            threads,
            timeout_ms,
            slippage_bips,
        }
    }
    pub fn combos(&self) -> &[GreedyComboRequest] {
        &self.combos
    }
    pub fn into_combos(self) -> Vec<GreedyComboRequest> {
        self.combos
    }
    pub fn weth(&self) -> Address {
        self.weth
    }
    pub fn vault(&self) -> Address {
        self.vault
    }
    pub fn operator(&self) -> Address {
        self.operator
    }
    pub fn mev_contract(&self) -> Address {
        self.mev_contract
    }
    pub fn state_block(&self) -> u64 {
        self.state_block
    }
    pub fn block_override(&self) -> Option<&BlockOverride> {
        self.block_override.as_ref()
    }
    pub fn state_overrides(&self) -> &StateOverride {
        &self.state_overrides
    }
    pub fn threads(&self) -> u64 {
        self.threads
    }
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
    pub fn slippage_bips(&self) -> u16 {
        self.slippage_bips
    }
}

/// Per-combo timing/status diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GreedyDiagnostics {
    routes_count: usize,
    cancelled: bool,
    elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deadline_ms: Option<DeadlineTiming>,
    #[serde(default)]
    slippage_bips: u16,
}

impl GreedyDiagnostics {
    pub fn new(
        routes_count: usize,
        cancelled: bool,
        elapsed_ms: u64,
        error: Option<String>,
        deadline_ms: Option<DeadlineTiming>,
        slippage_bips: u16,
    ) -> Self {
        Self {
            routes_count,
            cancelled,
            elapsed_ms,
            error,
            deadline_ms,
            slippage_bips,
        }
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }
    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms
    }
}

/// Result for a single greedy combo simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GreedyComboResult {
    combo_id: u64,
    profit: U256,
    calldata: String,
    allocations: Vec<U256>,
    amounts_out: Vec<U256>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<GreedyDiagnostics>,
}

impl GreedyComboResult {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        combo_id: u64,
        profit: U256,
        calldata: String,
        allocations: Vec<U256>,
        amounts_out: Vec<U256>,
        error: Option<String>,
        diagnostics: Option<GreedyDiagnostics>,
    ) -> Self {
        Self {
            combo_id,
            profit,
            calldata,
            allocations,
            amounts_out,
            error,
            diagnostics,
        }
    }
    pub fn combo_id(&self) -> u64 {
        self.combo_id
    }
    pub fn profit(&self) -> U256 {
        self.profit
    }
    pub fn calldata(&self) -> &str {
        &self.calldata
    }
    pub fn allocations(&self) -> &[U256] {
        &self.allocations
    }
    pub fn amounts_out(&self) -> &[U256] {
        &self.amounts_out
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub fn diagnostics(&self) -> Option<&GreedyDiagnostics> {
        self.diagnostics.as_ref()
    }
}

/// Response from mev_searchGreedyFlash.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchGreedyFlashResponse {
    results: Vec<GreedyComboResult>,
}

impl SearchGreedyFlashResponse {
    pub fn new(results: Vec<GreedyComboResult>) -> Self {
        Self { results }
    }
    pub fn results(&self) -> &[GreedyComboResult] {
        &self.results
    }
}

/// Hex encoding for 4-byte selectors.
mod selector_hex {
    use serde::{self, Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(bytes: &[u8; 4], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&format!("0x{}", hex::encode(bytes)))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[u8; 4], D::Error>
    where
        D: Deserializer<'de>,
    {
        let s: String = String::deserialize(deserializer)?;
        let s = s.strip_prefix("0x").unwrap_or(&s);
        let bytes = hex::decode(s).map_err(serde::de::Error::custom)?;
        if bytes.len() != 4 {
            return Err(serde::de::Error::custom("selector must be 4 bytes"));
        }
        let mut arr = [0u8; 4];
        arr.copy_from_slice(&bytes);
        Ok(arr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::address;

    #[test]
    fn test_hop_serde_roundtrip() {
        let hop = RpcHop::new(
            address!("0x0000000000000000000000000000000000000001"),
            1,
            true,
            address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
            address!("0x0000000000000000000000000000000000000002"),
            30,
            60,
            Address::ZERO,
            B256::ZERO,
            [0xa6, 0x41, 0x7e, 0xd6],
            0i16,
            1i16,
        );
        let json = serde_json::to_string(&hop).unwrap();
        let decoded: RpcHop = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.pool(), hop.pool());
        assert_eq!(decoded.dex(), hop.dex());
        assert_eq!(decoded.zero_for_one(), hop.zero_for_one());
        assert_eq!(decoded.selector(), hop.selector());
        assert_eq!(decoded.idx1(), hop.idx1());
    }

    #[test]
    fn test_search_flash_request_serde_roundtrip() {
        let req = SearchFlashArbitrageRequest::new(
            vec![ArbRouteRequest::new(42, vec![], U256::from(100_000_000))],
            Default::default(),
            address!("0x0000000000000000000000000000000000C0FFEE"),
            address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
            address!("0x0000000000000000000000000000000000000001"),
            address!("0x0000000000000000000000000000000000000002"),
            address!("0x0000000000000000000000000000000000000001"),
            21_000_000,
            None,
            StateOverride::default(),
            4,
            5000,
            0,
        );
        let json = serde_json::to_string(&req).unwrap();
        let decoded: SearchFlashArbitrageRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.routes().len(), 1);
        assert_eq!(decoded.routes()[0].chain_id(), 42);

        assert_eq!(decoded.state_block(), 21_000_000);
        assert_eq!(decoded.timeout_ms(), 5000);
        assert_eq!(decoded.threads(), 4);
    }

    #[test]
    fn test_flash_arb_result_serde_roundtrip() {
        let result = FlashArbRouteResult::new(
            1,
            U256::from(100_000),
            "0xabcdef".into(),
            vec![
                [U256::from(1000), U256::from(950)],
                [U256::from(950), U256::from(1100)],
            ],
            vec![],
            None,
            None,
        );
        let json = serde_json::to_string(&result).unwrap();
        let decoded: FlashArbRouteResult = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.chain_id(), 1);
        assert_eq!(decoded.best_amount_profit(), U256::from(100_000));
        assert_eq!(decoded.calldata(), "0xabcdef");
        assert_eq!(decoded.amounts().len(), 2);
        assert_eq!(decoded.amounts()[0][0], U256::from(1000));
        assert_eq!(decoded.amounts()[0][1], U256::from(950));
        assert!(decoded.error().is_none());
    }

    #[test]
    fn test_flash_arb_result_with_error() {
        let result = FlashArbRouteResult::new(
            2,
            U256::ZERO,
            String::new(),
            vec![],
            vec![],
            Some("execution reverted".into()),
            None,
        );
        let json = serde_json::to_string(&result).unwrap();
        let decoded: FlashArbRouteResult = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.error(), Some("execution reverted"));
        assert!(decoded.calldata().is_empty());
        assert!(decoded.amounts().is_empty());
    }

    #[test]
    fn test_flash_response_serde_roundtrip() {
        let resp = SearchFlashArbitrageResponse::new(vec![
            FlashArbRouteResult::new(
                1,
                U256::from(100_000),
                "0xab".into(),
                vec![[U256::from(100), U256::from(90)]],
                vec![],
                None,
                None,
            ),
            FlashArbRouteResult::new(
                2,
                U256::ZERO,
                String::new(),
                vec![],
                vec![],
                Some("reverted".into()),
                None,
            ),
        ]);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: SearchFlashArbitrageResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.results().len(), 2);
        assert!(decoded.results()[0].error().is_none());
        assert!(decoded.results()[1].error().is_some());
    }

    #[test]
    fn test_victim_tx_serde_roundtrip() {
        let victim = RpcVictimTx::new(
            address!("0x0000000000000000000000000000000000000001"),
            address!("0x0000000000000000000000000000000000000002"),
            U256::from(1_000_000_000_000_000_000u128),
            "0xabcdef".into(),
            300_000,
        );
        let json = serde_json::to_string(&victim).unwrap();
        let decoded: RpcVictimTx = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.sender(), victim.sender());
        assert_eq!(decoded.to(), victim.to());
        assert_eq!(decoded.value(), victim.value());
        assert_eq!(decoded.calldata(), "0xabcdef");
        assert_eq!(decoded.gas_limit(), 300_000);
    }

    #[test]
    fn test_pool_sandwich_candidate_serde_roundtrip() {
        let candidate = PoolSandwichCandidate::new(
            RpcVictimTx::new(
                address!("0x0000000000000000000000000000000000000001"),
                address!("0x0000000000000000000000000000000000000002"),
                U256::ZERO,
                "0x".into(),
                21000,
            ),
            RpcHop::new(
                address!("0x0000000000000000000000000000000000000010"),
                0,
                true,
                address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
                address!("0x0000000000000000000000000000000000000003"),
                30,
                0,
                Address::ZERO,
                B256::ZERO,
                [0u8; 4],
                0i16,
                0i16,
            ),
            true,
        );
        let json = serde_json::to_string(&candidate).unwrap();
        let decoded: PoolSandwichCandidate = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.victim().gas_limit(), 21000);
        assert!(decoded.weth_is_token0());
        assert_eq!(decoded.pool().fee_bps(), 30);
    }

    #[test]
    fn test_search_pool_sandwich_request_serde_roundtrip() {
        let req = SearchPoolSandwichRequest::new(
            vec![],
            U256::from(50_000_000_000_000_000_000u128),
            address!("0x0000000000000000000000000000000000C0FFEE"),
            address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
            Default::default(),
            21_000_000,
            None,
            StateOverride::default(),
        );
        let json = serde_json::to_string(&req).unwrap();
        let decoded: SearchPoolSandwichRequest = serde_json::from_str(&json).unwrap();
        assert!(decoded.candidates().is_empty());

        assert_eq!(decoded.state_block(), 21_000_000);
        assert_eq!(
            decoded.max_front_run(),
            U256::from(50_000_000_000_000_000_000u128)
        );
    }

    #[test]
    fn test_pool_sandwich_result_serde_roundtrip() {
        let resp = SearchPoolSandwichResponse::new(vec![
            PoolSandwichResult::new(
                0,
                U256::from(1_000_000_000_000_000_000u128),
                U256::from(50_000_000_000_000_000u128),
                None,
            ),
            PoolSandwichResult::new(1, U256::ZERO, U256::ZERO, Some("victim reverted".into())),
        ]);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: SearchPoolSandwichResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.results().len(), 2);
        assert!(decoded.results()[0].error().is_none());
        assert_eq!(decoded.results()[1].error(), Some("victim reverted"));
    }

    #[test]
    fn test_next_base_fee_request_serde() {
        let req = NextBaseFeeRequest::new(21_000_000);
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"stateBlock\""));
        let decoded: NextBaseFeeRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.state_block(), 21_000_000);
    }

    #[test]
    fn test_next_base_fee_request_required_field() {
        // state_block is required — missing field must fail deserialization
        let json = r#"{}"#;
        assert!(serde_json::from_str::<NextBaseFeeRequest>(json).is_err());
    }

    #[test]
    fn test_next_base_fee_response_serde() {
        let resp = NextBaseFeeResponse::new(1_000_000_000, 24_000_000);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: NextBaseFeeResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.base_fee(), 1_000_000_000);
        assert_eq!(decoded.block_number(), 24_000_000);
    }

    #[test]
    fn test_block_override_serde_roundtrip() {
        let bo = BlockOverride {
            block_number: Some(21_000_000),
            timestamp: Some(1_700_000_000),
            base_fee: Some(1_000_000_000),
        };
        let json = serde_json::to_string(&bo).unwrap();
        assert!(json.contains("\"blockNumber\""));
        assert!(json.contains("\"timestamp\""));
        assert!(json.contains("\"baseFee\""));
        let decoded: BlockOverride = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.block_number, Some(21_000_000));
        assert_eq!(decoded.timestamp, Some(1_700_000_000));
        assert_eq!(decoded.base_fee, Some(1_000_000_000));
    }

    #[test]
    fn test_block_override_default_is_none() {
        let bo = BlockOverride::default();
        assert!(bo.block_number.is_none());
        assert!(bo.timestamp.is_none());
        assert!(bo.base_fee.is_none());
        let json = serde_json::to_string(&bo).unwrap();
        assert_eq!(json, "{}");
    }

    #[test]
    fn test_flash_request_no_block_override() {
        // state_block required, blockOverride optional
        let json = r#"{
            "routes": [],

            "simulatorAddress": "0x0000000000000000000000000000000000C0FFEE",
            "weth": "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "operator": "0x0000000000000000000000000000000000000001",
            "vault": "0x0000000000000000000000000000000000000002",
            "mevContract": "0x0000000000000000000000000000000000000001",
            "stateBlock": 21000000
        }"#;
        let req: SearchFlashArbitrageRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.state_block(), 21_000_000);
        assert!(req.block_override().is_none());
        assert!(req.state_overrides().is_empty());
    }

    #[test]
    fn test_flash_request_missing_state_block_fails() {
        // state_block is required — deserialization must fail without it
        let json = r#"{
            "routes": [],

            "simulatorAddress": "0x0000000000000000000000000000000000C0FFEE",
            "weth": "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "operator": "0x0000000000000000000000000000000000000001",
            "mevContract": "0x0000000000000000000000000000000000000001"
        }"#;
        assert!(serde_json::from_str::<SearchFlashArbitrageRequest>(json).is_err());
    }

    #[test]
    fn test_flash_request_with_block_override() {
        let json = r#"{
            "routes": [],

            "simulatorAddress": "0x0000000000000000000000000000000000C0FFEE",
            "weth": "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "operator": "0x0000000000000000000000000000000000000001",
            "vault": "0x0000000000000000000000000000000000000002",
            "mevContract": "0x0000000000000000000000000000000000000001",
            "stateBlock": 21000000,
            "blockOverride": {"blockNumber": 21000001, "baseFee": 1000000000, "timestamp": 1700000012}
        }"#;
        let req: SearchFlashArbitrageRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.state_block(), 21_000_000);
        let bo = req.block_override().cloned().unwrap();
        assert_eq!(bo.block_number, Some(21_000_001));
        assert_eq!(bo.base_fee, Some(1_000_000_000));
        assert_eq!(bo.timestamp, Some(1_700_000_012));
    }

    #[test]
    fn test_search_step_serde_decimal() {
        let step = SearchStep::new(
            U256::from(1_000_000_000_000_000_000u128),
            U256::from(500_000_000_000_000u128),
            Some("Error: REPAY!".into()),
            42,
        );
        let json = serde_json::to_string(&step).unwrap();
        // Amounts serialized as decimal strings
        assert!(json.contains("\"1000000000000000000\""));
        assert!(json.contains("\"500000000000000\""));
        let decoded: SearchStep = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.amount, U256::from(1_000_000_000_000_000_000u128));
        assert_eq!(decoded.profit, U256::from(500_000_000_000_000u128));
        assert_eq!(decoded.revert, Some("Error: REPAY!".into()));
        assert_eq!(decoded.elapsed_ms, 42);
    }

    #[test]
    fn test_search_step_no_revert_skips_field() {
        let step = SearchStep::new(U256::from(100u64), U256::from(50u64), None, 1);
        let json = serde_json::to_string(&step).unwrap();
        assert!(!json.contains("\"revert\""));
    }

    #[test]
    fn test_search_diagnostics_serde_roundtrip() {
        let mut diag = SearchDiagnostics::new(SearchStrategy::Binary, 3, 0);
        diag.add_step(
            U256::from(1000u64),
            U256::ZERO,
            Some("Error: REPAY!".into()),
            5,
            vec![],
            vec![],
        );
        diag.add_step(
            U256::from(500u64),
            U256::from(100u64),
            None,
            3,
            vec![],
            vec![],
        );
        diag.add_step(
            U256::from(750u64),
            U256::ZERO,
            Some("Error: REPAY!".into()),
            4,
            vec![],
            vec![],
        );
        diag.finalize(12, false, 1000, 988);

        let json = serde_json::to_string(&diag).unwrap();
        // Decimal strings in JSON
        assert!(json.contains("\"bestAmountIn\":\"500\""));
        assert!(json.contains("\"bestProfit\":\"100\""));
        let decoded: SearchDiagnostics = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.steps().len(), 3);
        assert_eq!(decoded.reverts().len(), 1); // deduped
        assert_eq!(decoded.reverts()[0], "Error: REPAY!");
        assert!(!decoded.cancelled());
    }

    #[test]
    fn test_search_diagnostics_revert_dedup_preserves_order() {
        let mut diag = SearchDiagnostics::new(SearchStrategy::Brute, 2, 0);
        diag.add_step(
            U256::from(100u64),
            U256::ZERO,
            Some("A".into()),
            1,
            vec![],
            vec![],
        );
        diag.add_step(
            U256::from(90u64),
            U256::ZERO,
            Some("B".into()),
            1,
            vec![],
            vec![],
        );
        diag.add_step(
            U256::from(80u64),
            U256::ZERO,
            Some("A".into()),
            1,
            vec![],
            vec![],
        ); // dup
        diag.add_step(
            U256::from(70u64),
            U256::ZERO,
            Some("C".into()),
            1,
            vec![],
            vec![],
        );
        diag.add_step(
            U256::from(60u64),
            U256::ZERO,
            Some("B".into()),
            1,
            vec![],
            vec![],
        ); // dup

        assert_eq!(diag.reverts(), &["A", "B", "C"]);
        assert_eq!(diag.steps().len(), 5);
    }

    #[test]
    fn test_search_diagnostics_best_step_idx() {
        let mut diag = SearchDiagnostics::new(SearchStrategy::Binary, 3, 0);
        diag.add_step(
            U256::from(1000u64),
            U256::ZERO,
            Some("Error: REPAY!".into()),
            5,
            vec![],
            vec![],
        );
        diag.add_step(
            U256::from(500u64),
            U256::from(100u64),
            None,
            3,
            vec![],
            vec![],
        );
        diag.add_step(
            U256::from(400u64),
            U256::from(50u64),
            None,
            4,
            vec![],
            vec![],
        );

        let json = serde_json::to_string(&diag).unwrap();
        assert!(json.contains("\"bestStepIdx\":1")); // step 1 has highest profit (100)
    }

    #[test]
    fn test_search_diagnostics_best_step_idx_none_when_no_profit() {
        let mut diag = SearchDiagnostics::new(SearchStrategy::Binary, 3, 0);
        diag.add_step(
            U256::from(1000u64),
            U256::ZERO,
            Some("Error: REPAY!".into()),
            5,
            vec![],
            vec![],
        );

        let json = serde_json::to_string(&diag).unwrap();
        assert!(!json.contains("\"bestStepIdx\"")); // skipped when None
    }

    #[test]
    fn test_search_diagnostics_cancelled_flag() {
        let mut diag = SearchDiagnostics::new(SearchStrategy::Binary, 3, 0);
        assert!(!diag.cancelled());
        diag.finalize(100, true, 1000, 900);
        assert!(diag.cancelled());

        let json = serde_json::to_string(&diag).unwrap();
        assert!(json.contains("\"cancelled\":true"));
        let decoded: SearchDiagnostics = serde_json::from_str(&json).unwrap();
        assert!(decoded.cancelled());
    }

    #[test]
    fn test_search_diagnostics_cancelled_defaults_false() {
        let json = r#"{"strategy":"binary","reverts":[],"steps":[],"elapsedMs":0,"bestAmountIn":"0","bestProfit":"0"}"#;
        let decoded: SearchDiagnostics = serde_json::from_str(json).unwrap();
        assert!(!decoded.cancelled());
    }

    #[test]
    fn test_flash_arb_result_with_diagnostics() {
        let mut diag = SearchDiagnostics::new(SearchStrategy::Binary, 3, 0);
        diag.add_step(
            U256::from(1000u64),
            U256::from(50u64),
            None,
            10,
            vec![],
            vec![],
        );
        diag.finalize(10, false, 1000, 990);

        let result = FlashArbRouteResult::new(
            42,
            U256::from(50u64),
            "0xab".into(),
            vec![[U256::from(1000), U256::from(950)]],
            vec![],
            None,
            Some(diag),
        );

        let json = serde_json::to_string(&result).unwrap();
        let decoded: FlashArbRouteResult = serde_json::from_str(&json).unwrap();
        assert!(decoded.diagnostics().is_some());
        let d = decoded.diagnostics().unwrap();
        assert_eq!(d.steps().len(), 1);
        assert!(!d.cancelled());
    }

    #[test]
    fn test_flash_arb_result_without_diagnostics_skips_field() {
        let result =
            FlashArbRouteResult::new(1, U256::ZERO, String::new(), vec![], vec![], None, None);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("\"diagnostics\""));
    }

    #[test]
    fn test_pool_sandwich_request_no_block_override() {
        let json = r#"{
            "candidates": [],
            "maxFrontRun": "0x0",

            "simulatorAddress": "0x0000000000000000000000000000000000C0FFEE",
            "weth": "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "stateBlock": 21000000
        }"#;
        let req: SearchPoolSandwichRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.state_block(), 21_000_000);
        assert!(req.block_override().is_none());
        assert!(req.state_overrides().is_empty());
    }

    #[test]
    fn test_create_access_list_request_serde_roundtrip() {
        let mut state_overrides = StateOverride::default();
        state_overrides.insert(
            address!("0x0000000000000000000000000000000000C0FFEE"),
            alloy_rpc_types_eth::state::AccountOverride {
                code: Some(alloy_primitives::Bytes::from(vec![0x60, 0x80])),
                ..Default::default()
            },
        );
        let tx = alloy_rpc_types_eth::TransactionRequest {
            from: Some(address!("0x0000000000000000000000000000000000000001")),
            to: Some(alloy_primitives::TxKind::Call(address!(
                "0x0000000000000000000000000000000000C0FFEE"
            ))),
            value: Some(U256::from(42u64)),
            gas: Some(500_000),
            max_fee_per_gas: Some(30_000_000_000u128),
            ..Default::default()
        };
        let req = CreateAccessListRequest::new(
            tx,
            21_000_000,
            Some(BlockOverride {
                block_number: Some(21_000_001),
                timestamp: Some(1_700_000_012),
                base_fee: Some(30_000_000_000),
            }),
            state_overrides,
        );
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"stateBlock\":21000000"));
        let decoded: CreateAccessListRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.state_block(), 21_000_000);
        assert_eq!(
            decoded.tx().from,
            Some(address!("0x0000000000000000000000000000000000000001"))
        );
        assert_eq!(decoded.tx().gas, Some(500_000));
        let bo = decoded.block_override().unwrap();
        assert_eq!(bo.block_number, Some(21_000_001));
        assert_eq!(bo.base_fee, Some(30_000_000_000));
        assert_eq!(decoded.state_overrides().len(), 1);
    }

    #[test]
    fn test_create_access_list_request_missing_state_block_fails() {
        let json = r#"{"tx":{"from":"0x0000000000000000000000000000000000000001"}}"#;
        assert!(serde_json::from_str::<CreateAccessListRequest>(json).is_err());
    }

    #[test]
    fn test_create_access_list_request_no_overrides() {
        let json = r#"{
            "tx": {"from": "0x0000000000000000000000000000000000000001"},
            "stateBlock": 21000000
        }"#;
        let req: CreateAccessListRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.state_block(), 21_000_000);
        assert!(req.block_override().is_none());
        assert!(req.state_overrides().is_empty());
    }

    #[test]
    fn test_create_access_list_response_serde_roundtrip() {
        let access_list =
            alloy_eips::eip2930::AccessList(vec![alloy_eips::eip2930::AccessListItem {
                address: address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
                storage_keys: vec![B256::ZERO],
            }]);
        let resp = CreateAccessListResponse::new(access_list, 150_000);
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"gasUsed\":150000"));
        let decoded: CreateAccessListResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.gas_used(), 150_000);
        assert_eq!(decoded.access_list().0.len(), 1);
        assert_eq!(decoded.access_list().0[0].storage_keys.len(), 1);
    }

    // ── Flash Sandwich types ──

    fn sandwich_sample_hop() -> RpcHop {
        RpcHop::new(
            address!("0x0000000000000000000000000000000000000001"),
            0,
            true,
            address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
            address!("0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"),
            30,
            0,
            Address::ZERO,
            B256::ZERO,
            [0x02, 0x2c, 0x0d, 0x9f],
            0i16,
            0i16,
        )
    }

    fn sample_sandwich_route() -> SandwichRouteRequest {
        let hop = sandwich_sample_hop();
        let victim = VictimTx::new(alloy_primitives::Bytes::from(vec![0x02, 0xf8, 0x70]), false);
        SandwichRouteRequest::new(42, vec![hop], U256::from(1_000_000u64), vec![victim])
    }

    #[test]
    fn test_sandwich_route_request_serde_roundtrip() {
        let route = sample_sandwich_route();
        let json = serde_json::to_string(&route).unwrap();
        assert!(json.contains("\"chainId\":42"));
        let decoded: SandwichRouteRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.chain_id(), 42);
        assert_eq!(decoded.hops().len(), 1);
        assert_eq!(decoded.victim_txs().len(), 1);
        assert!(!decoded.victim_txs()[0].allow_revert());
    }

    #[test]
    fn test_sandwich_request_serde_roundtrip() {
        let route = sample_sandwich_route();
        let req = SearchSandwichRequest::new(
            vec![route],
            SearchStrategy::Binary,
            address!("0x0000000000000000000000000000000000C0FFEE"),
            address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
            address!("0x0000000000000000000000000000000000000001"),
            address!("0x0000000000000000000000000000000000000001"),
            address!("0x0000000000000000000000000000000000DEAD01"),
            21_000_000,
            None,
            StateOverride::default(),
            5000,
            0,
        );
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"stateBlock\":21000000"));
        let decoded: SearchSandwichRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.routes().len(), 1);
        assert_eq!(decoded.routes()[0].chain_id(), 42);
        assert_eq!(decoded.strategy(), SearchStrategy::Binary);
        assert_eq!(decoded.timeout_ms(), 5000);
    }

    #[test]
    fn test_sandwich_result_serde_roundtrip() {
        let result = SandwichRouteResult::new(
            42,
            U256::from(1_000_000u64),
            U256::from(500_000u64),
            "0xdead".into(),
            "0xbeef".into(),
            vec![[U256::from(100u64), U256::from(95u64)]],
            vec![[U256::from(95u64), U256::from(90u64)]],
            vec![150],
            vec![230],
            None,
            None,
        );
        let json = serde_json::to_string(&result).unwrap();
        // U256 serialized as hex strings by alloy default serde
        assert!(json.contains("\"frontProfit\""));
        assert!(json.contains("\"backProfit\""));
        let decoded: SandwichRouteResult = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.chain_id(), 42);
        assert_eq!(decoded.front_profit(), U256::from(1_000_000u64));
        assert_eq!(decoded.back_profit(), U256::from(500_000u64));
        assert_eq!(decoded.front_calldata(), "0xdead");
        assert_eq!(decoded.back_calldata(), "0xbeef");
        assert_eq!(decoded.front_amounts().len(), 1);
        assert_eq!(decoded.back_amounts().len(), 1);
        assert_eq!(decoded.front_impacts(), &[150]);
        assert_eq!(decoded.back_impacts(), &[230]);
        assert!(decoded.error().is_none());
    }

    #[test]
    fn test_sandwich_response_serde_roundtrip() {
        let result = SandwichRouteResult::new(
            1,
            U256::ZERO,
            U256::ZERO,
            String::new(),
            String::new(),
            vec![],
            vec![],
            vec![],
            vec![],
            Some("test error".into()),
            None,
        );
        let resp = SearchSandwichResponse::new(vec![result]);
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: SearchSandwichResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.results().len(), 1);
        assert_eq!(decoded.results()[0].error(), Some("test error"));
    }
}
