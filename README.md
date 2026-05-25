# reth-mev

A custom [reth](https://github.com/paradigmxyz/reth) node (v1.11.1) that exposes an extra `mev` JSON-RPC namespace for on-line MEV simulation and search — flash-arbitrage, sandwich, backrun, and access-list generation, all executed inside the node against live MDBX state via `revm`.

[![CI](https://img.shields.io/github/actions/workflow/status/AndreyMashukov/reth-mev/ci.yml?branch=main&label=CI)](https://github.com/AndreyMashukov/reth-mev/actions)
[![Rust](https://img.shields.io/badge/Rust-1.88-orange?logo=rust)](rust-toolchain.toml)
[![Reth](https://img.shields.io/badge/reth-v1.11.1-blue)](https://github.com/paradigmxyz/reth/tree/v1.11.1)
[![License](https://img.shields.io/github/license/AndreyMashukov/reth-mev)](LICENSE)
[![Stars](https://img.shields.io/github/stars/AndreyMashukov/reth-mev?style=social)](https://github.com/AndreyMashukov/reth-mev)

Standard MEV tooling — `mev-inspect`, `artemis`, ad-hoc forking simulators — operates either *post-hoc* over historical blocks or *off-chain* against a remote RPC. `reth-mev` does the opposite: it runs MEV search **inside the node**, on top of the live MDBX state, with each search route getting its own read transaction and its own `revm` `CacheDB`. Searches are parallelised with `rayon` and have a deadline propagated all the way into the inner loop, so a bot can submit a batch of 50 candidate routes with a 200 ms budget and get back the best-profit answer for each — without crossing the network even once.

The eight RPC methods cover the lifecycle of a typical bundle:

- **`mev_searchFlashArbitrage`** — binary / ternary / brute / golden-section search over flash-borrow amount across N hops, returns packed dispatcher calldata + profit.
- **`mev_searchSandwich`** — classical front-run / victim / back-run sandwich, fresh `CacheDB` per binary-search step.
- **`mev_searchPoolSandwich`** — single-pool sandwich.
- **`mev_simulateBackrun`** — apply victim txs first, then flash-arb search the post-victim state.
- **`mev_createAccessList`**, **`mev_backrunCreateAccessList`**, **`mev_sandwichAccessList`** — `eth_createAccessList`-flavoured methods that honour `BlockOverride` + state overrides + (for the latter two) committed victim/front-run state.
- **`mev_nextBaseFee`** — EIP-1559 next-block base fee, deterministic from the current header.

Together with the on-chain executor in [`amashukov/adaptive-mev-router`](https://github.com/AndreyMashukov/adaptive-mev-router), this is the full split-brain MEV stack: dumb fast on-chain dispatcher (Yul + Huff), smart in-node search (this repo), bot logic on top.

## Features

- **`mev` JSON-RPC namespace** — 8 methods, all annotated with `#[blocking]` so they run on a dedicated `rayon` pool (not the tokio reactor).
- **One MDBX read tx per route** — `provider.history_by_block_number(state_block)` per `rayon` thread; full state isolation, no shared cache.
- **Honeypot-safe simulation** — `tx.caller` is the real operator EOA and the dispatcher bytecode is injected via state override at the *real* `mev_contract` address, so pools observe the same `msg.sender` they would on-chain.
- **State-block / EVM-environment split** — `state_block` (which DB snapshot to load) and `BlockOverride { number, timestamp, base_fee }` (what the EVM sees in `NUMBER`/`TIMESTAMP`/`BASEFEE`) are independent inputs; the node never guesses defaults.
- **Deadline propagation** — `SearchContext` is a Go-style cancellation token (`with_timeout(ms)` / `is_expired()` / `remaining()`) checked in every search iteration *and* in the per-route handler, so a 200 ms budget is honoured end-to-end.
- **Four search strategies** — binary search, ternary search, brute (Ten/Half/Percent grids), golden-section. Strategy is per-route, returns best-so-far on deadline.
- **Fresh `CacheDB` per sandwich iteration** — because frontrun + victim txs commit, the binary search needs a clean state each step.
- **Prometheus metrics** — `record_batch` / `record_pool_sandwich_batch` track per-method duration, batch size, error count, profitable / zero-profit counts.
- **MIT licensed.**

## Why amashukov/reth-mev

The reth ecosystem has plenty of execution-extension scaffolding, but no public reference for plugging a *production-shaped MEV simulation surface* directly into the node. The two pain points this repo addresses:

1. **Network round-trips dominate search latency.** Sub-block opportunities don't survive a 50 ms `eth_call` RTT — let alone 50 of them for a route batch. Running search in-process against MDBX collapses that to memory reads.
2. **State-override semantics drift across clients.** Different `eth_call` implementations disagree on what `BlockOverride.timestamp` does vs `state_diff` vs `code` overrides. This node makes the contract explicit: `state_block` selects the DB snapshot, `BlockOverride` parameters reach `tx_env` / `block_env`, and overrides apply to a fresh `CacheDB` layered on top.

## Architecture

```mermaid
flowchart TB
    subgraph Bot["Off-chain bot (your private code)"]
        Scan[Opportunity scanner]
        Submit[Bundle submission]
    end

    subgraph Node["reth-mev (this repo)"]
        Reth[reth v1.11.1 EthereumNode]
        Api["mev_ RPC namespace<br/>jsonrpsee + rayon"]
        Handler[MevHandler]
        Search[search.rs<br/>binary / ternary / brute / golden]
        Sim[execute_sim.rs<br/>apply_overrides + revm CacheDB]
        Mdbx[(MDBX state<br/>per-route read tx)]
        Reth --> Api --> Handler --> Search --> Sim --> Mdbx
    end

    subgraph Chain["amashukov/adaptive-mev-router"]
        RouteSim[RouteSimulatorV2 / GreedySimulatorV2<br/>+ packed opcode dispatcher]
    end

    Scan -->|"mev_searchFlashArbitrage,<br/>mev_searchSandwich, ..."| Api
    RouteSim -.->|"deployed bytecode<br/>injected via state override"| Sim
    Handler -->|"profit + calldata + diagnostics"| Scan
    Submit -.->|"Flashbots bundle"| Reth
```

The bot only talks to the `mev` namespace. The dispatcher bytecode it injects via state override comes from [`amashukov/adaptive-mev-router`](https://github.com/AndreyMashukov/adaptive-mev-router) — that repo's `RouteSimulatorV2` is the off-chain twin of the on-chain `MEV_V2.huff` / `MEV_V2.yul` dispatcher, and produces the exact byte-stream that the on-chain tx will execute.

## RPC reference

All methods live in the `mev` namespace, gated by `--enable-mev` (default `true`). All `blocking` methods run on the `rayon` thread pool, not the tokio reactor.

| Method | Mode | Description |
|---|---|---|
| `mev_searchFlashArbitrage` | blocking | Per-route binary-search over flash-borrow amount, parallel via rayon. Honoured deadline returns best-so-far. |
| `mev_searchSandwich` | blocking | Classical sandwich: front (binary search) → committed victims → back, fresh `CacheDB` per step. |
| `mev_searchPoolSandwich` | blocking | Single-pool sandwich variant. |
| `mev_simulateBackrun` | blocking | Apply RLP-decoded victim txs (commit), then flash-arb search on the post-victim state. |
| `mev_createAccessList` | blocking | Like `eth_createAccessList` but honours state + block overrides. Two-pass with `AccessListInspector`. |
| `mev_backrunCreateAccessList` | blocking | Access list after applying victim txs. |
| `mev_sandwichAccessList` | blocking | Access list for the full front + victims + back pipeline. |
| `mev_nextBaseFee` | non-blocking | EIP-1559 next-block base fee from current header. |

### Request shapes

Types live in `src/rpc/types.rs`. They serialise as `camelCase` JSON; `U256` amounts come over the wire as decimal strings; the `selector` field uses hex.

A flash-arb request looks roughly like:

```jsonc
{
  "operator":     "0x0000000000000000000000000000000000000001",
  "mevContract":  "0x...",            // address where RouteSimulatorV2 bytecode is overridden in
  "stateBlock":   "latest",
  "blockOverride": { "number": "...", "timestamp": "...", "baseFee": "..." },
  "stateOverride": {                  // bytecode + balances + storage diff
    "0x...": { "code": "0x...", "balance": "100000000000000000000" }
  },
  "routes": [
    {
      "hops": [ /* Hop[] — same struct as RouteSimulatorV2.sol */ ],
      "borrowMin": "1000000000",
      "borrowMax": "1000000000000000000",
      "strategy":  "BinarySearch",
      "timeoutMs": 200
    }
  ]
}
```

See `src/rpc/types.rs` (`SearchFlashArbitrageRequest`, `ArbRouteRequest`, `BlockOverride`, etc.) for the canonical shapes — the test module at the bottom of that file has JSON fixtures for every request / response type.

## Search algorithms

All strategies share a small `eval(cache_db, sol_hops, test_amount, ...)` interface so the search loop is decoupled from what it's optimising. Implementations in `src/rpc/search.rs`:

| Strategy | Use case |
|---|---|
| **Binary search** | Monotonic profit-vs-borrow curves (most flash-arb routes). |
| **Ternary search** | Unimodal but non-monotone (concave with a clear peak — happens when slippage outruns price impact). |
| **Brute** (`Ten` / `Half` / `Percent` grids) | When the curve is irregular and a small fixed grid is cheaper than a smart search; also useful for diagnostics. |
| **Golden-section** | Unimodal, continuous, when you want fewer evaluations than ternary. |

The eval call is `transact()` (non-commit) for flash-arb (each iteration starts from the same `CacheDB`) and `transact_commit()` followed by a fresh `CacheDB` for sandwich (because the front-run and victim state need to advance between binary-search steps).

## Honeypot-safe simulation

Faking `msg.sender` to a known contract address is the cheapest way to fail-fast in a simulation that's about to be honeypotted on-chain. `reth-mev` sets `tx.caller = operator` (a real EOA the bot controls) and overrides `RouteSimulatorV2` bytecode at the *real* `mev_contract` address that the bot will later deploy through. Pools (and any reentrancy gates / blacklists they implement) see the same `msg.sender` they will see on-chain, so simulations that pass here have a strong signal of actually executing.

## Deadline propagation

```rust
let ctx = SearchContext::with_timeout(timeout_ms);
routes.par_iter().for_each(|route| {
    if ctx.is_expired() { return; /* skip */ }
    let best = search(strategy, hi, |test| eval(test), &ctx);
    // best is best-so-far if ctx fired during the loop
});
```

The same `ctx` is shared by every parallel route. Inside `search`, every iteration checks `ctx.is_expired()` before invoking the eval. Bots get a guarantee: `mev_searchFlashArbitrage` returns within `timeout_ms + epsilon`, and slow routes simply return whatever they had at the deadline.

## Install / Build

### Docker (recommended)

Pre-built images are published on every push to `main` at [`amashukov/reth-mev`](https://hub.docker.com/r/amashukov/reth-mev) (`linux/amd64` + `linux/arm64`):

```bash
docker pull amashukov/reth-mev:latest
docker run --rm -it -p 8545:8545 -p 30303:30303 \
  -v $HOME/.local/share/reth:/data \
  amashukov/reth-mev:latest node \
    --datadir /data \
    --http --http.api eth,net,web3,mev \
    --enable-mev
```

Or build locally:

```bash
docker build -t reth-mev .
docker run --rm -it -p 8545:8545 -p 30303:30303 \
  -v $HOME/.local/share/reth:/data \
  reth-mev node \
    --datadir /data \
    --http --http.api eth,net,web3,mev \
    --enable-mev
```

The image is `rust:1.88-bookworm` → `debian:bookworm-slim` multi-stage; final image is ~80 MB. `libclang-dev` and `pkg-config` are baked in (reth's build needs them).

### Native

```bash
git clone https://github.com/AndreyMashukov/reth-mev.git
cd reth-mev
cargo build --release            # ~10–15 min cold cache
target/release/reth-mev node --enable-mev <reth args>
```

`rust-toolchain.toml` pins to **Rust 1.88** with `rustfmt` + `clippy` components. The build inherits all standard reth flags (`--datadir`, `--http`, `--ws`, `--ipcpath`, networking, etc.) — `reth-mev` is `reth node` plus the extra namespace.

## Usage

Enable the namespace on the HTTP / WS / IPC server:

```bash
reth-mev node \
  --http --http.api eth,net,web3,mev \
  --ws   --ws.api   eth,net,web3,mev \
  --ipcpath /tmp/reth.ipc \
  --enable-mev
```

From a client:

```bash
curl -s http://localhost:8545 -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"mev_nextBaseFee","params":[]}'
```

For full flash-arb requests, see the JSON fixtures in `src/rpc/types.rs` tests.

## Related repositories

| Repo | Role |
|---|---|
| [`amashukov/adaptive-mev-router`](https://github.com/AndreyMashukov/adaptive-mev-router) | The on-chain Yul + Huff opcode dispatcher + Solidity simulators. Its `RouteSimulatorV2` is the bytecode you inject via `stateOverride` when calling `mev_searchFlashArbitrage`. |

## Quality

- **Rust 1.88 stable**, `rustfmt` + `clippy --all-targets -- -D warnings` clean.
- **`cargo test --release`** — inline `#[cfg(test)] mod tests` next to every module; types have round-trip JSON fixtures.
- **GitHub Actions CI** — `lint` + `test` + `build (release --locked)` + `docker` jobs.
- **`--locked` builds** — `Cargo.lock` committed; reproducible build.
- **Reth tracked at `v1.11.1`** via `git` dependency from `paradigmxyz/reth`.
- **No external runtime crates beyond reth + alloy + revm + jsonrpsee + standard utilities.**
