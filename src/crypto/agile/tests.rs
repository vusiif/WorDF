//! Unit tests for the Agile encryption parser/decryptor and integrity verification.
//! License: GPL-3.0-or-later

use super::builder::build_agile_encrypted_streams_custom;
use super::*;
use crate::crypto::cipher::HashAlgorithm;
use base64::prelude::*;
use std::io::Cursor;

fn wrap_info_stream(xml: &str) -> Vec<u8> {
    let mut info_bytes = Vec::new();
    info_bytes.extend_from_slice(&4u16.to_le_bytes());
    info_bytes.extend_from_slice(&4u16.to_le_bytes());
    info_bytes.extend_from_slice(&0x40u32.to_le_bytes());
    info_bytes.extend_from_slice(xml.as_bytes());
    info_bytes
}

#[test]
fn test_agile_roundtrip_with_integrity() {
    let docx_content = b"PK\x03\x04Dummy DOCX payload for agile test with data integrity";
    let password = "SecretPassword123!";
    let cfb_bytes = build_agile_encrypted_cfb_for_test(docx_content, password);

    let mut comp = cfb::CompoundFile::open(Cursor::new(&cfb_bytes)).unwrap();
    let mut info_bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut comp.open_stream("/EncryptionInfo").unwrap(),
        &mut info_bytes,
    )
    .unwrap();
    let mut pkg_bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut comp.open_stream("/EncryptedPackage").unwrap(),
        &mut pkg_bytes,
    )
    .unwrap();

    // 1. Correct password
    let decrypted = decrypt_agile_package(&info_bytes, &pkg_bytes, password).unwrap();
    assert_eq!(decrypted, docx_content);

    // 2. Incorrect password
    let err = decrypt_agile_package(&info_bytes, &pkg_bytes, "WrongPassword").unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::Encrypted);
    assert!(err.message.contains("Incorrect password"));

    // 3. Tampered ciphertext triggers HMAC integrity check failure
    let mut tampered_pkg = pkg_bytes.clone();
    let last = tampered_pkg.len() - 1;
    tampered_pkg[last] ^= 0x01;
    let err_tamper = decrypt_agile_package(&info_bytes, &tampered_pkg, password).unwrap_err();
    assert_eq!(err_tamper.kind, ConversionErrorKind::CorruptInput);
    assert!(err_tamper.message.contains("HMAC mismatch"));
}

#[test]
fn test_excessive_spin_count_defense() {
    let s_b64 = BASE64_STANDARD.encode([0x42u8; 16]);
    let dummy_b64 = BASE64_STANDARD.encode([0x11u8; 16]);
    let xml = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="2000000" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptor></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    let info_bytes = wrap_info_stream(&xml);
    let err = decrypt_agile_package(&info_bytes, &[0u8; 24], "pass").unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::ResourceLimit);
    assert!(err.message.contains("exceeds limit"));
}

#[test]
fn test_xml_parser_single_line_and_namespaces() {
    let s_b64 = BASE64_STANDARD.encode([0x42u8; 16]);
    let dummy_b64 = BASE64_STANDARD.encode([0x11u8; 16]);
    let xml = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize='16' blockSize='16' keyBits='256' hashAlgorithm='SHA512' cipherAlgorithm='AES' cipherChaining='ChainingModeCBC' saltValue='{0}'/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="50000" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptor></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    let info = parser::parse_agile_xml(&xml).unwrap();
    assert_eq!(info.key_data.key_bytes, 32);
    assert_eq!(info.key_data.block_size, 16);
    assert_eq!(info.password_encryptor.spin_count, 50000);
    assert_eq!(info.password_encryptor.key_bytes, 32);
    assert!(info.data_integrity.is_none());
}

#[test]
fn test_xml_parser_unsupported_cipher_rejection() {
    let xml = r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="DES" cipherChaining="ChainingModeCBC" saltValue="AAAAAAAAAAAAAA=="/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="1000" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="BBBBBBBBBBBBBB==" encryptedVerifierHashInput="CCCC" encryptedVerifierHashValue="DDDD" encryptedKeyValue="EEEE"/></keyEncryptor></keyEncryptors></encryption>"#;
    let err = parser::parse_agile_xml(xml).unwrap_err();
    assert_eq!(err.kind, ConversionErrorKind::Encrypted);
    assert!(err
        .message
        .contains("Unsupported encryption cipherAlgorithm"));
}

#[test]
fn test_agile_asymmetric_key_bits_and_hash_variants() {
    let payload = b"Asymmetric keyBits and hash variant payload test!";
    let pwd = "VariantPassword!";

    // 1. keyData=128-bit AES + SHA-256, password encryptor=256-bit AES + SHA-512
    let (info1, pkg1) = build_agile_encrypted_streams_custom(
        payload,
        pwd,
        100,
        HashAlgorithm::Sha256,
        128,
        HashAlgorithm::Sha512,
        256,
    );
    assert_eq!(decrypt_agile_package(&info1, &pkg1, pwd).unwrap(), payload);

    // 2. keyData=256-bit AES + SHA-512, password encryptor=128-bit AES + SHA-256
    let (info2, pkg2) = build_agile_encrypted_streams_custom(
        payload,
        pwd,
        100,
        HashAlgorithm::Sha512,
        256,
        HashAlgorithm::Sha256,
        128,
    );
    assert_eq!(decrypt_agile_package(&info2, &pkg2, pwd).unwrap(), payload);

    // 3. AES-128 + SHA-1 end-to-end
    let (info3, pkg3) = build_agile_encrypted_streams_custom(
        payload,
        pwd,
        100,
        HashAlgorithm::Sha1,
        128,
        HashAlgorithm::Sha1,
        128,
    );
    assert_eq!(decrypt_agile_package(&info3, &pkg3, pwd).unwrap(), payload);
}

#[test]
fn test_agile_multi_segment_roundtrip() {
    // 10,003 bytes spans 3 segments (4096 + 4096 + 1811)
    let payload: Vec<u8> = (0..10_003usize).map(|i| (i % 251) as u8).collect();
    let pwd = "MultiSegmentPassword!";
    let (info, pkg) = build_agile_encrypted_streams_custom(
        &payload,
        pwd,
        100,
        HashAlgorithm::Sha256,
        128,
        HashAlgorithm::Sha256,
        128,
    );
    let decrypted = decrypt_agile_package(&info, &pkg, pwd).unwrap();
    assert_eq!(decrypted, payload);
}

#[test]
fn test_xml_parser_rejects_partial_data_integrity_and_malformed_attrs() {
    let s_b64 = BASE64_STANDARD.encode([0x42u8; 16]);
    let dummy_b64 = BASE64_STANDARD.encode([0x11u8; 16]);

    // 1. Partial <dataIntegrity> (only encryptedHmacKey)
    let xml_partial = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><dataIntegrity encryptedHmacKey="{1}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="100" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptor></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    assert_eq!(
        parser::parse_agile_xml(&xml_partial).unwrap_err().kind,
        ConversionErrorKind::CorruptInput
    );

    // 2. Overflowing spinCount
    let xml_overflow = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="99999999999999999" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptor></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    assert_eq!(
        parser::parse_agile_xml(&xml_overflow).unwrap_err().kind,
        ConversionErrorKind::CorruptInput
    );

    // 3. Invalid keyBits=129 (not 128 or 256)
    let xml_bad_bits = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="16" keyBits="129" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="100" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptor></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    assert_eq!(
        parser::parse_agile_xml(&xml_bad_bits).unwrap_err().kind,
        ConversionErrorKind::Encrypted
    );

    // 4. Invalid blockSize=32
    let xml_bad_blk = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="32" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="100" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptor></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    assert_eq!(
        parser::parse_agile_xml(&xml_bad_blk).unwrap_err().kind,
        ConversionErrorKind::CorruptInput
    );

    // 5. Self-closing <keyEncryptor .../> followed by rogue sibling <p:encryptedKey>
    let xml_empty_enc = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"/><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="100" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    assert_eq!(
        parser::parse_agile_xml(&xml_empty_enc).unwrap_err().kind,
        ConversionErrorKind::CorruptInput
    );

    // 6. Duplicate <keyData>
    let xml_dup = format!(
        r#"<encryption xmlns="http://schemas.microsoft.com/office/2006/encryption"><keyData saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><keyData saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}"/><keyEncryptors><keyEncryptor uri="http://schemas.microsoft.com/office/2006/keyEncryptor/password"><p:encryptedKey xmlns:p="http://schemas.microsoft.com/office/2006/keyEncryptor/password" spinCount="100" saltSize="16" blockSize="16" keyBits="256" hashAlgorithm="SHA512" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" saltValue="{0}" encryptedVerifierHashInput="{1}" encryptedVerifierHashValue="{1}" encryptedKeyValue="{1}"/></keyEncryptor></keyEncryptors></encryption>"#,
        s_b64, dummy_b64
    );
    assert_eq!(
        parser::parse_agile_xml(&xml_dup).unwrap_err().kind,
        ConversionErrorKind::CorruptInput
    );
}

#[test]
fn test_agile_rejects_invalid_flags_truncated_hmac_and_trailing_garbage() {
    let payload = b"Payload for structural defense tests";
    let pwd = "TestPassword!";
    let (info, pkg) = build_agile_encrypted_streams_custom(
        payload,
        pwd,
        100,
        HashAlgorithm::Sha512,
        256,
        HashAlgorithm::Sha512,
        256,
    );

    // 1. Invalid EncryptionInfo flags (not 0x40)
    let mut bad_flags_info = info.clone();
    bad_flags_info[4..8].copy_from_slice(&0x00u32.to_le_bytes());
    let err_flags = decrypt_agile_package(&bad_flags_info, &pkg, pwd).unwrap_err();
    assert_eq!(err_flags.kind, ConversionErrorKind::CorruptInput);

    // 2. Trailing ciphertext garbage (+16 bytes appended to pkg)
    let mut trailing_pkg = pkg.clone();
    trailing_pkg.extend_from_slice(&[0xAAu8; 16]);
    let err_trailing = decrypt_agile_package(&info, &trailing_pkg, pwd).unwrap_err();
    assert_eq!(err_trailing.kind, ConversionErrorKind::CorruptInput);
    assert!(err_trailing.message.contains("ciphertext length"));

    // 3. Truncated encryptedHmacValue (only 16 bytes for SHA-512 which needs 64 bytes)
    let xml = std::str::from_utf8(&info[8..]).unwrap();
    let short_b64 = BASE64_STANDARD.encode([0x22u8; 16]);
    let start = xml.find("encryptedHmacValue=\"").unwrap() + "encryptedHmacValue=\"".len();
    let end = xml[start..].find('"').unwrap() + start;
    let mut trunc_xml = String::new();
    trunc_xml.push_str(&xml[..start]);
    trunc_xml.push_str(&short_b64);
    trunc_xml.push_str(&xml[end..]);
    let trunc_info = wrap_info_stream(&trunc_xml);
    let err_trunc = decrypt_agile_package(&trunc_info, &pkg, pwd).unwrap_err();
    assert_eq!(err_trunc.kind, ConversionErrorKind::CorruptInput);
    assert!(err_trunc.message.contains("shorter than digest size"));
}
