// 静态敏感数据加密：AES-256-GCM（encrypt-then-authenticate）
//
// 落库格式：`enc:v1:<nonce_hex>:<ciphertext_hex>`；无前缀的旧数据视为明文，
// 读取时原样返回，写入时统一加密，从而无需停机迁移。
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, OsRng, rand_core::RngCore},
};
use sha2::{Digest, Sha256};

use crate::error::{AppError, internal};

const PREFIX: &str = "enc:v1:";

fn cipher(key: &str) -> Aes256Gcm {
    let digest = Sha256::digest(key.as_bytes());
    Aes256Gcm::new(aes_gcm::Key::<Aes256Gcm>::from_slice(&digest))
}

/// 加密后入库。空字符串不加密（保持为 None/空，便于判空）。
pub fn encrypt(plain: &str, key: &str) -> Result<String, AppError> {
    if plain.is_empty() || plain.starts_with(PREFIX) {
        return Ok(plain.to_string());
    }
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher(key)
        .encrypt(nonce, plain.as_bytes())
        .map_err(|_| internal("加密敏感数据失败"))?;
    Ok(format!(
        "{PREFIX}{}:{}",
        hex::encode(nonce_bytes),
        hex::encode(ct)
    ))
}

/// 解密读取；非 `enc:v1:` 前缀的内容按历史明文处理。
pub fn decrypt(stored: &str, key: &str) -> Result<String, AppError> {
    let Some(rest) = stored.strip_prefix(PREFIX) else {
        return Ok(stored.to_string());
    };
    let (nonce_hex, ct_hex) = rest
        .split_once(':')
        .ok_or_else(|| internal("令牌密文格式错误"))?;
    let nonce_bytes = hex::decode(nonce_hex).map_err(|_| internal("令牌密文格式错误"))?;
    let ct = hex::decode(ct_hex).map_err(|_| internal("令牌密文格式错误"))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let plain = cipher(key)
        .decrypt(nonce, ct.as_slice())
        .map_err(|_| internal("令牌解密失败（密钥可能已变更）"))?;
    String::from_utf8(plain).map_err(|_| internal("令牌明文格式错误"))
}

/// 加密 Option 字段（保留 None）。
pub fn encrypt_opt(v: Option<&str>, key: &str) -> Result<Option<String>, AppError> {
    match v {
        Some(s) if !s.is_empty() => Ok(Some(encrypt(s, key)?)),
        _ => Ok(None),
    }
}

/// 解密 Option 字段。
pub fn decrypt_opt(v: Option<&str>, key: &str) -> Result<Option<String>, AppError> {
    match v {
        Some(s) if !s.is_empty() => Ok(Some(decrypt(s, key)?)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_plaintext_fallback() {
        let key = "test-key";
        let enc = encrypt("secret-token", key).unwrap();
        assert!(enc.starts_with(PREFIX));
        assert_ne!(enc, "secret-token");
        assert_eq!(decrypt(&enc, key).unwrap(), "secret-token");
        assert_eq!(decrypt("legacy-plain", key).unwrap(), "legacy-plain");
    }
}
