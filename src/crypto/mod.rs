//! Office document decryption and security module.
//! License: GPL-3.0-or-later

pub mod agile;
pub mod cipher;

use crate::{ConversionError, ConversionErrorKind};
use std::io::{Cursor, ErrorKind, Read};
use std::path::Path;

/// CFB / OLE2 compound document magic header bytes.
pub const CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Maximum permitted size for `/EncryptionInfo` stream (1 MiB).
pub const MAX_ENCRYPTION_INFO_BYTES: usize = 1024 * 1024;

/// Inspect document bytes. If encrypted, attempt decryption with password if provided.
/// Returns `Ok(Some(decrypted_bytes))` if successfully decrypted,
/// `Ok(None)` if the document is not encrypted (plain DOCX/DOC),
/// or `Err(ConversionError)` if password is required or incorrect.
pub fn decrypt_office_document(
    bytes: &[u8],
    password: Option<&str>,
) -> Result<Option<Vec<u8>>, ConversionError> {
    if bytes.len() > crate::format::MAX_INPUT_BYTES {
        return Err(ConversionError {
            kind: ConversionErrorKind::ResourceLimit,
            message: format!(
                "Input size ({} bytes) exceeds maximum allowed limit of {} bytes (128 MiB)",
                bytes.len(),
                crate::format::MAX_INPUT_BYTES
            ),
        });
    }

    if bytes.len() >= 8 && bytes[..8] == CFB_MAGIC {
        let cursor = Cursor::new(bytes);
        if let Ok(mut comp) = cfb::CompoundFile::open(cursor) {
            let mut stream_count = 0usize;
            let mut has_encrypted_stream = false;
            let mut has_word_document = false;

            for entry in comp.walk() {
                stream_count += 1;
                if stream_count > crate::format::doc::MAX_DOC_STREAMS {
                    return Err(ConversionError {
                        kind: ConversionErrorKind::ResourceLimit,
                        message: format!(
                            "CFB stream count exceeds maximum limit of {}",
                            crate::format::doc::MAX_DOC_STREAMS
                        ),
                    });
                }
                if entry.is_stream() {
                    let path = entry.path();
                    if path == Path::new("/EncryptedPackage")
                        || path == Path::new("/EncryptionInfo")
                    {
                        has_encrypted_stream = true;
                    } else if path == Path::new("/WordDocument") {
                        has_word_document = true;
                    }
                }
            }

            if has_encrypted_stream {
                let pwd = match password {
                    Some(p) if !p.is_empty() => p,
                    _ => {
                        return Err(ConversionError {
                            kind: ConversionErrorKind::Encrypted,
                            message: "Document is password-protected. Please provide a decryption password via --password-prompt, --password-file, --password-env, or --password.".to_string(),
                        });
                    }
                };

                let mut info_bytes = Vec::new();
                match comp.open_stream("/EncryptionInfo") {
                    Ok(s) => {
                        s.take(MAX_ENCRYPTION_INFO_BYTES as u64 + 1)
                            .read_to_end(&mut info_bytes)
                            .map_err(|e| ConversionError {
                                kind: ConversionErrorKind::CorruptInput,
                                message: format!("Failed to read '/EncryptionInfo' stream: {}", e),
                            })?;
                    }
                    Err(_) => {
                        return Err(ConversionError {
                            kind: ConversionErrorKind::CorruptInput,
                            message: "Encrypted Office document is missing or has corrupt '/EncryptionInfo' stream"
                                .to_string(),
                        });
                    }
                }
                if info_bytes.len() > MAX_ENCRYPTION_INFO_BYTES {
                    return Err(ConversionError {
                        kind: ConversionErrorKind::ResourceLimit,
                        message: format!(
                            "EncryptionInfo stream size exceeds maximum allowed limit of {} bytes (1 MiB)",
                            MAX_ENCRYPTION_INFO_BYTES
                        ),
                    });
                }

                let mut pkg_bytes = Vec::new();
                match comp.open_stream("/EncryptedPackage") {
                    Ok(s) => {
                        s.take(crate::format::MAX_INPUT_BYTES as u64 + 1)
                            .read_to_end(&mut pkg_bytes)
                            .map_err(|e| ConversionError {
                                kind: ConversionErrorKind::CorruptInput,
                                message: format!(
                                    "Failed to read '/EncryptedPackage' stream: {}",
                                    e
                                ),
                            })?;
                    }
                    Err(_) => {
                        return Err(ConversionError {
                            kind: ConversionErrorKind::CorruptInput,
                            message: "Encrypted Office document is missing or has corrupt '/EncryptedPackage' stream"
                                .to_string(),
                        });
                    }
                }
                if pkg_bytes.len() > crate::format::MAX_INPUT_BYTES {
                    return Err(ConversionError {
                        kind: ConversionErrorKind::ResourceLimit,
                        message: format!(
                            "EncryptedPackage stream size exceeds maximum allowed limit of {} bytes (128 MiB)",
                            crate::format::MAX_INPUT_BYTES
                        ),
                    });
                }

                let decrypted = agile::decrypt_agile_package(&info_bytes, &pkg_bytes, pwd)?;
                return Ok(Some(decrypted));
            }

            if has_word_document {
                if let Ok(mut s) = comp.open_stream("/WordDocument") {
                    let mut fib_header = [0u8; 32];
                    let mut read_len = 0usize;
                    while read_len < fib_header.len() {
                        match s.read(&mut fib_header[read_len..]) {
                            Ok(0) => break,
                            Ok(n) => read_len += n,
                            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    if read_len >= 16 {
                        let flags = u16::from_le_bytes([fib_header[10], fib_header[11]]);
                        let encrypted = (flags & 0x0100) != 0 || (flags & 0x8000) != 0;
                        if encrypted {
                            return Err(ConversionError {
                                kind: ConversionErrorKind::Encrypted,
                                message: "Word 97-2003 binary DOC is password-protected / obfuscated. Decryption of legacy binary DOC is not supported.".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(None)
}
