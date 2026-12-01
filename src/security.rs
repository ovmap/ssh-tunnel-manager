//! 敏感数据加密：Windows 下用 DPAPI（CryptProtectData/CryptUnprotectData）。
//! 用户作用域、无需管理密钥；密文以十六进制字符串形式落盘。
//! 非 Windows 平台退化为明文透传（本应用仅面向 Windows，此处仅为编译/测试兜底）。

/// 加密明文口令，返回十六进制密文。
#[cfg(windows)]
pub fn encrypt_password(plain: &str) -> Result<String, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY：in_blob/out_blob 为有效内存块；其余 null 参数等价于默认值。
    let ok = unsafe {
        CryptProtectData(
            &mut in_blob,
            std::ptr::null(),   // 描述（可选）
            std::ptr::null(),   // 附加熵（可选）
            std::ptr::null(),   // 保留
            std::ptr::null(),   // 提示结构（UI_FORBIDDEN 时忽略）
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(format!(
            "CryptProtectData 失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let hex = hex_encode(bytes);
    unsafe { LocalFree(out_blob.pbData as _) };
    Ok(hex)
}

/// 解密十六进制密文，返回明文口令。
#[cfg(windows)]
pub fn decrypt_password(hex: &str) -> Result<String, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let bytes = hex_decode(hex)?;
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let mut desc = std::ptr::null_mut();
    // SAFETY：同上，输入只读、输出由 API 分配后需 LocalFree 释放。
    let ok = unsafe {
        CryptUnprotectData(
            &mut in_blob,
            &mut desc,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(format!(
            "CryptUnprotectData 失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    let plain = unsafe {
        String::from_utf8_lossy(std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize))
            .into_owned()
    };
    if !desc.is_null() {
        unsafe { LocalFree(desc as _) };
    }
    unsafe { LocalFree(out_blob.pbData as _) };
    Ok(plain)
}

#[cfg(not(windows))]
pub fn encrypt_password(plain: &str) -> Result<String, String> {
    Ok(plain.to_string())
}

#[cfg(not(windows))]
pub fn decrypt_password(enc: &str) -> Result<String, String> {
    Ok(enc.to_string())
}

#[cfg(windows)]
fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(windows)]
fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("密文十六进制长度非法".into());
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char)
            .to_digit(16)
            .ok_or_else(|| "密文包含非法字符".to_string())?;
        let lo = (b[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| "密文包含非法字符".to_string())?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip() {
        let plain = "s3cr3t-口令-123";
        let enc = encrypt_password(plain).expect("加密应成功");
        assert_ne!(enc, plain, "密文不得等于明文");
        assert!(enc.chars().all(|c| c.is_ascii_hexdigit()), "密文应为十六进制");
        assert_eq!(decrypt_password(&enc).expect("解密应成功"), plain);
    }

    #[test]
    fn dpapi_unique_ciphertext() {
        let a = encrypt_password("same").unwrap();
        let b = encrypt_password("same").unwrap();
        // DPAPI 每次加密引入随机盐，同一明文两次密文不同
        assert_ne!(a, b);
    }
}