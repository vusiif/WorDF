//! Test helper builders for MS-OFFCRYPTO Agile encrypted packages.
//! License: GPL-3.0-or-later

use base64::prelude::*;
use std::io::Cursor;

use super::{
    derive_key, derive_password_hash, BLOCK_KEY_DATA_INTEGRITY_HMAC_KEY,
    BLOCK_KEY_DATA_INTEGRITY_HMAC_VALUE, BLOCK_KEY_KEY_VALUE, BLOCK_KEY_VERIFIER_INPUT,
    BLOCK_KEY_VERIFIER_VALUE,
};
use crate::crypto::cipher::{aes_cbc_encrypt, HashAlgorithm};

fn hash_algo_xml_name(algo: HashAlgorithm) -> &'static str {
    match algo {
        HashAlgorithm::Sha512 => "SHA512",
        HashAlgorithm::Sha256 => "SHA256",
        HashAlgorithm::Sha1 => "SHA1",
    }
}

/// Construct raw `(EncryptionInfo, EncryptedPackage)` streams with configurable
/// keyData and password-encryptor algorithms/key sizes (including asymmetric keyBits).
pub(crate) fn build_agile_encrypted_streams_custom(
    docx_bytes: &[u8],
    password: &str,
    spin_count: u32,
    key_data_algo: HashAlgorithm,
    key_data_bits: usize,
    pwd_algo: HashAlgorithm,
    pwd_bits: usize,
) -> (Vec<u8>, Vec<u8>) {
    let salt = [0x7au8; 16];
    let key_data_bytes = key_data_bits / 8;
    let pwd_key_bytes = pwd_bits / 8;

    let h = derive_password_hash(password, &salt, spin_count, pwd_algo);
    let k_input = derive_key(&h, &BLOCK_KEY_VERIFIER_INPUT, pwd_key_bytes, pwd_algo);
    let k_val = derive_key(&h, &BLOCK_KEY_VERIFIER_VALUE, pwd_key_bytes, pwd_algo);
    let k_key = derive_key(&h, &BLOCK_KEY_KEY_VALUE, pwd_key_bytes, pwd_algo);

    let ver_input = [0x55u8; 16];
    let mut ver_hash_padded = pwd_algo.digest(&ver_input);
    while !ver_hash_padded.len().is_multiple_of(16) {
        ver_hash_padded.push(0);
    }

    let pkg_key = vec![0x33u8; key_data_bytes];
    let enc_ver_input = aes_cbc_encrypt(&k_input, &salt, &ver_input).unwrap();
    let enc_ver_val = aes_cbc_encrypt(&k_val, &salt, &ver_hash_padded).unwrap();
    let enc_key_val = aes_cbc_encrypt(&k_key, &salt, &pkg_key).unwrap();

    let mut pkg_stream = Vec::new();
    pkg_stream.extend_from_slice(&(docx_bytes.len() as u64).to_le_bytes());
    let (segment_size, num_segments) = (4096, docx_bytes.len().div_ceil(4096));
    for seg_idx in 0..num_segments {
        let (start, end) = (
            seg_idx * segment_size,
            (seg_idx * segment_size + segment_size).min(docx_bytes.len()),
        );
        let mut slice = docx_bytes[start..end].to_vec();
        while !slice.len().is_multiple_of(16) {
            slice.push(0);
        }
        let mut seg_hash_buf = Vec::with_capacity(salt.len() + 4);
        seg_hash_buf.extend_from_slice(&salt);
        seg_hash_buf.extend_from_slice(&(seg_idx as u32).to_le_bytes());
        let seg_iv_hash = key_data_algo.digest(&seg_hash_buf);
        pkg_stream
            .extend_from_slice(&aes_cbc_encrypt(&pkg_key, &seg_iv_hash[..16], &slice).unwrap());
    }

    let dig_len = key_data_algo.digest_size();
    let hmac_salt = vec![0x5au8; dig_len];
    let mut hmac_salt_padded = hmac_salt.clone();
    while !hmac_salt_padded.len().is_multiple_of(16) {
        hmac_salt_padded.push(0);
    }
    let mut iv1_buf = Vec::new();
    iv1_buf.extend_from_slice(&salt);
    iv1_buf.extend_from_slice(&BLOCK_KEY_DATA_INTEGRITY_HMAC_KEY);
    let iv1 = key_data_algo.digest(&iv1_buf);
    let enc_hmac_key = aes_cbc_encrypt(&pkg_key, &iv1[..16], &hmac_salt_padded).unwrap();

    let mut computed_hmac_padded = key_data_algo.hmac(&hmac_salt, &pkg_stream);
    while !computed_hmac_padded.len().is_multiple_of(16) {
        computed_hmac_padded.push(0);
    }
    let mut iv2_buf = Vec::new();
    iv2_buf.extend_from_slice(&salt);
    iv2_buf.extend_from_slice(&BLOCK_KEY_DATA_INTEGRITY_HMAC_VALUE);
    let iv2 = key_data_algo.digest(&iv2_buf);
    let enc_hmac_val = aes_cbc_encrypt(&pkg_key, &iv2[..16], &computed_hmac_padded).unwrap();

    let (s_b64, v_in, v_val, k_val, h_key, h_val) = (
        BASE64_STANDARD.encode(salt),
        BASE64_STANDARD.encode(enc_ver_input),
        BASE64_STANDARD.encode(enc_ver_val),
        BASE64_STANDARD.encode(enc_key_val),
        BASE64_STANDARD.encode(enc_hmac_key),
        BASE64_STANDARD.encode(enc_hmac_val),
    );
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><encryption xmlns=\"http://schemas.microsoft.com/office/2006/encryption\"><keyData saltSize=\"16\" blockSize=\"16\" keyBits=\"{kd_bits}\" hashAlgorithm=\"{kd_algo}\" cipherAlgorithm=\"AES\" cipherChaining=\"ChainingModeCBC\" saltValue=\"{s_b64}\"/><dataIntegrity encryptedHmacKey=\"{h_key}\" encryptedHmacValue=\"{h_val}\"/><keyEncryptors><keyEncryptor uri=\"http://schemas.microsoft.com/office/2006/keyEncryptor/password\"><p:encryptedKey xmlns:p=\"http://schemas.microsoft.com/office/2006/keyEncryptor/password\" spinCount=\"{spin_count}\" saltSize=\"16\" blockSize=\"16\" keyBits=\"{p_bits}\" hashAlgorithm=\"{p_algo}\" cipherAlgorithm=\"AES\" cipherChaining=\"ChainingModeCBC\" saltValue=\"{s_b64}\" encryptedVerifierHashInput=\"{v_in}\" encryptedVerifierHashValue=\"{v_val}\" encryptedKeyValue=\"{k_val}\"/></keyEncryptor></keyEncryptors></encryption>",
        kd_bits = key_data_bits,
        kd_algo = hash_algo_xml_name(key_data_algo),
        s_b64 = s_b64,
        h_key = h_key,
        h_val = h_val,
        spin_count = spin_count,
        p_bits = pwd_bits,
        p_algo = hash_algo_xml_name(pwd_algo),
        v_in = v_in,
        v_val = v_val,
        k_val = k_val
    );

    let mut info_bytes = Vec::new();
    info_bytes.extend_from_slice(&4u16.to_le_bytes());
    info_bytes.extend_from_slice(&4u16.to_le_bytes());
    info_bytes.extend_from_slice(&0x40u32.to_le_bytes());
    info_bytes.extend_from_slice(xml.as_bytes());

    (info_bytes, pkg_stream)
}

/// Helper for constructing standard MS-OFFCRYPTO Agile encrypted CFB package in tests.
pub fn build_agile_encrypted_cfb_for_test(docx_bytes: &[u8], password: &str) -> Vec<u8> {
    build_agile_encrypted_cfb_with_spin_for_test(docx_bytes, password, 1_000)
}

pub fn build_agile_encrypted_cfb_with_spin_for_test(
    docx_bytes: &[u8],
    password: &str,
    spin_count: u32,
) -> Vec<u8> {
    let (info_bytes, pkg_stream) = build_agile_encrypted_streams_custom(
        docx_bytes,
        password,
        spin_count,
        HashAlgorithm::Sha512,
        256,
        HashAlgorithm::Sha512,
        256,
    );

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut comp = cfb::CompoundFile::create(&mut cursor).unwrap();
        let mut s1 = comp.create_new_stream("/EncryptionInfo").unwrap();
        std::io::Write::write_all(&mut s1, &info_bytes).unwrap();
        let mut s2 = comp.create_new_stream("/EncryptedPackage").unwrap();
        std::io::Write::write_all(&mut s2, &pkg_stream).unwrap();
    }
    cursor.into_inner()
}
