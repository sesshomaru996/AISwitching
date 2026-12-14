use anyhow::{Context, Result, ensure};
use std::{io, ptr, slice};
use windows_sys::Win32::{
    Foundation::ERROR_NOT_FOUND,
    Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    },
};

pub trait Credentials {
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>>;
    fn write(&self, target: &str, user: &str, bytes: &[u8]) -> Result<()>;
    fn delete(&self, target: &str) -> Result<()>;
}

pub const MAX_BLOB: usize = 2560;

pub struct WindowsCredentials;

impl Credentials for WindowsCredentials {
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>> {
        let target = wide(target);
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                return Ok(None);
            }
            return Err(error).context("Không đọc được Credential Manager");
        }
        let value = unsafe {
            let value = &*credential;
            let bytes = if value.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                slice::from_raw_parts(value.CredentialBlob, value.CredentialBlobSize as usize).to_vec()
            };
            CredFree(credential.cast());
            bytes
        };
        Ok(Some(value))
    }

    fn write(&self, target: &str, user: &str, bytes: &[u8]) -> Result<()> {
        ensure!(bytes.len() <= MAX_BLOB, "Credential vượt quá 2560 byte");
        let mut target = wide(target);
        let mut user = wide(user);
        let value = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..unsafe { std::mem::zeroed() }
        };
        if unsafe { CredWriteW(&value, 0) } == 0 {
            return Err(io::Error::last_os_error()).context("Không ghi được Credential Manager");
        }
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<()> {
        let target = wide(target);
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                return Err(error).context("Không xoá được mục trong Credential Manager");
            }
        }
        Ok(())
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
#[derive(Default)]
pub struct FakeCredentials {
    pub values: std::cell::RefCell<std::collections::BTreeMap<String, Vec<u8>>>,
    pub fail_write: std::cell::Cell<bool>,
}

#[cfg(test)]
impl Credentials for FakeCredentials {
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.values.borrow().get(target).cloned())
    }

    fn write(&self, target: &str, _: &str, bytes: &[u8]) -> Result<()> {
        ensure!(!self.fail_write.get(), "injected write failure");
        self.values.borrow_mut().insert(target.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<()> {
        self.values.borrow_mut().remove(target);
        Ok(())
    }
}

