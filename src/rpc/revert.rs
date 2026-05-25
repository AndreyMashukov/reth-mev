/// Decode EVM revert output bytes into a human-readable reason string.
///
/// Handles two standard Solidity error selectors:
/// - `Error(string)` — selector `0x08c379a0` — custom revert messages
/// - `Panic(uint256)` — selector `0x4e487b71` — compiler-generated panics
///
/// Matches geth-mev's `abi.UnpackRevert()` (accounts/abi/abi.go:275-311).
pub fn decode_revert_reason(output: &[u8]) -> String {
    if output.is_empty() {
        return "revert (no data)".to_string();
    }
    if output.len() < 4 {
        return format!("revert: 0x{}", hex::encode(output));
    }

    match output[..4] {
        // Error(string) — 0x08c379a0
        [0x08, 0xc3, 0x79, 0xa0] => decode_error_string(output),
        // Panic(uint256) — 0x4e487b71
        [0x4e, 0x48, 0x7b, 0x71] => decode_panic_code(output),
        _ => format!("revert: 0x{}", hex::encode(output)),
    }
}

/// Decode `Error(string)`: selector(4) + offset(32) + length(32) + data
fn decode_error_string(output: &[u8]) -> String {
    // Minimum: 4 (selector) + 32 (offset) + 32 (length) = 68 bytes
    if output.len() < 68 {
        return format!("Error(string): 0x{}", hex::encode(output));
    }
    // Length is at bytes [36..68], big-endian
    let len_bytes = &output[36..68];
    let len =
        u32::from_be_bytes([len_bytes[28], len_bytes[29], len_bytes[30], len_bytes[31]]) as usize;
    if len == 0 || output.len() < 68 + len {
        return format!("Error(string): 0x{}", hex::encode(output));
    }
    match std::str::from_utf8(&output[68..68 + len]) {
        Ok(s) => format!("Error: {s}"),
        Err(_) => format!("Error(string): 0x{}", hex::encode(output)),
    }
}

/// Decode `Panic(uint256)`: selector(4) + code(32)
/// Panic codes match geth-mev's `panicReasons` map (accounts/abi/abi.go:258-269).
fn decode_panic_code(output: &[u8]) -> String {
    if output.len() < 36 {
        return format!("Panic(uint256): 0x{}", hex::encode(output));
    }
    // Code is at bytes [4..36], big-endian uint256 — only low byte matters for known codes
    let code = output[35];
    // Check that upper bytes are zero (valid small panic code)
    let upper_zero = output[4..35].iter().all(|&b| b == 0);
    if !upper_zero {
        return format!("Panic(0x{})", hex::encode(&output[4..36]));
    }
    let reason = match code {
        0x00 => "generic panic",
        0x01 => "assert(false)",
        0x11 => "arithmetic underflow or overflow",
        0x12 => "division or modulo by zero",
        0x21 => "enum overflow",
        0x22 => "invalid encoded storage byte array accessed",
        0x31 => "out-of-bounds array access; popping on an empty array",
        0x32 => "out-of-bounds access of an array or bytesN",
        0x41 => "out of memory",
        0x51 => "uninitialized function",
        _ => return format!("Panic(0x{code:02x})"),
    };
    format!("Panic: {reason}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_output() {
        assert_eq!(decode_revert_reason(&[]), "revert (no data)");
    }

    #[test]
    fn test_short_output() {
        assert_eq!(decode_revert_reason(&[0x01, 0x02]), "revert: 0x0102");
    }

    #[test]
    fn test_unknown_selector() {
        let data = hex::decode("deadbeef0000000000000000000000000000000000000000").unwrap();
        assert!(decode_revert_reason(&data).starts_with("revert: 0xdeadbeef"));
    }

    #[test]
    fn test_error_string_insufficient_output() {
        // Error(string) with "UniswapV2: INSUFFICIENT_OUTPUT_AMOUNT"
        let msg = "UniswapV2: INSUFFICIENT_OUTPUT_AMOUNT";
        let mut data = vec![0x08, 0xc3, 0x79, 0xa0]; // selector
        data.extend_from_slice(&[0u8; 31]); // offset high bytes
        data.push(0x20); // offset = 32
        data.extend_from_slice(&[0u8; 28]); // length high bytes
        data.extend_from_slice(&(msg.len() as u32).to_be_bytes()); // length
        data.extend_from_slice(msg.as_bytes());
        assert_eq!(
            decode_revert_reason(&data),
            "Error: UniswapV2: INSUFFICIENT_OUTPUT_AMOUNT"
        );
    }

    #[test]
    fn test_error_string_short_msg() {
        // Error(string) with "AS" (Uniswap V3 error)
        let msg = "AS";
        let mut data = vec![0x08, 0xc3, 0x79, 0xa0];
        data.extend_from_slice(&[0u8; 31]);
        data.push(0x20);
        data.extend_from_slice(&[0u8; 28]);
        data.extend_from_slice(&(msg.len() as u32).to_be_bytes());
        data.extend_from_slice(msg.as_bytes());
        assert_eq!(decode_revert_reason(&data), "Error: AS");
    }

    #[test]
    fn test_panic_assert_false() {
        // Panic(0x01) = assert(false)
        let mut data = vec![0x4e, 0x48, 0x7b, 0x71];
        data.extend_from_slice(&[0u8; 31]);
        data.push(0x01);
        assert_eq!(decode_revert_reason(&data), "Panic: assert(false)");
    }

    #[test]
    fn test_panic_overflow() {
        // Panic(0x11) = arithmetic underflow or overflow
        let mut data = vec![0x4e, 0x48, 0x7b, 0x71];
        data.extend_from_slice(&[0u8; 31]);
        data.push(0x11);
        assert_eq!(
            decode_revert_reason(&data),
            "Panic: arithmetic underflow or overflow"
        );
    }

    #[test]
    fn test_panic_division_by_zero() {
        // Panic(0x12)
        let mut data = vec![0x4e, 0x48, 0x7b, 0x71];
        data.extend_from_slice(&[0u8; 31]);
        data.push(0x12);
        assert_eq!(
            decode_revert_reason(&data),
            "Panic: division or modulo by zero"
        );
    }

    #[test]
    fn test_panic_unknown_code() {
        // Panic(0xff) = unknown
        let mut data = vec![0x4e, 0x48, 0x7b, 0x71];
        data.extend_from_slice(&[0u8; 31]);
        data.push(0xff);
        assert_eq!(decode_revert_reason(&data), "Panic(0xff)");
    }

    #[test]
    fn test_mev_yul_empty_revert() {
        // MEV.yul does revert(0,0) — no data
        assert_eq!(decode_revert_reason(&[]), "revert (no data)");
    }
}
