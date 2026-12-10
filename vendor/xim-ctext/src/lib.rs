//! Currently only support utf8 mode

#![no_std]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

static WARNED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "std")]
use std::io::{self, Write};

const UTF8_START: &[u8] = &[0x1B, 0x25, 0x47];
const UTF8_END: &[u8] = &[0x1B, 0x25, 0x40];

/// Wrapper for reduce allocation
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct CText<'s> {
    utf8: &'s str,
}

impl<'s> fmt::Debug for CText<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.utf8)
    }
}

impl<'s> fmt::Display for CText<'s> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.utf8)
    }
}

impl<'s> CText<'s> {
    pub const fn new(utf8: &'s str) -> Self {
        Self { utf8 }
    }

    pub const fn len(self) -> usize {
        self.utf8.len() + UTF8_START.len() + UTF8_END.len()
    }

    #[cfg(feature = "std")]
    pub fn write(self, mut out: impl Write) -> io::Result<usize> {
        let mut writed = 0;
        writed += out.write(UTF8_START)?;
        writed += out.write(self.utf8.as_bytes())?;
        writed += out.write(UTF8_END)?;
        Ok(writed)
    }
}

/// Encoding utf8 to COMPOUND_TEXT with utf8 escape
pub fn utf8_to_compound_text(text: &str) -> Vec<u8> {
    let mut ret = Vec::with_capacity(text.len() + 6);
    ret.extend_from_slice(UTF8_START);
    ret.extend_from_slice(text.as_bytes());
    ret.extend_from_slice(UTF8_END);
    ret
}

#[derive(Debug, Clone)]
pub enum DecodeError {
    InvalidEncoding,
    UnsupportedEncoding,
    Utf8Error(alloc::string::FromUtf8Error),
}

impl From<alloc::string::FromUtf8Error> for DecodeError {
    fn from(err: alloc::string::FromUtf8Error) -> Self {
        DecodeError::Utf8Error(err)
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEncoding => write!(f, "Invalid compound text"),
            Self::UnsupportedEncoding => write!(f, "This encoding is not supported yet"),
            Self::Utf8Error(e) => write!(f, "Not a valid utf8 {}", e),
        }
    }
}

macro_rules! decode {
    ($decoder:expr, $out:expr, $bytes:expr, $last:expr) => {
        loop {
            let (ret, _, _) = $decoder.decode_to_string($bytes, $out, $last);

            match ret {
                encoding_rs::CoderResult::InputEmpty => break,
                encoding_rs::CoderResult::OutputFull => {
                    $out.reserve(
                        $decoder
                            .max_utf8_buffer_length($bytes.len())
                            .unwrap_or_default(),
                    );
                }
            }
        }
    };
}

/// Decode COMPOUND_TEXT, never failing.
///
/// A strict decode error is logged and the text is recovered lossily instead
/// (callers used to `expect()` the result, which aborted the whole process).
pub fn compound_text_to_utf8(bytes: &[u8]) -> Result<String, DecodeError> {
    match compound_text_to_utf8_strict(bytes) {
        Ok(s) => Ok(s),
        Err(e) => {
            // once per process: a preedit can arrive on every keystroke
            if !WARNED.swap(true, Ordering::Relaxed) {
                log::warn!("compound text decode failed ({}), using lossy text (further failures not logged)", e);
            }
            Ok(lossy(bytes))
        }
    }
}

fn latin1(bytes: &[u8], out: &mut String) {
    out.extend(bytes.iter().map(|&b| b as char));
}

fn push_text(bytes: &[u8], out: &mut String) {
    match core::str::from_utf8(bytes) {
        Ok(s) => out.push_str(s),
        Err(_) => latin1(bytes, out),
    }
}

/// Best effort text for bytes the strict decoder rejects: escape sequences
/// are skipped. Inside an `ESC % G` segment the bytes are UTF-8 (invalid
/// sequences become U+FFFD); elsewhere each piece is valid UTF-8 as is,
/// otherwise ISO 8859-1.
fn lossy(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut utf8 = false;
    let mut i = 0;
    let mut start = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B {
            piece(&bytes[start..i], utf8, &mut out);
            let esc = &bytes[i..];
            if esc.starts_with(UTF8_START) {
                utf8 = true;
            } else if esc.starts_with(UTF8_END) || esc.starts_with(&[0x1B, 0x28, 0x42]) || esc.starts_with(&[0x1B, 0x2D, 0x41]) {
                utf8 = false;
            }
            i += 1;
            // intermediates 0x20..=0x2F, then one final byte
            while i < bytes.len() && (0x20..=0x2F).contains(&bytes[i]) {
                i += 1;
            }
            i += 1;
            start = i.min(bytes.len());
        } else {
            i += 1;
        }
    }
    piece(&bytes[start..], utf8, &mut out);
    out
}

fn piece(bytes: &[u8], utf8: bool, out: &mut String) {
    if utf8 {
        out.push_str(&String::from_utf8_lossy(bytes));
    } else {
        push_text(bytes, out);
    }
}

/// Strict decoder: errors on anything it does not understand.
pub fn compound_text_to_utf8_strict(bytes: &[u8]) -> Result<String, DecodeError> {
    // ISO 2022 JP keeps its own decoder (the whole string after the escape)
    if bytes.starts_with(&[0x1B, 0x24, 0x28]) {
        return match bytes.get(3) {
            Some(0x42) => {
                let left = &bytes[4..];
                let mut decoder = encoding_rs::ISO_2022_JP.new_decoder_without_bom_handling();
                let mut out = String::new();

                decode!(decoder, &mut out, &[0x1B, 0x24, 0x42], false);
                decode!(decoder, &mut out, left, true);

                Ok(out)
            }
            // CN, KR
            Some(0x41) | Some(0x43) => Err(DecodeError::UnsupportedEncoding),
            _ => Err(DecodeError::InvalidEncoding),
        };
    }

    // No escape at all: the spec default is GL = ASCII, GR = ISO 8859-1.
    // Some input methods send raw UTF-8 instead, so valid UTF-8 wins.
    if !bytes.contains(&0x1B) {
        let mut out = String::new();
        push_text(bytes, &mut out);
        return Ok(out);
    }

    let mut out = String::new();
    let mut utf8 = false;
    let mut i = 0;
    let mut start = 0;
    while i < bytes.len() {
        if bytes[i] != 0x1B {
            i += 1;
            continue;
        }
        flush(&bytes[start..i], utf8, &mut out)?;
        let rest = &bytes[i..];
        if rest.starts_with(&[0x1B, 0x25, 0x47]) {
            utf8 = true;
        } else if rest.starts_with(&[0x1B, 0x25, 0x40])
            || rest.starts_with(&[0x1B, 0x28, 0x42])
            || rest.starts_with(&[0x1B, 0x2D, 0x41])
        {
            // back to the defaults: GL = ASCII, GR = ISO 8859-1
            utf8 = false;
        } else {
            return Err(DecodeError::UnsupportedEncoding);
        }
        i += 3;
        start = i;
    }
    flush(&bytes[start..], utf8, &mut out)?;
    Ok(out)
}

fn flush(seg: &[u8], utf8: bool, out: &mut String) -> Result<(), DecodeError> {
    if utf8 {
        out.push_str(&String::from_utf8(seg.to_vec())?);
    } else {
        latin1(seg, out);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn korean() {
        const UTF8: &str = "가나다";
        const COMP: &[u8] = &[
            27, 37, 71, 234, 176, 128, 235, 130, 152, 235, 139, 164, 27, 37, 64,
        ];
        assert_eq!(crate::utf8_to_compound_text(UTF8), COMP);
        assert_eq!(crate::compound_text_to_utf8(COMP).unwrap(), UTF8);
    }

    #[test]
    fn iso_2011_jp() {
        const UTF8: &str = "東京";
        const COMP: &[u8] = &[27, 36, 40, 66, 69, 108, 53, 126];
        assert_eq!(crate::compound_text_to_utf8(COMP).unwrap(), UTF8);
    }

    #[test]
    fn latin1_default_gr() {
        // ibus sends "Tiê" as plain ISO 8859-1 without escapes
        assert_eq!(crate::compound_text_to_utf8(&[84, 105, 234]).unwrap(), "Ti\u{ea}");
        assert_eq!(crate::compound_text_to_utf8_strict(&[84, 105, 234]).unwrap(), "Ti\u{ea}");
    }

    #[test]
    fn plain_utf8_still_accepted() {
        assert_eq!(crate::compound_text_to_utf8("Tiếng".as_bytes()).unwrap(), "Tiếng");
    }

    #[test]
    fn escaped_utf8() {
        let mut v = crate::utf8_to_compound_text("Tiếng Việt");
        assert_eq!(crate::compound_text_to_utf8(&v).unwrap(), "Tiếng Việt");
        // missing terminator
        v.truncate(v.len() - 3);
        assert_eq!(crate::compound_text_to_utf8(&v).unwrap(), "Tiếng Việt");
        // Latin-1 text after the terminator
        let mut w = crate::utf8_to_compound_text("ế");
        w.push(234);
        assert_eq!(crate::compound_text_to_utf8(&w).unwrap(), "ế\u{ea}");
    }

    #[test]
    fn lossy_keeps_utf8_inside_escape() {
        // ESC % G, valid "ế" (E1 BA BF) then a stray 0xFF: the segment is not re-read as Latin-1
        let b = [0x1B, 0x25, 0x47, 0xE1, 0xBA, 0xBF, 0xFF, b'a'];
        assert!(crate::compound_text_to_utf8_strict(&b).is_err());
        assert_eq!(crate::compound_text_to_utf8(&b).unwrap(), "ế\u{FFFD}a");
        // unsupported escape inside the segment, then ESC % @ and Latin-1
        let c = [0x1B, 0x25, 0x47, 0xE1, 0xBA, 0xBF, 0x1B, 0x7E, 0x1B, 0x25, 0x40, 234];
        assert_eq!(crate::compound_text_to_utf8(&c).unwrap(), "ế\u{ea}");
    }

    #[test]
    fn never_fails() {
        let bad: [&[u8]; 5] = [
            &[0x1B],
            &[0x1B, 0x25],
            &[0x1B, 0x24, 0x28, 0x41, 1],
            &[0x1B, 0x25, 0x47, 0xFF, 0xFE],
            &[0x1B, 0x7E, 65],
        ];
        for b in bad {
            assert!(crate::compound_text_to_utf8(b).is_ok());
        }
        assert_eq!(crate::compound_text_to_utf8(&[]).unwrap(), "");
    }
}
