// Many getters / Default impls / error variants are forward-looking API surface for
// future RPC clients and aren't all exercised inside this binary itself.
#![allow(dead_code)]
// Clippy categories accepted in this crate:
//   too_many_arguments / type_complexity — RPC method signatures and sol! types mirror an
//     external API surface and can't be simplified without breaking the contract.
//   useless_vec / useless_conversion / needless_late_init / unused_enumerate_index /
//     needless_borrow / single_match / ptr_arg — cosmetic, kept for readability in tests
//     and handlers; not worth a churn-y refactor on a public release.
//   doc_markdown — /// comments use prose, not markdown lint-perfect formatting.
#![allow(
    clippy::too_many_arguments,
    clippy::type_complexity,
    clippy::useless_vec,
    clippy::useless_conversion,
    clippy::needless_late_init,
    clippy::unused_enumerate_index,
    clippy::needless_borrow,
    clippy::single_match,
    clippy::ptr_arg,
    clippy::doc_lazy_continuation,
    clippy::doc_markdown,
    clippy::uninlined_format_args,
    clippy::needless_range_loop
)]

use clap::Parser;
use reth_ethereum::{
    cli::{chainspec::EthereumChainSpecParser, interface::Cli},
    node::EthereumNode,
};

mod rpc;
use rpc::mev_api::MevApiServer;

fn main() {
    Cli::<EthereumChainSpecParser, MevCliExt>::parse()
        .run(|builder, args| async move {
            let handle = builder
                .node(EthereumNode::default())
                .extend_rpc_modules(move |ctx| {
                    if !args.enable_mev {
                        return Ok(());
                    }

                    let provider = ctx.provider().clone();
                    let handler = rpc::MevHandler::new(provider);
                    ctx.modules.merge_configured(handler.into_rpc())?;

                    println!("MEV RPC namespace enabled");
                    Ok(())
                })
                .launch_with_debug_capabilities()
                .await?;

            handle.wait_for_node_exit().await
        })
        .unwrap();
}

/// Custom CLI arguments for reth-mev.
#[derive(Debug, Clone, Copy, Default, clap::Args)]
struct MevCliExt {
    /// Enable the `mev` RPC namespace.
    #[arg(long, default_value_t = true)]
    pub enable_mev: bool,
}
