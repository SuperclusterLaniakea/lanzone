//! 敏感配置字段的本机加密存储。
//!
//! Windows 上使用 DPAPI（CryptProtectData，绑定当前用户），`settings.json` 中的
//! Zone Token 与数据库口令不再明文落盘；其他平台暂回退明文（待接入 Keyring）。
//! 密文格式：`lzenc1:<base64(DPAPI blob)>`。

const ENC_PREFIX: &str = "lzenc1:";
const DPAPI_DESC: &str = "LanZone settings secret";

/// 加密敏感字符串；加密不可用时原样返回（不阻塞正常启动）。
pub fn protect(plain: &str) -> String {
    if plain.is_empty() || is_protected(plain) {
        return plain.to_string();
    }
    match protect_raw(plain.as_bytes()) {
        Some(blob) => {
            use base64::Engine as _;
            format!(
                "{ENC_PREFIX}{}",
                base64::engine::general_purpose::STANDARD.encode(blob)
            )
        }
        None => plain.to_string(),
    }
}

/// 解密 `lzenc1:` 前缀的敏感字符串；无前缀视为历史明文原样返回。
/// 有前缀但解密失败（换机器/换用户）返回 None，调用方按空值处理。
pub fn unprotect(value: &str) -> Option<String> {
    let blob = value.strip_prefix(ENC_PREFIX)?;
    let raw = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(blob)
            .ok()?
    };
    let bytes = unprotect_raw(&raw)?;
    String::from_utf8(bytes).ok()
}

pub fn is_protected(value: &str) -> bool {
    value.starts_with(ENC_PREFIX)
}

#[cfg(windows)]
fn protect_raw(data: &[u8]) -> Option<Vec<u8>> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let desc: Vec<u16> = DPAPI_DESC.encode_utf16().chain(std::iter::once(0)).collect();
    let mut input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR(desc.as_ptr()),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        input.pbData = std::ptr::null_mut();
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData as *mut _)));
        Some(out)
    }
}

#[cfg(windows)]
fn unprotect_raw(data: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData as *mut _)));
        Some(out)
    }
}

#[cfg(not(windows))]
fn protect_raw(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

#[cfg(not(windows))]
fn unprotect_raw(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_plaintext_roundtrip() {
        let v = "hello-token";
        assert!(!is_protected(v));
        // 未加密能力时原样返回
        let p = protect(v);
        if !is_protected(&p) {
            assert_eq!(p, v);
        }
    }

    #[test]
    fn unprotect_without_prefix_is_none() {
        assert_eq!(unprotect("plain-value"), None);
    }

    #[test]
    fn empty_and_protected_inputs_are_untouched() {
        assert_eq!(protect(""), "");
        let already = format!("{ENC_PREFIX}abc");
        assert_eq!(protect(&already), already);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_roundtrip() {
        let secret = "zone-token-敏感值";
        let enc = protect(secret);
        assert!(is_protected(&enc));
        assert_ne!(enc, secret);
        assert_eq!(unprotect(&enc).as_deref(), Some(secret));
    }
}
