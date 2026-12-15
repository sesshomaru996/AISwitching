#[cfg(test)]
mod tests {
    #[test]
    fn encrypts_and_round_trips_fixture() {
        let sample = b"synthetic snapshot";
        let sealed = super::seal(sample).unwrap();
        assert_ne!(sealed, sample);
        assert_eq!(super::open(&sealed).unwrap(), sample);
        assert!(super::open(sample).is_err());
    }
}

use anyhow::{Result, anyhow};
use std::{io, ptr, slice};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData},
};

pub fn seal(bytes: &[u8]) -> Result<Vec<u8>> {
    transform(bytes, true)
}

pub fn open(bytes: &[u8]) -> Result<Vec<u8>> {
    transform(bytes, false)
}

fn transform(bytes: &[u8], protect: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
    let success = unsafe {
        if protect {
            CryptProtectData(&input, ptr::null(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
    };
    if success == 0 {
        return Err(anyhow!(tr!("dpapi.error", error = io::Error::last_os_error())));
    }
    let result = if output.cbData == 0 {
        Vec::new()
    } else {
        unsafe { slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec()
    };
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(result)
}

