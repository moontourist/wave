//! UTF-16 buffers from Win32 calls, as Rust strings.

/// The text in `buffer` up to `len` code units, or up to the first nul when `len` is past the end.
pub(crate) fn from_wide(buffer: &[u16], len: usize) -> String {
    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len()).min(len);
    buffer.get(..end).map_or_else(String::new, String::from_utf16_lossy)
}

/// A length from a Win32 call that returns a signed count, where 0 or less means none.
pub(crate) fn count(len: i32) -> usize { usize::try_from(len).unwrap_or(0) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_at_the_length_or_the_first_nul() {
        let buffer: Vec<u16> = "ripple\0rest".encode_utf16().collect();
        assert_eq!(from_wide(&buffer, 3), "rip");
        assert_eq!(from_wide(&buffer, 100), "ripple");
        assert_eq!(count(-1), 0);
        assert_eq!(count(4), 4);
    }
}
