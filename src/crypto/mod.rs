//! Office document encryption detection and optional decryption module.
//! License: GPL-3.0-or-later

#[cfg(feature = "decrypt")]
pub mod agile;
#[cfg(feature = "decrypt")]
pub mod cipher;

use crate::{ConversionError, ConversionErrorKind};
use std::io::{Cursor, Read};

/// CFB / OLE2 compound document magic header bytes.
pub const CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Result of lightweight CFB encryption inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionState {
    /// Input is not an encrypted Office CFB container.
    NotEncrypted,
    /// OOXML encrypted package carrying `/EncryptedPackage` or `/EncryptionInfo`.
    EncryptedOoxml,
    /// Legacy Word 97-2003 binary DOC with FIB encryption/obfuscation flags set.
    EncryptedLegacyDoc,
}

/// Lightweight read-only inspection to detect encrypted OOXML or legacy binary DOC containers.
/// Depends only on `cfb` and never performs cryptographic operations.
pub fn detect_encryption(bytes: &[u8]) -> Result<EncryptionState, ConversionError> {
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
            let mut has_encrypted_stream = false;
            let mut has_word_document = false;

            for entry in comp.walk() {
                if entry.is_stream() {
                    let name = entry.name();
                    if name == "EncryptedPackage" || name == "EncryptionInfo" {
                        has_encrypted_stream = true;
                    } else if name == "WordDocument" {
                        has_word_document = true;
                    }
                }
            }

            if has_encrypted_stream {
                return Ok(EncryptionState::EncryptedOoxml);
            }

            if has_word_document {
                if let Ok(mut s) = comp.open_stream("/WordDocument") {
                    let mut fib_header = [0u8; 32];
                    if s.read(&mut fib_header).unwrap_or(0) >= 16 {
                        let flags = u16::from_le_bytes([fib_header[10], fib_header[11]]);
                        let encrypted = (flags & 0x0100) != 0 || (flags & 0x8000) != 0;
                        if encrypted {
                            return Ok(EncryptionState::EncryptedLegacyDoc);
                        }
                    }
                }
            }
        }
    }

    Ok(EncryptionState::NotEncrypted)
}

/// Reject encrypted OOXML or legacy DOC containers with `ConversionErrorKind::Encrypted`.
pub fn reject_if_encrypted(bytes: &[u8]) -> Result<(), ConversionError> {
    match detect_encryption(bytes)? {
        EncryptionState::NotEncrypted => Ok(()),
        EncryptionState::EncryptedOoxml => Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: "Document is password-protected. Please provide a decryption password via --password <PASSWORD>.".to_string(),
        }),
        EncryptionState::EncryptedLegacyDoc => Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: "Word 97-2003 binary DOC is password-protected / obfuscated. Decryption of legacy binary DOC is not supported.".to_string(),
        }),
    }
}

/// Inspect document bytes. If encrypted, attempt decryption with password if provided
/// (requires the `decrypt` feature).
/// Returns `Ok(Some(decrypted_bytes))` if successfully decrypted,
/// `Ok(None)` if the document is not encrypted (plain DOCX/DOC),
/// or `Err(ConversionError)` if password is required, incorrect, or decryption is disabled.
pub fn decrypt_office_document(
    bytes: &[u8],
    password: Option<&str>,
) -> Result<Option<Vec<u8>>, ConversionError> {
    match detect_encryption(bytes)? {
        EncryptionState::NotEncrypted => Ok(None),
        EncryptionState::EncryptedLegacyDoc => Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: "Word 97-2003 binary DOC is password-protected / obfuscated. Decryption of legacy binary DOC is not supported.".to_string(),
        }),
        EncryptionState::EncryptedOoxml => {
            let pwd = match password {
                Some(p) if !p.is_empty() => p,
                _ => {
                    return Err(ConversionError {
                        kind: ConversionErrorKind::Encrypted,
                        message: "Document is password-protected. Please provide a decryption password via --password <PASSWORD>.".to_string(),
                    });
                }
            };

            #[cfg(feature = "decrypt")]
            {
                let cursor = Cursor::new(bytes);
                let mut comp = cfb::CompoundFile::open(cursor).map_err(|_| ConversionError {
                    kind: ConversionErrorKind::CorruptInput,
                    message: "Encrypted Office document CFB container could not be opened"
                        .to_string(),
                })?;

                let mut info_bytes = Vec::new();
                match comp.open_stream("/EncryptionInfo") {
                    Ok(s) => {
                        let _ = s.take(1024 * 1024 + 1).read_to_end(&mut info_bytes);
                    }
                    Err(_) => {
                        return Err(ConversionError {
                            kind: ConversionErrorKind::CorruptInput,
                            message: "Encrypted Office document is missing or has corrupt '/EncryptionInfo' stream"
                                .to_string(),
                        });
                    }
                }

                let mut pkg_bytes = Vec::new();
                match comp.open_stream("/EncryptedPackage") {
                    Ok(s) => {
                        let _ = s
                            .take(crate::format::MAX_INPUT_BYTES as u64 + 1)
                            .read_to_end(&mut pkg_bytes);
                    }
                    Err(_) => {
                        return Err(ConversionError {
                            kind: ConversionErrorKind::CorruptInput,
                            message: "Encrypted Office document is missing or has corrupt '/EncryptedPackage' stream"
                                .to_string(),
                        });
                    }
                }

                let decrypted = agile::decrypt_agile_package(&info_bytes, &pkg_bytes, pwd)?;
                Ok(Some(decrypted))
            }

            #[cfg(not(feature = "decrypt"))]
            {
                let _ = pwd;
                Err(ConversionError {
                    kind: ConversionErrorKind::UnsupportedCapability,
                    message:
                        "Password decryption is disabled in this build (enable the 'decrypt' feature)."
                            .to_string(),
                })
            }
        }
    }
}
