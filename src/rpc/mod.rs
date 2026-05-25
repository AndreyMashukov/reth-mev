mod backrun_search;
mod base_fee;
pub(crate) mod context;
mod execute_sim;
mod flash_search;
mod greedy_search;
pub mod mev_api;
mod sandwich_search;

mod metrics;
mod mev_handler;
mod revert;
mod sandwich_sim;
pub(crate) mod search;
mod simulator;
pub mod types;

pub use mev_handler::MevHandler;

pub(crate) const BLOCK_GAS_LIMIT: u64 = 36_000_000;
