use jsonrpsee::{core::RpcResult, proc_macros::rpc};

use super::types::{
    BackrunCreateAccessListRequest, CreateAccessListRequest, CreateAccessListResponse,
    NextBaseFeeRequest, NextBaseFeeResponse, SandwichAccessListRequest, SandwichAccessListResponse,
    SearchFlashArbitrageRequest, SearchFlashArbitrageResponse, SearchGreedyFlashRequest,
    SearchGreedyFlashResponse, SearchPoolSandwichRequest, SearchPoolSandwichResponse,
    SearchSandwichRequest, SearchSandwichResponse, SimulateBackrunRequest, SimulateBackrunResponse,
};

#[rpc(server, namespace = "mev")]
pub trait MevApi {
    /// Batch ternary-search N flash arbitrage routes with realistic gas (honeypot-safe).
    #[method(name = "searchFlashArbitrage", blocking)]
    fn search_flash_arbitrage(
        &self,
        req: SearchFlashArbitrageRequest,
    ) -> RpcResult<SearchFlashArbitrageResponse>;

    /// Return predicted next block base fee (EIP-1559).
    #[method(name = "nextBaseFee")]
    fn next_base_fee(&self, req: NextBaseFeeRequest) -> RpcResult<NextBaseFeeResponse>;

    /// Batch binary-search pool sandwich simulations in one call.
    #[method(name = "searchPoolSandwich", blocking)]
    fn search_pool_sandwich(
        &self,
        req: SearchPoolSandwichRequest,
    ) -> RpcResult<SearchPoolSandwichResponse>;

    /// Like eth_createAccessList but with state + block overrides.
    /// Two-pass: first collects access list, second validates with list applied.
    #[method(name = "createAccessList", blocking)]
    fn create_access_list(
        &self,
        req: CreateAccessListRequest,
    ) -> RpcResult<CreateAccessListResponse>;

    /// Simulate backrun: apply victim txs first, then search flash arbitrage on post-victim state.
    #[method(name = "simulateBackrun", blocking)]
    fn simulate_backrun(&self, req: SimulateBackrunRequest) -> RpcResult<SimulateBackrunResponse>;

    /// Like createAccessList but applies victim txs to state first.
    /// Two-pass: apply victims → collect access list with inspector → validate with list applied.
    #[method(name = "backrunCreateAccessList", blocking)]
    fn backrun_create_access_list(
        &self,
        req: BackrunCreateAccessListRequest,
    ) -> RpcResult<CreateAccessListResponse>;

    /// Sandwich: front (simulateFlash + binary search) → victims → back (flashBack).
    /// Both legs are flash arbs through the same chain in opposite directions.
    #[method(name = "searchSandwich", blocking)]
    fn search_sandwich(&self, req: SearchSandwichRequest) -> RpcResult<SearchSandwichResponse>;

    /// Two-pass access list for sandwich: front + victims + back.
    /// Pass 1: collect front and back access lists via AccessListInspector.
    /// Pass 2: validate with access lists applied, measure gas for each leg.
    #[method(name = "sandwichAccessList", blocking)]
    fn sandwich_access_list(
        &self,
        req: SandwichAccessListRequest,
    ) -> RpcResult<SandwichAccessListResponse>;

    /// Batch greedy flash simulation: GreedySimulator on each combo via rayon par_iter.
    #[method(name = "searchGreedyFlash", blocking)]
    fn search_greedy_flash(
        &self,
        req: SearchGreedyFlashRequest,
    ) -> RpcResult<SearchGreedyFlashResponse>;
}
