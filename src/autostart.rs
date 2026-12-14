use anyhow::{Result, anyhow};
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    },
};

pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE_NAME: &str = "AISwitching";

pub trait StartupRegistry {
    fn read(&self, name: &str) -> Result<Option<String>>;
    fn write(&self, name: &str, value: &str) -> Result<()>;
    fn delete(&self, name: &str) -> Result<()>;
}

pub struct WindowsRunRegistry;

impl WindowsRunRegistry {
    fn open_key(&self, access: u32) -> Result<HKEY> {
        let subkey = wide(RUN_SUBKEY);
        let mut hkey: HKEY = ptr::null_mut();
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut hkey) };
        if status != ERROR_SUCCESS {
            return Err(anyhow!(
                "Không mở được Registry Run (mã lỗi Win32: {status})"
            ));
        }
        Ok(hkey)
    }
}

impl StartupRegistry for WindowsRunRegistry {
    fn read(&self, name: &str) -> Result<Option<String>> {
        let hkey = match self.open_key(KEY_READ) {
            Ok(h) => h,
            Err(_) => return Ok(None),
        };
        let value_name = wide(name);
        let mut kind: REG_VALUE_TYPE = 0;
        let mut bytes_len: u32 = 0;
        let first = unsafe {
            RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                ptr::null(),
                &mut kind,
                ptr::null_mut(),
                &mut bytes_len,
            )
        };
        if first == ERROR_FILE_NOT_FOUND {
            unsafe { RegCloseKey(hkey) };
            return Ok(None);
        }
        if first != ERROR_SUCCESS && first != ERROR_MORE_DATA {
            unsafe { RegCloseKey(hkey) };
            return Err(anyhow!("Không đọc được Registry Run (mã lỗi Win32: {first})"));
        }
        if bytes_len == 0 {
            unsafe { RegCloseKey(hkey) };
            return Ok(Some(String::new()));
        }
        let mut buf = vec![0u8; bytes_len as usize];
        let second = unsafe {
            RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                ptr::null(),
                &mut kind,
                buf.as_mut_ptr(),
                &mut bytes_len,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if second != ERROR_SUCCESS {
            return Err(anyhow!("Không đọc được giá trị Registry Run (mã lỗi Win32: {second})"));
        }
        let u16_count = (bytes_len as usize) / 2;
        let mut u16s = Vec::with_capacity(u16_count);
        for chunk in buf[..u16_count * 2].chunks_exact(2) {
            u16s.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        while u16s.last() == Some(&0) {
            u16s.pop();
        }
        Ok(Some(OsString::from_wide(&u16s).to_string_lossy().into_owned()))
    }

    fn write(&self, name: &str, value: &str) -> Result<()> {
        let hkey = self.open_key(KEY_WRITE)?;
        let value_name = wide(name);
        let data_wide = wide(value);
        let data_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(data_wide.as_ptr().cast::<u8>(), data_wide.len() * 2)
        };
        let status = unsafe {
            RegSetValueExW(
                hkey,
                value_name.as_ptr(),
                0,
                REG_SZ,
                data_bytes.as_ptr(),
                data_bytes.len() as u32,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if status != ERROR_SUCCESS {
            return Err(anyhow!(
                "Không ghi được mục khởi động cùng Windows (mã lỗi Win32: {status})"
            ));
        }
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<()> {
        let hkey = match self.open_key(KEY_WRITE) {
            Ok(h) => h,
            Err(_) => return Ok(()),
        };
        let value_name = wide(name);
        let status = unsafe { RegDeleteValueW(hkey, value_name.as_ptr()) };
        unsafe { RegCloseKey(hkey) };
        if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
            return Err(anyhow!(
                "Không xoá được mục khởi động cùng Windows (mã lỗi Win32: {status})"
            ));
        }
        Ok(())
    }
}

pub fn format_run_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

pub fn sync_startup_entry(
    reg: &dyn StartupRegistry,
    enabled: bool,
    exe_path: &Path,
) -> Result<()> {
    if enabled {
        let cmd = format_run_command(exe_path);
        if reg.read(RUN_VALUE_NAME)?.as_deref() != Some(cmd.as_str()) {
            reg.write(RUN_VALUE_NAME, &cmd)?;
        }
    } else if reg.read(RUN_VALUE_NAME)?.is_some() {
        reg.delete(RUN_VALUE_NAME)?;
    }
    Ok(())
}

pub fn apply_windows_startup(enabled: bool) -> Result<()> {
    let exe_path = std::env::current_exe()
        .map_err(|e| anyhow!("Không xác định được đường dẫn aiswitching.exe: {e}"))?;
    sync_startup_entry(&WindowsRunRegistry, enabled, &exe_path)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

    #[derive(Default)]
    struct FakeRegistry {
        values: RefCell<BTreeMap<String, String>>,
    }

    impl StartupRegistry for FakeRegistry {
        fn read(&self, name: &str) -> Result<Option<String>> {
            Ok(self.values.borrow().get(name).cloned())
        }

        fn write(&self, name: &str, value: &str) -> Result<()> {
            self.values
                .borrow_mut()
                .insert(name.to_owned(), value.to_owned());
            Ok(())
        }

        fn delete(&self, name: &str) -> Result<()> {
            self.values.borrow_mut().remove(name);
            Ok(())
        }
    }

    #[test]
    fn quotes_exe_path_and_toggles_fake_registry() {
        let reg = FakeRegistry::default();
        let exe = Path::new(r"C:\Program Files\AISwitching\aiswitching.exe");
        assert_eq!(
            format_run_command(exe),
            r#""C:\Program Files\AISwitching\aiswitching.exe""#
        );

        sync_startup_entry(&reg, true, exe).unwrap();
        assert_eq!(
            reg.read(RUN_VALUE_NAME).unwrap().as_deref(),
            Some(r#""C:\Program Files\AISwitching\aiswitching.exe""#)
        );

        sync_startup_entry(&reg, false, exe).unwrap();
        assert!(reg.read(RUN_VALUE_NAME).unwrap().is_none());
    }
}
