//! Microsoft Word 97-2003 Binary DOC (Compound File Binary) pre-flight validation.
//! License: GPL-3.0-or-later

use std::io::{Cursor, ErrorKind, Read};
use std::path::Path;

use crate::{ConversionError, ConversionErrorKind};

pub const MAX_DOC_STREAMS: usize = 1_000;
pub const MAX_DOC_STREAM_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB

/// `nFib` of Word 97, the oldest binary format supported.
const MIN_WORD97_FIB_VERSION: u16 = 0x00C1;

pub(crate) fn unsupported_version_error() -> ConversionError {
    ConversionError {
        kind: ConversionErrorKind::UnsupportedVersion,
        message: "Document was saved by a Word version older than Word 97, which is not supported. Open it in Word or LibreOffice and save it as DOCX.".to_string(),
    }
}

/// True for Word 1 to 6 files stored without a CFB container.
pub(crate) fn is_raw_legacy_word(bytes: &[u8]) -> bool {
    matches!(bytes, [0x9B | 0x9C | 0xDB | 0xDC, 0xA5, ..])
}

/// Validate Compound File Binary (CFB/OLE) structure and WordDocument FIB.
pub fn validate_doc_package(bytes: &[u8]) -> Result<(), ConversionError> {
    let cursor = Cursor::new(bytes);
    let mut comp = cfb::CompoundFile::open(cursor).map_err(|e| ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: format!("Corrupted Compound File Binary (CFB/OLE): {}", e),
    })?;

    let mut stream_count = 0usize;
    let mut total_stream_bytes: u64 = 0;
    let max_total_bytes = crate::format::MAX_INPUT_BYTES as u64;
    let mut has_word_document = false;
    let mut has_encrypted_stream = false;

    for entry in comp.walk() {
        stream_count += 1;
        if stream_count > MAX_DOC_STREAMS {
            return Err(ConversionError {
                kind: ConversionErrorKind::ResourceLimit,
                message: format!(
                    "DOC CFB stream count exceeds maximum limit of {}",
                    MAX_DOC_STREAMS
                ),
            });
        }
        if entry.is_stream() {
            let path = entry.path();
            if path == Path::new("/WordDocument") {
                has_word_document = true;
            } else if path == Path::new("/EncryptedPackage") || path == Path::new("/EncryptionInfo")
            {
                has_encrypted_stream = true;
            }

            let len = entry.len();
            if len > MAX_DOC_STREAM_BYTES {
                return Err(ConversionError {
                    kind: ConversionErrorKind::ResourceLimit,
                    message: format!(
                        "DOC CFB stream '{}' length {} bytes exceeds limit of {} bytes (64 MiB)",
                        path.display(),
                        len,
                        MAX_DOC_STREAM_BYTES
                    ),
                });
            }

            total_stream_bytes =
                total_stream_bytes
                    .checked_add(len)
                    .ok_or_else(|| ConversionError {
                        kind: ConversionErrorKind::ResourceLimit,
                        message: "DOC CFB cumulative stream size overflow".to_string(),
                    })?;
            if total_stream_bytes > max_total_bytes {
                return Err(ConversionError {
                    kind: ConversionErrorKind::ResourceLimit,
                    message: format!(
                        "DOC CFB cumulative stream size {} bytes exceeds limit of {} bytes (128 MiB)",
                        total_stream_bytes, max_total_bytes
                    ),
                });
            }
        }
    }

    if has_encrypted_stream {
        return Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: "CFB container contains 'EncryptedPackage'/'EncryptionInfo' stream (encrypted / password-protected Office document)".to_string(),
        });
    }

    if !has_word_document {
        return Err(ConversionError {
            kind: ConversionErrorKind::UnsupportedFormat,
            message: "CFB container does not contain 'WordDocument' stream (not a Word DOC, possibly Excel XLS or PowerPoint PPT)".to_string(),
        });
    }

    // Open and check WordDocument stream & FIB
    let mut stream = comp
        .open_stream("/WordDocument")
        .map_err(|e| ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!("Failed to open WordDocument stream: {}", e),
        })?;

    let stream_len = stream.len();
    if stream_len > MAX_DOC_STREAM_BYTES {
        return Err(ConversionError {
            kind: ConversionErrorKind::ResourceLimit,
            message: format!(
                "WordDocument stream length {} bytes exceeds limit of {} bytes (64 MiB)",
                stream_len, MAX_DOC_STREAM_BYTES
            ),
        });
    }

    let mut fib_header = [0u8; 32];
    let mut read_len = 0usize;
    while read_len < fib_header.len() {
        match stream.read(&mut fib_header[read_len..]) {
            Ok(0) => break,
            Ok(n) => read_len += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(ConversionError {
                    kind: ConversionErrorKind::CorruptInput,
                    message: format!("Failed to read WordDocument stream header: {}", e),
                });
            }
        }
    }
    if read_len < 16 {
        return Err(ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: "WordDocument stream is truncated (less than 16 bytes)".to_string(),
        });
    }

    let w_ident = u16::from_le_bytes([fib_header[0], fib_header[1]]);
    if w_ident != 0xA5EC && w_ident != 0xA5DC && w_ident != 0xA5C6 {
        return Err(ConversionError {
            kind: ConversionErrorKind::CorruptInput,
            message: format!(
                "Invalid FIB wIdent in WordDocument stream: 0x{:04X}",
                w_ident
            ),
        });
    }

    // Word 6/95 files use another layout under the same stream name.
    let n_fib = u16::from_le_bytes([fib_header[2], fib_header[3]]);
    if w_ident != 0xA5EC || n_fib < MIN_WORD97_FIB_VERSION {
        return Err(unsupported_version_error());
    }

    let flags = u16::from_le_bytes([fib_header[10], fib_header[11]]);
    let encrypted = (flags & 0x0100) != 0;
    let obfuscated = (flags & 0x8000) != 0;

    if encrypted || obfuscated {
        return Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: "Document is password protected / encrypted Word binary DOC".to_string(),
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_doc(w_ident: u16, n_fib: u16) -> Vec<u8> {
        let mut fib = [0u8; 64];
        fib[..2].copy_from_slice(&w_ident.to_le_bytes());
        fib[2..4].copy_from_slice(&n_fib.to_le_bytes());
        let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        let mut stream = comp.create_stream("/WordDocument").unwrap();
        stream.write_all(&fib).unwrap();
        drop(stream);
        comp.into_inner().into_inner()
    }

    #[test]
    fn test_pre_word97_reported_as_unsupported_version() {
        for (w_ident, n_fib) in [(0xA5DC, 0x0065), (0xA5DC, 0x0068), (0xA5EC, 0x00C0)] {
            let err = validate_doc_package(&make_doc(w_ident, n_fib)).unwrap_err();
            assert_eq!(err.kind, ConversionErrorKind::UnsupportedVersion);
            assert!(err.message.contains("save it as DOCX"), "{}", err.message);
        }
    }

    #[test]
    fn test_word97_accepted_and_garbage_still_corrupt() {
        validate_doc_package(&make_doc(0xA5EC, 0x00C1)).unwrap();
        let err = validate_doc_package(&make_doc(0x1234, 0x00C1)).unwrap_err();
        assert_eq!(err.kind, ConversionErrorKind::CorruptInput);
    }

    #[test]
    fn test_raw_word2_file_reported_as_unsupported_version() {
        let mut bytes = vec![0xDB, 0xA5, 0x2D, 0x00];
        bytes.resize(512, 0);
        let err =
            crate::format::verify_and_detect_format(&bytes, crate::InputFormat::Auto).unwrap_err();
        assert_eq!(err.kind, ConversionErrorKind::UnsupportedVersion);
    }
}
