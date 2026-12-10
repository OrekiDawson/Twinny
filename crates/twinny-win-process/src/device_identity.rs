use std::{io, ptr, slice};

use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};
use zeroize::{Zeroize, Zeroizing};

const CONTEXT: &[u8] = b"Twinny Agent Link device identity v1";

struct 系统输出(CRYPT_INTEGER_BLOB);

impl 系统输出 {
    fn new() -> Self {
        Self(CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        })
    }

    fn bytes(&self) -> io::Result<&[u8]> {
        if self.0.pbData.is_null() || self.0.cbData == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: DPAPI allocates and initializes this buffer and reports its size.
        Ok(unsafe { slice::from_raw_parts(self.0.pbData, self.0.cbData as usize) })
    }
}

impl Drop for 系统输出 {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            // SAFETY: output memory belongs to this wrapper until LocalFree.
            unsafe {
                slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize).zeroize();
                LocalFree(self.0.pbData.cast());
            }
        }
    }
}

fn 输入(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    let cb_data = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    Ok(CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// 使用 Windows 当前用户的 DPAPI 上下文封存设备身份。
pub fn 封存(secret: &[u8; 32]) -> io::Result<Vec<u8>> {
    let input = 输入(secret)?;
    let entropy = 输入(CONTEXT)?;
    let mut output = 系统输出::new();
    // SAFETY: input buffers are read-only and live for the call. DPAPI owns the output allocation.
    let result = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(output.bytes()?.to_vec())
}

pub fn 解封(encoded: &[u8]) -> io::Result<Zeroizing<[u8; 32]>> {
    let input = 输入(encoded)?;
    let entropy = 输入(CONTEXT)?;
    let mut output = 系统输出::new();
    // SAFETY: input buffers are read-only and live for the call. No description or prompt is requested.
    let result = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = output.bytes()?;
    if bytes.len() != 32 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut secret = Zeroizing::new([0; 32]);
    secret.copy_from_slice(bytes);
    Ok(secret)
}
