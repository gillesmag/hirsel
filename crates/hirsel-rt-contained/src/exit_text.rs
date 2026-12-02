//! The text a contained `proc_exit` stops with: static, so a cause can lend
//! it and no exit code costs host memory.

const EXIT_PREFIX: &[u8] = b"contained trap: exit ";
const EXIT_TEXT_MAX: usize = EXIT_PREFIX.len() + 3;

/// "contained trap: exit N" for every N in 0..=255, built at compile time.
static EXIT_TEXTS: [([u8; EXIT_TEXT_MAX], usize); 256] = {
    let mut texts = [([0u8; EXIT_TEXT_MAX], 0); 256];
    let mut code = 0;
    while code < 256 {
        let (text, len) = &mut texts[code];
        let mut i = 0;
        while i < EXIT_PREFIX.len() {
            text[i] = EXIT_PREFIX[i];
            i += 1;
        }
        let digits = 1 + (code >= 10) as usize + (code >= 100) as usize;
        let mut rest = code;
        let mut d = digits;
        while d > 0 {
            text[i + d - 1] = b'0' + (rest % 10) as u8;
            rest /= 10;
            d -= 1;
        }
        *len = i + digits;
        code += 1;
    }
    texts
};

/// A static text a cause can lend, so a guest's exit code costs no host memory.
/// POSIX keeps eight bits of a status; a wider code names its range.
pub(crate) fn exit_text(code: u32) -> &'static [u8] {
    match EXIT_TEXTS.get(code as usize) {
        Some((text, len)) => &text[..*len],
        None => b"contained trap: exit above 255",
    }
}

#[cfg(test)]
mod tests {
    use super::exit_text;

    /// The compile-time table spells every eight-bit code as decimal text.
    #[test]
    fn exit_text_spells_each_status_and_shares_one_text_above() {
        for code in 0..=255u32 {
            assert_eq!(
                exit_text(code),
                format!("contained trap: exit {code}").as_bytes()
            );
        }
        for code in [256, 1000, u32::MAX] {
            assert_eq!(exit_text(code), b"contained trap: exit above 255");
        }
    }
}
