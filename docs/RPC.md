# `mev_` RPC namespace — reference

This file is the canonical reference for the JSON-RPC methods exposed by `reth-mev` under the `mev_` namespace. Source of truth: [`src/rpc/mev_api.rs`](../src/rpc/mev_api.rs) (jsonrpsee `#[rpc]` trait) and [`src/rpc/types.rs`](../src/rpc/types.rs) (request / response structs). If this document and the source disagree, the source wins — please open an issue.

## Conventions

- **Transport:** HTTP / WS / IPC, gated by `--http.api mev,...` / `--ws.api mev,...`. Enabled by `--enable-mev` (default: true).
- **Blocking:** 8 of 9 methods are marked `#[method(blocking)]` — they run on a dedicated `rayon` pool, never on the tokio reactor. Only `mev_nextBaseFee` is non-blocking.
- **Field naming:** all request / response structs are `#[serde(rename_all = "camelCase")]`. Rust `snake_case` field names become `camelCase` over the wire (`state_block` → `stateBlock`, `block_override` → `blockOverride`, etc.).
- **`U256` amounts** are serialised as **decimal strings**, never hex or numbers. `"1000000000"` (wei) is the wire form.
- **`Vec<[U256; 2]>` amounts** become `[["123", "456"], ...]` (decimal strings inside fixed-size pairs).
- **`selector` field** (`[u8; 4]`) is serialised as a `"0x..."` 4-byte hex string.
- **Addresses** use checksum-cased EIP-55 strings: `"0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"`.
- **`state_block` vs `blockOverride`** is a hard separation:
  - `state_block` (`u64`) selects which DB snapshot to load via `provider.history_by_block_number(n)`. Storage, balances, code at that block.
  - `blockOverride.{blockNumber, timestamp, baseFee}` (all optional `u64`) controls what the EVM environment reports through the `NUMBER`, `TIMESTAMP`, `BASEFEE` opcodes. Independent from `state_block`.
- **The node never guesses defaults.** Required fields (`stateBlock`, `weth`, `simulatorAddress`, `mevContract`, `operator`, `vault`) must be present; missing fields are an RPC error, not a fallback.
- **Deadlines** (`timeoutMs`) propagate end-to-end. `0` or absent means no deadline. When the deadline fires mid-search, the route returns best-so-far and sets `diagnostics.cancelled = true`.
- **Honeypot-safe simulation:** `tx.caller = operator` (real EOA), `mevContract` = real address where the dispatcher bytecode is overridden in. Pools see the same `msg.sender` they will see on-chain.

## Common types

### `BlockOverride`

```jsonc
{
  "blockNumber": 19000000,    // optional; NUMBER opcode value
  "timestamp":   1700000000,  // optional; TIMESTAMP opcode value
  "baseFee":     20000000000  // optional; BASEFEE opcode value
}
```

Omitted fields fall through to the values from the block at `stateBlock`. The struct is `default = empty`, so `{}` is valid.

### `StateOverride`

Re-exported from [`alloy_rpc_types_eth::state::StateOverride`](https://github.com/alloy-rs/alloy). A map `Address → AccountOverride` where `AccountOverride` is:

```jsonc
{
  "0xpoolAddr...": {
    "code":        "0x60...",                 // optional bytecode
    "balance":     "1000000000000000000",     // optional decimal-string wei
    "nonce":       42,                        // optional u64
    "state":       { "0xslot": "0xvalue" },   // overwrite entire storage
    "stateDiff":   { "0xslot": "0xvalue" }    // patch specific slots
  }
}
```

`state` and `stateDiff` are mutually exclusive; use `stateDiff` when you only need to change a few slots.

### `RpcHop`

A single swap step in an arbitrage route. Fields exactly mirror `RouteSimulator.sol`'s `Hop` struct.

| Field | Type | Notes |
|---|---|---|
| `pool` | address | DEX pool address |
| `dex` | u8 | DEX type — see **Dex enum** below |
| `zeroForOne` | bool | `true` = swap token0 → token1 |
| `tokenIn` | address | input token (must match pool's token0 or token1 per `zeroForOne`) |
| `tokenOut` | address | output token |
| `feeBps` | u32 | pool fee in bips (3000 = 0.3 %); used by V2 adaptive amountOut compute |
| `tickSpacing` | i32 | V3/V4 tick spacing |
| `hooks` | address | V4 hooks address (`0x0...0` if none) |
| `poolId` | bytes32 | Balancer poolId / V4 poolId; `0x0...0` for V2/V3 |
| `selector` | `"0x" + 4 hex bytes` | swap selector — `0x022c0d9f` (V2), `0x128acb08` (V3), etc. |
| `idx0`, `idx1` | i16 | Curve / V4 token indices |
| `to` | address | optional override recipient; defaults to `0x0...0` |

**Dex enum (u8):**

| Value | DEX |
|---:|---|
| `0` | Uniswap V2 |
| `1` | Uniswap V3 |
| `2` | Uniswap V4 |
| `3` | Balancer V2 |
| `4` | Curve |
| `5` | Unknown / generic |
| `6` | Balancer V1 |
| `7` | FluidDex |
| `8` | DODO V2 |

### `VictimTx`

A raw signed transaction to apply before backrun / between sandwich legs.

```jsonc
{
  "signed":      "0x02f8...",  // RLP-encoded signed tx bytes (EIP-2718 envelope)
  "allowRevert": false         // if true, victim is allowed to revert without aborting the chain
}
```

### `RpcVictimTx` (only `searchPoolSandwich`)

An *unsigned* victim — fields are explicit rather than RLP-decoded. Use for sandwich simulation where the bot has already decoded the mempool tx.

```jsonc
{
  "sender":   "0x...",
  "to":       "0x...",
  "value":    "0",
  "calldata": "0xa9059cbb...",
  "gasLimit": 200000
}
```

### `SearchStrategy`

Serialised as a camelCase string. Default: `"binary"`.

| Variant | Wire | Use for |
|---|---|---|
| `Binary` | `"binary"` | Monotonic profit-vs-borrow (most flash arbs). 1-wei precision. |
| `Ternary` | `"ternary"` | Unimodal but non-monotone curves (concave with a peak — slippage outruns price impact). |
| `Brute` | `"brute"` | Drop one digit per step (geth-mev `BruteModeTen`). |
| `BruteHalf` | `"bruteHalf"` | Halve each step. |
| `BrutePercent` | `"brutePercent"` | Subtract 15 % each step. |
| `Golden` | `"golden"` | Golden-section search — fewer evals than ternary on continuous unimodal curves. |

### `ArbRouteRequest`

```jsonc
{
  "chainId": 1,
  "hops":    [ /* RpcHop[] */ ],
  "hi":      "100000000000000000000"   // wei decimal string — per-route upper bound for binary search
}
```

### `SearchDiagnostics`

Per-route diagnostics returned inside `FlashArbRouteResult.diagnostics`:

| Field | Type | Notes |
|---|---|---|
| `strategy` | `SearchStrategy` | as used |
| `hops` | u64 | route length |
| `cancelled` | bool | true if deadline cut the search |
| `elapsedMs` | u64 | total search time |
| `bestAmountIn` | decimal string | borrow amount at best step |
| `bestProfit` | decimal string | wei profit at best step |
| `bestStepIdx` | u64? | index in `steps[]` |
| `reverts` | string[] | unique revert reasons in first-seen order |
| `steps` | `SearchStep[]` | per-iteration trace |
| `deadlineMs` | `{ start: u64, finish: u64 }`? | timeout given / remaining when search ended |
| `slippageBips` | u16 | slippage guard passed to `simulateFlash` |

`SearchStep`:

```jsonc
{
  "amount":     "1000000000",    // borrow amount tested
  "profit":     "5000000",       // wei profit
  "revert":     "Error: ...",    // optional revert reason
  "elapsedMs":  3,
  "deadlineMs": 197,             // ms remaining when this step finished
  "amounts":   [["1000000000", "997000"], ...],  // per-hop [in, out]
  "impacts":   [12, 8]                            // per-hop bips
}
```

### `SandwichLegResult`, `VictimResult`, `SandwichDiagnostics`

`SandwichLegResult` (front or back leg of one binary-search step):

```jsonc
{ "amounts": [["..","..."], ...], "impacts": [..], "revert": "..." }
```

`VictimResult`:

```jsonc
{ "status": "ok" | "revert", "allowedRevert": false, "revertReason": "..." }
```

`SandwichDiagnostics` adds per-step `front` / `victims` / `back` breakdown to the standard diagnostics shape.

---

## Methods

### `mev_searchFlashArbitrage`

Batch flash-arbitrage search across N routes. Each route gets its own MDBX read tx and its own `revm` `CacheDB`; routes run in parallel on a `rayon` pool.

**Blocking:** yes.

**Request — `SearchFlashArbitrageRequest`:**

| Field | Type | Required | Notes |
|---|---|---|---|
| `routes` | `ArbRouteRequest[]` | yes | one entry per candidate route |
| `strategy` | `SearchStrategy` | no | default `"binary"` |
| `simulatorAddress` | address | yes | address where `RouteSimulator` bytecode lives (set via `stateOverrides`) |
| `weth` | address | yes | WETH address (used for profit recipient bookkeeping) |
| `operator` | address | yes | EOA used as `tx.caller`; identical to on-chain `tx.origin` |
| `vault` | address | yes | WETH profit recipient (packed as the trailing `transfer_erc20` in calldata) |
| `mevContract` | address | yes | real on-chain dispatcher address — bytecode overridden here for honeypot-safety |
| `stateBlock` | u64 | yes | which DB snapshot to load |
| `blockOverride` | `BlockOverride?` | no | EVM environment overrides |
| `stateOverrides` | `StateOverride` | no | code / balance / storage overrides (default empty) |
| `threads` | u64 | no | rayon pool size; `0` = all CPUs |
| `timeoutMs` | u64 | no | global deadline; `0` = no deadline |
| `slippageBips` | u16 | no | inserts `balance_check(minWeth)` before sweep in packed calldata |

**Response — `SearchFlashArbitrageResponse`:** `{ "results": FlashArbRouteResult[] }`.

`FlashArbRouteResult`:

| Field | Type | Notes |
|---|---|---|
| `chainId` | u64 | echoed from the route |
| `bestAmountProfit` | decimal string | wei profit at the best step |
| `calldata` | `"0x..."` | full packed MEV.huff calldata for the best step |
| `amounts` | `[[in, out], ...]` | per-hop amounts |
| `impacts` | u16[] | per-hop price impact in bips |
| `error` | string? | populated when ALL search steps reverted |
| `diagnostics` | `SearchDiagnostics?` | per-iteration trace |

**Example request:**

```jsonc
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "mev_searchFlashArbitrage",
  "params": [{
    "routes": [
      {
        "chainId": 1,
        "hops": [
          { "pool": "0x88e6A0c2dDD26FEEb64F039a2c41296FcB3f5640", "dex": 1, "zeroForOne": false,
            "tokenIn": "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "tokenOut": "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48",
            "feeBps": 500, "tickSpacing": 10,
            "hooks": "0x0000000000000000000000000000000000000000",
            "poolId": "0x0000000000000000000000000000000000000000000000000000000000000000",
            "selector": "0x128acb08", "idx0": 0, "idx1": 0,
            "to": "0x0000000000000000000000000000000000000000" },
          { "pool": "0xB4e16d0168e52d35CaCD2c6185b44281Ec28C9Dc", "dex": 0, "zeroForOne": true,
            "tokenIn": "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48",
            "tokenOut": "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "feeBps": 30, "tickSpacing": 0,
            "hooks": "0x0000000000000000000000000000000000000000",
            "poolId": "0x0000000000000000000000000000000000000000000000000000000000000000",
            "selector": "0x022c0d9f", "idx0": 0, "idx1": 0,
            "to": "0x0000000000000000000000000000000000000000" }
        ],
        "hi": "1000000000000000000000"
      }
    ],
    "strategy": "binary",
    "simulatorAddress": "0x000000000000000000000000000000000000bEEF",
    "weth":             "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
    "operator":         "0xDeAd000000000000000000000000000000000001",
    "vault":            "0x000000000000000000000000000000000000000b",
    "mevContract":      "0x00000000000000000000000000000000000000FF",
    "stateBlock":       19000000,
    "blockOverride":    { "baseFee": 20000000000 },
    "stateOverrides": {
      "0x000000000000000000000000000000000000bEEF": { "code": "0x60..." }
    },
    "threads":      0,
    "timeoutMs":    200,
    "slippageBips": 50
  }]
}
```

**Example response (truncated):**

```jsonc
{
  "jsonrpc": "2.0", "id": 1,
  "result": {
    "results": [{
      "chainId": 1,
      "bestAmountProfit": "5123456789012",
      "calldata": "0x10022c0d9f00...",
      "amounts": [["999000000000000000", "1004500000"], ["1004500000", "1000005123456789012"]],
      "impacts": [12, 9],
      "diagnostics": {
        "strategy": "binary", "hops": 2, "cancelled": false, "elapsedMs": 41,
        "bestAmountIn": "999000000000000000", "bestProfit": "5123456789012", "bestStepIdx": 7,
        "reverts": [], "steps": [ /* ... */ ],
        "deadlineMs": { "start": 200, "finish": 159 }, "slippageBips": 50
      }
    }]
  }
}
```

**Behavior:**
- If a route's search reverts on every iteration, that route's `error` is set to the first revert reason and `bestAmountProfit = 0`.
- If `timeoutMs` fires, routes that haven't completed return best-so-far with `diagnostics.cancelled = true`.
- The packed `calldata` is ready for direct submission via a Flashbots bundle — no further encoding needed.

---

### `mev_nextBaseFee`

Predict the next block's base fee from the header at `stateBlock`. Deterministic per EIP-1559; no simulation.

**Blocking:** no.

**Request — `NextBaseFeeRequest`:** `{ "stateBlock": 19000000 }`.

**Response — `NextBaseFeeResponse`:** `{ "baseFee": 21345678901, "blockNumber": 19000001 }`.

**Example:**

```bash
curl -s http://localhost:8545 -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"mev_nextBaseFee","params":[{"stateBlock":19000000}]}'
```

---

### `mev_searchPoolSandwich`

Batch single-pool sandwich search. For each candidate (victim tx + target pool), binary-search the optimal front-run amount; the simulator handles the front → victim → back chain.

**Blocking:** yes.

**Request — `SearchPoolSandwichRequest`:**

| Field | Type | Required | Notes |
|---|---|---|---|
| `candidates` | `PoolSandwichCandidate[]` | yes | victim + pool + token0/token1 layout |
| `maxFrontRun` | decimal string | yes | upper bound for binary search |
| `strategy` | `SearchStrategy` | no | default `"binary"` |
| `simulatorAddress` | address | yes | RouteSimulator address |
| `weth` | address | yes | |
| `stateBlock` | u64 | yes | |
| `blockOverride` | `BlockOverride?` | no | |
| `stateOverrides` | `StateOverride` | no | |

`PoolSandwichCandidate`:

```jsonc
{
  "victim":       { /* RpcVictimTx */ },
  "pool":         { /* RpcHop */ },
  "wethIsToken0": true
}
```

**Response — `SearchPoolSandwichResponse`:** `{ "results": PoolSandwichResult[] }`.

```jsonc
{ "index": 0, "bestAmountIn": "500000000000000000", "bestProfit": "1234567890", "error": null }
```

---

### `mev_createAccessList`

Like `eth_createAccessList` but honours **state + block overrides**. Two-pass: first pass collects the access list with an `AccessListInspector`, second pass validates the tx with the list applied.

**Blocking:** yes.

**Request — `CreateAccessListRequest`:**

| Field | Type | Required | Notes |
|---|---|---|---|
| `tx` | `eth::TransactionRequest` | yes | standard alloy tx request — `from`, `to`, `data`, `value`, `gas`, `maxFeePerGas`, etc. |
| `stateBlock` | u64 | yes | |
| `blockOverride` | `BlockOverride?` | no | |
| `stateOverrides` | `StateOverride` | no | |

**Response — `CreateAccessListResponse`:**

```jsonc
{
  "accessList": [
    { "address": "0x...", "storageKeys": ["0x...", "0x..."] }
  ],
  "gasUsed": 187654
}
```

**Behavior:** always returns success; if the tx reverts at the contract level the gas measurement still completes (revert is part of the bot's expected path for some flows). Connection-level errors (db missing, override invalid) return an RPC error.

---

### `mev_simulateBackrun`

Apply victim txs to state first (committing each one in order, RLP-decoded from `VictimTx.signed`), then run the same flash-arbitrage search as `mev_searchFlashArbitrage` on the post-victim state.

**Blocking:** yes.

**Request — `SimulateBackrunRequest`:**

Same shape as `SearchFlashArbitrageRequest` plus:

| Field | Type | Required |
|---|---|---|
| `victimTxs` | `VictimTx[]` | yes (may be empty) |

**Response — `SimulateBackrunResponse`:** `{ "results": FlashArbRouteResult[] }` (identical shape to `SearchFlashArbitrageResponse`).

**Behavior:**
- Victim txs are applied **in order**; a victim that reverts with `allowRevert = false` aborts the simulation for that route (error in result).
- Victims with `allowRevert = true` are tolerated and the chain continues.
- Each route's flash search uses the post-victim `CacheDB`.

---

### `mev_backrunCreateAccessList`

`mev_createAccessList` with a victim chain applied first. Two-pass with `AccessListInspector`, victims committed before pass 1.

**Blocking:** yes.

**Request — `BackrunCreateAccessListRequest`:**

| Field | Type | Required |
|---|---|---|
| `victimTxs` | `VictimTx[]` | yes |
| `tx` | `eth::TransactionRequest` | yes |
| `stateBlock` | u64 | yes |
| `blockOverride` | `BlockOverride?` | no |
| `stateOverrides` | `StateOverride` | no |

**Response — `CreateAccessListResponse`** (same as `mev_createAccessList`).

---

### `mev_searchSandwich`

Classical sandwich search: for each route, binary-search the optimal front-run `amountIn`. Each search step does **front (commit) → victims (commit) → back (non-commit)** against a **fresh `CacheDB`** — because the front + victims advance state, every binary step needs to start clean.

**Blocking:** yes.

**Request — `SearchSandwichRequest`:**

| Field | Type | Required | Notes |
|---|---|---|---|
| `routes` | `SandwichRouteRequest[]` | yes | each carries its own hops + victim txs |
| `strategy` | `SearchStrategy` | no | default `"binary"` |
| `simulatorAddress` | address | yes | |
| `weth` | address | yes | |
| `operator` | address | yes | tx caller |
| `vault` | address | yes | WETH profit recipient |
| `mevContract` | address | yes | dispatcher address (bytecode override target) |
| `stateBlock` | u64 | yes | |
| `blockOverride` | `BlockOverride?` | no | |
| `stateOverrides` | `StateOverride` | no | |
| `timeoutMs` | u64 | no | |
| `slippageBips` | u16 | no | |

`SandwichRouteRequest`:

```jsonc
{
  "chainId":   1,
  "hops":      [ /* RpcHop[] — front leg; back leg reverses these */ ],
  "hi":        "10000000000000000000",
  "victimTxs": [ /* VictimTx[] */ ]
}
```

**Response — `SearchSandwichResponse`:** `{ "results": SandwichRouteResult[] }`.

`SandwichRouteResult`:

| Field | Type | Notes |
|---|---|---|
| `chainId` | u64 | |
| `frontProfit` | decimal string | wei |
| `backProfit` | decimal string | wei (profit measured at back leg vs front amount-in) |
| `frontCalldata`, `backCalldata` | `"0x..."` | packed MEV.huff calldata for each leg |
| `frontAmounts`, `backAmounts` | `[[in, out], ...]` | per-hop |
| `frontImpacts`, `backImpacts` | u16[] | per-hop bips |
| `error` | string? | aggregated revert if all steps failed |
| `diagnostics` | `SandwichDiagnostics?` | per-step front/victims/back breakdown |

**Behavior:**
- Every binary-search step rebuilds a fresh `CacheDB` from the route's MDBX read tx, then commits front + victims, then runs the back leg non-committing.
- `SandwichDiagnostics.steps[i].victims[j]` reflects each victim's status (`ok` / `revert`) and whether it was marked `allowRevert`.
- Reverts from any of (front, victims, back) flow into `diagnostics.reverts` (first-seen unique).

---

### `mev_sandwichAccessList`

Two-pass access-list builder for the full sandwich pipeline. Pass 1 runs **front → victims → back** with an `AccessListInspector` attached to record per-leg storage touches. Pass 2 replays each leg with its access list applied to measure final gas.

**Blocking:** yes.

**Request — `SandwichAccessListRequest`:**

| Field | Type | Required | Notes |
|---|---|---|---|
| `frontTx` | `eth::TransactionRequest` | yes | bot builds with the correct operator-index gas price |
| `backTx` | `eth::TransactionRequest` | yes | same |
| `victimTxs` | `VictimTx[]` | yes (may be empty) | committed between front and back |
| `stateBlock` | u64 | yes | |
| `blockOverride` | `BlockOverride?` | no | |
| `stateOverrides` | `StateOverride` | no | |

**Response — `SandwichAccessListResponse`:**

```jsonc
{
  "frontAccessList": [ { "address": "0x...", "storageKeys": ["0x..."] } ],
  "frontGasUsed":    187654,
  "backAccessList":  [ { "address": "0x...", "storageKeys": ["0x..."] } ],
  "backGasUsed":     201232
}
```

---

### `mev_searchGreedyFlash`

Batch greedy-allocation simulator. For each combo, a `GreedySimulator` distributes a flash-borrow across N parallel alternative chains (`routes`) using initial per-route `factors` / `losses` priors, then refines with `chunks` greedy iterations. Returns the packed dispatcher calldata for the optimal allocation.

**Blocking:** yes.

**Request — `SearchGreedyFlashRequest`:**

| Field | Type | Required |
|---|---|---|
| `combos` | `GreedyComboRequest[]` | yes |
| `weth` | address | yes |
| `vault` | address | yes |
| `operator` | address | yes |
| `mevContract` | address | yes |
| `stateBlock` | u64 | yes |
| `blockOverride` | `BlockOverride?` | no |
| `stateOverrides` | `StateOverride` | no |
| `threads` | u64 | no |
| `timeoutMs` | u64 | no |
| `slippageBips` | u16 | no |

`GreedyComboRequest`:

```jsonc
{
  "comboId":     42,
  "routes":      [ [/* RpcHop[] for alt 0 */], [/* RpcHop[] for alt 1 */], ... ],
  "initFactors": ["1100000000000000000", "1050000000000000000"],  // initial profit factor per alt
  "initLosses":  ["10000", "20000"],                              // initial loss in bips per alt
  "chunks":      16                                                // greedy refinement iterations
}
```

**Response — `SearchGreedyFlashResponse`:** `{ "results": GreedyComboResult[] }`.

`GreedyComboResult`:

| Field | Type | Notes |
|---|---|---|
| `comboId` | u64 | echoed |
| `profit` | decimal string | total wei profit |
| `calldata` | `"0x..."` | packed dispatcher calldata |
| `allocations` | decimal string[] | wei allocated to each alt route |
| `amountsOut` | decimal string[] | wei out from each alt |
| `error` | string? | populated on failure |
| `diagnostics` | `GreedyDiagnostics?` | timing + cancelled flag + slippage bips |

`GreedyDiagnostics`:

```jsonc
{
  "routesCount": 4,
  "cancelled":   false,
  "elapsedMs":   28,
  "deadlineMs":  { "start": 200, "finish": 172 },
  "slippageBips": 50
}
```

**Behavior:** combos run in parallel via `rayon::par_iter`; each combo runs the full greedy refinement loop on a single thread. Bot must size `chunks` to fit `timeoutMs`.

---

## Error semantics

- **Per-route errors** (`error` field in a result item) are **partial failures** — the RPC call itself succeeds, other routes continue. Use this for revert reasons, deadline cuts, "no profitable path" outcomes.
- **RPC-level errors** (top-level `error` in the JSON-RPC response) indicate request validation failures — missing required fields, malformed addresses, `stateBlock` outside the available history window, victim RLP decode failure, etc. The whole batch fails.
- **The node never silently degrades.** Missing `mevContract` does not default to `0x0...0`; missing `stateBlock` does not default to `latest`. All required fields must be present.

## Cross-link: where the dispatcher bytecode comes from

The simulator bytecode that you inject via `stateOverrides` at `mevContract` (and the on-chain dispatcher that consumes the returned `calldata`) lives in [`amashukov/adaptive-mev-router`](https://github.com/AndreyMashukov/adaptive-mev-router) — see `contracts/RouteSimulatorV2.sol` (off-chain twin) and `contracts/MEV_V2.huff` / `MEV_V2.yul` (on-chain dispatcher). The packed `calldata` returned by `mev_searchFlashArbitrage` / `mev_searchSandwich` / `mev_searchGreedyFlash` is the exact byte-stream that `MEV_V2.huff` will execute.
