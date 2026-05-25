use metrics::{counter, histogram};
use std::time::Instant;

/// Record RPC batch metrics with a method label dimension.
/// All batch RPC methods share the same metric names, distinguished by `method` label.
fn record_rpc_batch(
    method: &'static str,
    start: Instant,
    batch_size: usize,
    errors: usize,
    profitable: usize,
    zero: usize,
) {
    let duration = start.elapsed().as_secs_f64();
    histogram!("mev_rpc_batch_duration_seconds", "method" => method).record(duration);
    histogram!("mev_rpc_batch_size", "method" => method).record(batch_size as f64);
    counter!("mev_rpc_batch_requests_total", "method" => method).increment(1);
    if errors > 0 {
        counter!("mev_rpc_route_errors_total", "method" => method).increment(errors as u64);
    }
    if profitable > 0 {
        counter!("mev_rpc_route_profitable_total", "method" => method).increment(profitable as u64);
    }
    if zero > 0 {
        counter!("mev_rpc_route_zero_total", "method" => method).increment(zero as u64);
    }
}

pub fn record_batch(
    start: Instant,
    batch_size: usize,
    errors: usize,
    profitable: usize,
    zero: usize,
) {
    record_rpc_batch(
        "searchFlashArbitrage",
        start,
        batch_size,
        errors,
        profitable,
        zero,
    );
}

pub fn record_pool_sandwich_batch(start: Instant, batch_size: usize, errors: usize) {
    record_rpc_batch("searchPoolSandwich", start, batch_size, errors, 0, 0);
}

pub fn record_backrun_batch(
    start: Instant,
    batch_size: usize,
    errors: usize,
    profitable: usize,
    zero: usize,
) {
    record_rpc_batch(
        "simulateBackrun",
        start,
        batch_size,
        errors,
        profitable,
        zero,
    );
}

pub fn record_backrun_access_list(start: Instant) {
    record_rpc_batch("backrunCreateAccessList", start, 1, 0, 0, 0);
}

pub fn record_sandwich_access_list(start: Instant) {
    record_rpc_batch("sandwichAccessList", start, 1, 0, 0, 0);
}

pub fn record_greedy_flash_batch(
    start: Instant,
    batch_size: usize,
    errors: usize,
    profitable: usize,
) {
    record_rpc_batch(
        "searchGreedyFlash",
        start,
        batch_size,
        errors,
        profitable,
        0,
    );
}
