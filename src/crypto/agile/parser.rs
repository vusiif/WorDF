//! ECMA-376 / MS-OFFCRYPTO Agile Encryption XML parser.
//! License: GPL-3.0-or-later

use base64::prelude::*;
use quick_xml::events::Event;
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::reader::NsReader;

use crate::crypto::cipher::HashAlgorithm;
use crate::{ConversionError, ConversionErrorKind};

pub const MAX_SPIN_COUNT: u32 = 1_000_000;
pub const ENCRYPTION_URI: &str = "http://schemas.microsoft.com/office/2006/encryption";
pub const PASSWORD_URI: &str = "http://schemas.microsoft.com/office/2006/keyEncryptor/password";

#[derive(Debug, Clone)]
pub struct AgileKeyData {
    pub salt_value: Vec<u8>,
    pub hash_algo: HashAlgorithm,
    pub key_bytes: usize,
    pub block_size: usize,
}

#[derive(Debug, Clone)]
pub struct AgileDataIntegrity {
    pub encrypted_hmac_key: Vec<u8>,
    pub encrypted_hmac_value: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct AgilePasswordEncryptor {
    pub spin_count: u32,
    pub salt_value: Vec<u8>,
    pub hash_algo: HashAlgorithm,
    pub key_bytes: usize,
    pub encrypted_verifier_hash_input: Vec<u8>,
    pub encrypted_verifier_hash_value: Vec<u8>,
    pub encrypted_key_value: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct AgileEncryptionInfo {
    pub key_data: AgileKeyData,
    pub data_integrity: Option<AgileDataIntegrity>,
    pub password_encryptor: AgilePasswordEncryptor,
}

fn corrupt(message: impl Into<String>) -> ConversionError {
    ConversionError {
        kind: ConversionErrorKind::CorruptInput,
        message: message.into(),
    }
}

fn b64(val: &str, field: &str) -> Result<Vec<u8>, ConversionError> {
    BASE64_STANDARD
        .decode(val.trim())
        .map_err(|_| corrupt(format!("Invalid base64 in attribute '{}'", field)))
}

fn parse_algo(val: &str) -> Result<HashAlgorithm, ConversionError> {
    HashAlgorithm::parse(val).ok_or_else(|| ConversionError {
        kind: ConversionErrorKind::Encrypted,
        message: format!("Unsupported encryption hashAlgorithm: '{}'", val),
    })
}

fn check_cipher(
    cipher: Option<&str>,
    chaining: Option<&str>,
    element: &str,
) -> Result<(), ConversionError> {
    let cipher = cipher
        .ok_or_else(|| corrupt(format!("Missing 'cipherAlgorithm' in {} element", element)))?;
    if !cipher.eq_ignore_ascii_case("AES") {
        return Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: format!("Unsupported encryption cipherAlgorithm: '{}'", cipher),
        });
    }
    let chaining = chaining
        .ok_or_else(|| corrupt(format!("Missing 'cipherChaining' in {} element", element)))?;
    if !chaining.eq_ignore_ascii_case("ChainingModeCBC") {
        return Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: format!("Unsupported cipherChaining mode: '{}'", chaining),
        });
    }
    Ok(())
}

fn attr_val<'a>(
    attr: &'a quick_xml::events::attributes::Attribute<'a>,
) -> Result<std::borrow::Cow<'a, str>, ConversionError> {
    let s = std::str::from_utf8(&attr.value)
        .map_err(|_| corrupt("Invalid UTF-8 in Agile encryption XML attribute"))?;
    quick_xml::escape::unescape(s).map_err(|e| {
        corrupt(format!(
            "Malformed XML entity in Agile encryption attribute: {}",
            e
        ))
    })
}

fn parse_key_data(e: &quick_xml::events::BytesStart) -> Result<AgileKeyData, ConversionError> {
    let mut salt: Option<Vec<u8>> = None;
    let mut algo: Option<HashAlgorithm> = None;
    let mut bits: Option<usize> = None;
    let mut blk: Option<usize> = None;
    let mut cipher: Option<String> = None;
    let mut chain: Option<String> = None;

    for attr_res in e.attributes() {
        let attr = attr_res
            .map_err(|err| corrupt(format!("Malformed attribute on '<keyData>': {}", err)))?;
        let k = attr.key.local_name();
        let v = attr_val(&attr)?;
        match k.as_ref() {
            b"saltValue" => salt = Some(b64(&v, "keyData.saltValue")?),
            b"hashAlgorithm" => algo = Some(parse_algo(&v)?),
            b"keyBits" => {
                bits = Some(
                    v.parse::<usize>()
                        .map_err(|_| corrupt("Invalid 'keyBits' in keyData element"))?,
                );
            }
            b"blockSize" => {
                blk = Some(
                    v.parse::<usize>()
                        .map_err(|_| corrupt("Invalid 'blockSize' in keyData element"))?,
                );
            }
            b"cipherAlgorithm" => cipher = Some(v.into_owned()),
            b"cipherChaining" => chain = Some(v.into_owned()),
            _ => {}
        }
    }

    check_cipher(cipher.as_deref(), chain.as_deref(), "keyData")?;

    let bits = bits.ok_or_else(|| corrupt("Missing 'keyBits' in keyData element"))?;
    if bits != 128 && bits != 256 {
        return Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: format!("Unsupported keyData keyBits: {} bits", bits),
        });
    }
    let key_bytes = bits / 8;

    let block_size = blk.ok_or_else(|| corrupt("Missing 'blockSize' in keyData element"))?;
    if block_size != 16 {
        return Err(corrupt(format!(
            "Unsupported keyData blockSize: {} bytes (expected 16)",
            block_size
        )));
    }

    let salt_value = salt.ok_or_else(|| corrupt("Missing 'saltValue' in keyData element"))?;
    if salt_value.is_empty() {
        return Err(corrupt("Empty 'saltValue' in keyData element"));
    }

    let hash_algo = algo.ok_or_else(|| corrupt("Missing 'hashAlgorithm' in keyData element"))?;

    Ok(AgileKeyData {
        salt_value,
        hash_algo,
        key_bytes,
        block_size,
    })
}

fn parse_integrity(
    e: &quick_xml::events::BytesStart,
) -> Result<AgileDataIntegrity, ConversionError> {
    let mut k: Option<Vec<u8>> = None;
    let mut v: Option<Vec<u8>> = None;
    for attr_res in e.attributes() {
        let attr = attr_res
            .map_err(|err| corrupt(format!("Malformed attribute on '<dataIntegrity>': {}", err)))?;
        let key = attr.key.local_name();
        let val = attr_val(&attr)?;
        match key.as_ref() {
            b"encryptedHmacKey" => k = Some(b64(&val, "encryptedHmacKey")?),
            b"encryptedHmacValue" => v = Some(b64(&val, "encryptedHmacValue")?),
            _ => {}
        }
    }
    match (k, v) {
        (Some(encrypted_hmac_key), Some(encrypted_hmac_value)) => Ok(AgileDataIntegrity {
            encrypted_hmac_key,
            encrypted_hmac_value,
        }),
        _ => Err(corrupt(
            "Incomplete '<dataIntegrity>' element: both 'encryptedHmacKey' and 'encryptedHmacValue' are required",
        )),
    }
}

fn parse_enc_key(
    e: &quick_xml::events::BytesStart,
) -> Result<AgilePasswordEncryptor, ConversionError> {
    let mut spin: Option<u32> = None;
    let mut salt: Option<Vec<u8>> = None;
    let mut algo: Option<HashAlgorithm> = None;
    let mut bits: Option<usize> = None;
    let mut blk: Option<usize> = None;
    let mut v_in: Option<Vec<u8>> = None;
    let mut v_val: Option<Vec<u8>> = None;
    let mut k_val: Option<Vec<u8>> = None;
    let mut cipher: Option<String> = None;
    let mut chain: Option<String> = None;

    for attr_res in e.attributes() {
        let attr = attr_res
            .map_err(|err| corrupt(format!("Malformed attribute on '<encryptedKey>': {}", err)))?;
        let k = attr.key.local_name();
        let v = attr_val(&attr)?;
        match k.as_ref() {
            b"spinCount" => {
                spin = Some(
                    v.parse::<u32>()
                        .map_err(|_| corrupt("Invalid 'spinCount' in encryptedKey element"))?,
                );
            }
            b"saltValue" => salt = Some(b64(&v, "encryptedKey.saltValue")?),
            b"hashAlgorithm" => algo = Some(parse_algo(&v)?),
            b"keyBits" => {
                bits = Some(
                    v.parse::<usize>()
                        .map_err(|_| corrupt("Invalid 'keyBits' in encryptedKey element"))?,
                );
            }
            b"blockSize" => {
                blk = Some(
                    v.parse::<usize>()
                        .map_err(|_| corrupt("Invalid 'blockSize' in encryptedKey element"))?,
                );
            }
            b"encryptedVerifierHashInput" => v_in = Some(b64(&v, "encryptedVerifierHashInput")?),
            b"encryptedVerifierHashValue" => v_val = Some(b64(&v, "encryptedVerifierHashValue")?),
            b"encryptedKeyValue" => k_val = Some(b64(&v, "encryptedKeyValue")?),
            b"cipherAlgorithm" => cipher = Some(v.into_owned()),
            b"cipherChaining" => chain = Some(v.into_owned()),
            _ => {}
        }
    }

    let spin_count = spin.ok_or_else(|| corrupt("Missing 'spinCount' in encryptedKey element"))?;
    if spin_count > MAX_SPIN_COUNT {
        return Err(ConversionError {
            kind: ConversionErrorKind::ResourceLimit,
            message: format!(
                "Encryption spinCount {} exceeds limit {}",
                spin_count, MAX_SPIN_COUNT
            ),
        });
    }

    check_cipher(cipher.as_deref(), chain.as_deref(), "encryptedKey")?;

    let bits = bits.ok_or_else(|| corrupt("Missing 'keyBits' in encryptedKey element"))?;
    if bits != 128 && bits != 256 {
        return Err(ConversionError {
            kind: ConversionErrorKind::Encrypted,
            message: format!("Unsupported encryptedKey keyBits: {} bits", bits),
        });
    }
    let key_bytes = bits / 8;

    let block_size = blk.ok_or_else(|| corrupt("Missing 'blockSize' in encryptedKey element"))?;
    if block_size != 16 {
        return Err(corrupt(format!(
            "Unsupported encryptedKey blockSize: {} bytes (expected 16)",
            block_size
        )));
    }

    let salt_value = salt.ok_or_else(|| corrupt("Missing 'saltValue' in encryptedKey element"))?;
    if salt_value.is_empty() {
        return Err(corrupt("Empty 'saltValue' in encryptedKey element"));
    }

    let hash_algo =
        algo.ok_or_else(|| corrupt("Missing 'hashAlgorithm' in encryptedKey element"))?;

    Ok(AgilePasswordEncryptor {
        spin_count,
        salt_value,
        hash_algo,
        key_bytes,
        encrypted_verifier_hash_input: v_in.ok_or_else(|| {
            corrupt("Missing 'encryptedVerifierHashInput' in encryptedKey element")
        })?,
        encrypted_verifier_hash_value: v_val.ok_or_else(|| {
            corrupt("Missing 'encryptedVerifierHashValue' in encryptedKey element")
        })?,
        encrypted_key_value: k_val
            .ok_or_else(|| corrupt("Missing 'encryptedKeyValue' in encryptedKey element"))?,
    })
}

pub fn parse_agile_xml(xml: &str) -> Result<AgileEncryptionInfo, ConversionError> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().trim_text(true);
    let (mut key_data, mut integrity, mut password_enc) = (None, None, None);
    let mut key_encryptor_stack: Vec<bool> = Vec::new();

    loop {
        match reader.read_resolved_event() {
            Ok((ResolveResult::Bound(Namespace(ns)), Event::Start(ref e))) => {
                if ns == ENCRYPTION_URI.as_bytes() {
                    match e.local_name().as_ref() {
                        b"keyData" => {
                            if key_data.is_some() {
                                return Err(corrupt(
                                    "Duplicate '<keyData>' element in EncryptionInfo XML",
                                ));
                            }
                            key_data = Some(parse_key_data(e)?);
                        }
                        b"dataIntegrity" => {
                            if integrity.is_some() {
                                return Err(corrupt(
                                    "Duplicate '<dataIntegrity>' element in EncryptionInfo XML",
                                ));
                            }
                            integrity = Some(parse_integrity(e)?);
                        }
                        b"keyEncryptor" => {
                            let mut is_pwd = false;
                            for attr_res in e.attributes() {
                                let attr = attr_res.map_err(|err| {
                                    corrupt(format!(
                                        "Malformed attribute on '<keyEncryptor>': {}",
                                        err
                                    ))
                                })?;
                                if attr.key.local_name().as_ref() == b"uri"
                                    && attr_val(&attr)? == PASSWORD_URI
                                {
                                    is_pwd = true;
                                }
                            }
                            key_encryptor_stack.push(is_pwd);
                        }
                        _ => {}
                    }
                } else if ns == PASSWORD_URI.as_bytes()
                    && e.local_name().as_ref() == b"encryptedKey"
                    && key_encryptor_stack.last().copied() == Some(true)
                {
                    if password_enc.is_some() {
                        return Err(corrupt(
                            "Duplicate '<encryptedKey>' element in EncryptionInfo XML",
                        ));
                    }
                    password_enc = Some(parse_enc_key(e)?);
                }
            }
            Ok((ResolveResult::Bound(Namespace(ns)), Event::Empty(ref e))) => {
                if ns == ENCRYPTION_URI.as_bytes() {
                    match e.local_name().as_ref() {
                        b"keyData" => {
                            if key_data.is_some() {
                                return Err(corrupt(
                                    "Duplicate '<keyData>' element in EncryptionInfo XML",
                                ));
                            }
                            key_data = Some(parse_key_data(e)?);
                        }
                        b"dataIntegrity" => {
                            if integrity.is_some() {
                                return Err(corrupt(
                                    "Duplicate '<dataIntegrity>' element in EncryptionInfo XML",
                                ));
                            }
                            integrity = Some(parse_integrity(e)?);
                        }
                        b"keyEncryptor" => {
                            for attr_res in e.attributes() {
                                attr_res.map_err(|err| {
                                    corrupt(format!(
                                        "Malformed attribute on '<keyEncryptor>': {}",
                                        err
                                    ))
                                })?;
                            }
                        }
                        _ => {}
                    }
                } else if ns == PASSWORD_URI.as_bytes()
                    && e.local_name().as_ref() == b"encryptedKey"
                    && key_encryptor_stack.last().copied() == Some(true)
                {
                    if password_enc.is_some() {
                        return Err(corrupt(
                            "Duplicate '<encryptedKey>' element in EncryptionInfo XML",
                        ));
                    }
                    password_enc = Some(parse_enc_key(e)?);
                }
            }
            Ok((ResolveResult::Bound(Namespace(ns)), Event::End(ref e))) => {
                if ns == ENCRYPTION_URI.as_bytes() && e.local_name().as_ref() == b"keyEncryptor" {
                    key_encryptor_stack.pop();
                }
            }
            Ok((_, Event::Eof)) => break,
            Err(e) => {
                return Err(corrupt(format!("Malformed Agile encryption XML: {}", e)));
            }
            _ => {}
        }
    }

    Ok(AgileEncryptionInfo {
        key_data: key_data
            .ok_or_else(|| corrupt("Missing '<keyData>' element in EncryptionInfo XML"))?,
        data_integrity: integrity,
        password_encryptor: password_enc.ok_or_else(|| {
            corrupt("Missing password '<encryptedKey>' element in EncryptionInfo XML")
        })?,
    })
}
