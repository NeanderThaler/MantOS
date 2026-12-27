/// Leaves the runs of zeros out of the board data, which is mostly zeros: records
/// of a count of literal bytes, a count of zeros, and the literal bytes.
pub fn pack(data: &[u8]) -> Vec<u8> {
    let mut packed = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        // Shorter runs than this would not pay for a record of their own.
        let run = rest.windows(3).position(|bytes| bytes == [0; 3]);
        let literals = run.unwrap_or(rest.len()).min(255);
        let zeros = rest[literals..].iter().take(255).take_while(|&&byte| byte == 0).count();
        packed.extend_from_slice(&[literals as u8, zeros as u8]);
        packed.extend_from_slice(&rest[..literals]);
        rest = &rest[literals + zeros..];
    }
    packed
}
