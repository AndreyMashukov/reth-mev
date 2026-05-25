use alloy_primitives::U256;
use revm::{bytecode::Bytecode, database::CacheDB};

use super::types::StateOverride;

/// Apply account overrides to a CacheDB.
/// Iterates the standard StateOverride map (address → AccountOverride).
/// - `code`: inject bytecode (raw Bytes)
/// - `balance`: override ETH balance
/// - `state_diff`: merge storage slots into existing storage (preserves bytecode)
/// - `state`: replace all storage (clears existing first)
///
/// Only calls `insert_account_info` when code or balance is present,
/// so storage-only overrides never wipe existing bytecode.
pub fn apply_overrides<
    DB: revm::database_interface::Database + revm::database_interface::DatabaseRef,
>(
    cache_db: &mut CacheDB<DB>,
    overrides: &StateOverride,
) -> eyre::Result<()> {
    use revm::state::AccountInfo;

    for (address, ovr) in overrides.iter() {
        let has_code = ovr.code.is_some();
        let has_balance = ovr.balance.is_some();

        if has_code || has_balance {
            let mut info = AccountInfo::default();
            if let Some(ref code_bytes) = ovr.code {
                let bytecode = Bytecode::new_raw(code_bytes.clone());
                info.code_hash = bytecode.hash_slow();
                info.code = Some(bytecode);
            }
            if let Some(balance) = ovr.balance {
                info.balance = balance;
            }
            cache_db.insert_account_info(*address, info);
        }

        // state_diff: merge into existing storage (does not clear)
        if let Some(ref slots) = ovr.state_diff {
            for (slot, value) in slots {
                cache_db
                    .insert_account_storage(
                        *address,
                        U256::from_be_bytes(slot.0),
                        U256::from_be_bytes(value.0),
                    )
                    .map_err(|e| eyre::eyre!("insert storage: {e}"))?;
            }
        }

        // state: full storage replacement (clear existing, then set)
        if let Some(ref slots) = ovr.state {
            // Clear existing storage for this account
            if let Some(account) = cache_db.cache.accounts.get_mut(address) {
                account.storage.clear();
            }
            for (slot, value) in slots {
                cache_db
                    .insert_account_storage(
                        *address,
                        U256::from_be_bytes(slot.0),
                        U256::from_be_bytes(value.0),
                    )
                    .map_err(|e| eyre::eyre!("insert storage: {e}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::{B256, Bytes, address};
    use alloy_rpc_types_eth::state::AccountOverride;
    use revm::bytecode::Bytecode;
    use revm::database_interface::EmptyDB;

    #[test]
    fn apply_overrides_empty() {
        let mut db = CacheDB::new(EmptyDB::default());
        apply_overrides(&mut db, &StateOverride::default()).unwrap();
    }

    #[test]
    fn apply_overrides_code_and_balance() {
        let mut db = CacheDB::new(EmptyDB::default());
        let addr = address!("0x0000000000000000000000000000000000C0FFEE");
        let mut overrides = StateOverride::default();
        overrides.insert(
            addr,
            AccountOverride {
                code: Some(Bytes::from(vec![0x60, 0x80])),
                balance: Some(U256::from(1000u64)),
                ..Default::default()
            },
        );
        apply_overrides(&mut db, &overrides).unwrap();
        let acct = db.cache.accounts.get(&addr).expect("account missing");
        assert!(acct.info.code.is_some());
        assert_eq!(acct.info.balance, U256::from(1000u64));
    }

    #[test]
    fn apply_overrides_state_diff() {
        let mut db = CacheDB::new(EmptyDB::default());
        let addr = address!("0x0000000000000000000000000000000000C0FFEE");
        let mut slots = alloy_primitives::map::B256HashMap::default();
        slots.insert(B256::ZERO, B256::from(U256::from(42u64)));
        let mut overrides = StateOverride::default();
        overrides.insert(
            addr,
            AccountOverride {
                state_diff: Some(slots),
                ..Default::default()
            },
        );
        apply_overrides(&mut db, &overrides).unwrap();
    }

    /// Regression: storage-only override must NOT wipe existing bytecode.
    #[test]
    fn storage_only_override_preserves_existing_bytecode() {
        use revm::state::AccountInfo;

        let mut db = CacheDB::new(EmptyDB::default());
        let weth = address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2");

        // Pre-populate WETH with real bytecode
        let bytecode = Bytecode::new_raw(Bytes::from(vec![0x60, 0x80, 0x60, 0x40]));
        let code_hash = bytecode.hash_slow();
        let info = AccountInfo {
            balance: U256::from(999u64),
            nonce: 1,
            code_hash,
            account_id: None,
            code: Some(bytecode),
        };
        db.insert_account_info(weth, info);

        // Apply state_diff-only override (code=None, balance=None)
        let mut slots = alloy_primitives::map::B256HashMap::default();
        slots.insert(B256::ZERO, B256::from(U256::from(1000u64)));
        let mut overrides = StateOverride::default();
        overrides.insert(
            weth,
            AccountOverride {
                state_diff: Some(slots),
                ..Default::default()
            },
        );
        apply_overrides(&mut db, &overrides).unwrap();

        // Bytecode must still be present
        let acct = db.cache.accounts.get(&weth).expect("weth account missing");
        assert!(
            acct.info.code.is_some(),
            "bytecode was wiped by storage-only override"
        );
        assert_eq!(acct.info.balance, U256::from(999u64), "balance was changed");
        assert_eq!(acct.info.nonce, 1, "nonce was changed");

        // Storage slot must be set
        let val = acct.storage.get(&U256::ZERO).expect("storage slot missing");
        assert_eq!(*val, U256::from(1000u64));
    }

    /// Full scenario: 3 overrides (mev_contract code, operator balance, WETH state_diff).
    /// Mirrors what the bot sends via build_flash_overrides().
    #[test]
    fn three_override_scenario_preserves_weth_bytecode() {
        use revm::state::AccountInfo;

        let mut db = CacheDB::new(EmptyDB::default());
        let mev_contract = address!("0x0000000000000000000000000000000000C0FFEE");
        let operator = address!("0x0000000000000000000000000000000000000001");
        let weth = address!("0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2");

        // Pre-populate WETH with bytecode (as reth state provider would)
        let weth_bytecode = Bytecode::new_raw(Bytes::from(vec![0x60, 0x80]));
        let weth_hash = weth_bytecode.hash_slow();
        db.insert_account_info(
            weth,
            AccountInfo {
                balance: U256::from(5_000_000u64),
                nonce: 0,
                code_hash: weth_hash,
                account_id: None,
                code: Some(weth_bytecode),
            },
        );

        // 3 overrides from bot
        let mut weth_slots = alloy_primitives::map::B256HashMap::default();
        weth_slots.insert(
            B256::ZERO,
            B256::from(U256::from(1_000_000_000_000_000_000_000u128)),
        );

        let mut overrides = StateOverride::default();
        overrides.insert(
            mev_contract,
            AccountOverride {
                code: Some(Bytes::from(vec![0x60, 0x80])),
                ..Default::default()
            },
        );
        overrides.insert(
            operator,
            AccountOverride {
                balance: Some(U256::from(1_000_000_000_000_000_000_000u128)),
                ..Default::default()
            },
        );
        overrides.insert(
            weth,
            AccountOverride {
                state_diff: Some(weth_slots),
                ..Default::default()
            },
        );

        apply_overrides(&mut db, &overrides).unwrap();

        // mev_contract has injected bytecode
        let mev = db
            .cache
            .accounts
            .get(&mev_contract)
            .expect("mev_contract missing");
        assert!(mev.info.code.is_some(), "mev_contract code missing");

        // operator has 1000 ETH
        let op = db.cache.accounts.get(&operator).expect("operator missing");
        assert_eq!(
            op.info.balance,
            U256::from(1_000_000_000_000_000_000_000u128)
        );

        // WETH bytecode preserved, storage injected
        let w = db.cache.accounts.get(&weth).expect("weth missing");
        assert!(w.info.code.is_some(), "WETH bytecode wiped!");
        assert_eq!(
            w.info.balance,
            U256::from(5_000_000u64),
            "WETH balance changed"
        );
        let slot_val = w
            .storage
            .get(&U256::ZERO)
            .expect("WETH storage slot missing");
        assert_eq!(*slot_val, U256::from(1_000_000_000_000_000_000_000u128));
    }
}
