//! 小型格式化辅助函数。

#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// 返回小写十六进制预览；超过 `max_bytes` 时追加 `...`，并保留真实长度供调用方另行报告。
#[must_use]
pub fn hex_preview(bytes: &[u8], max_bytes: usize) -> String {
    let take = max_bytes.min(bytes.len());
    let mut out = hex_encode(&bytes[..take]);
    if take < bytes.len() {
        out.push_str("...");
    }
    out
}
