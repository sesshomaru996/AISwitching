use anyhow::{Result, anyhow};
use std::{io, ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
    System::Threading::CreateMutexW,
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
    },
};

pub const APP_MUTEX_NAME: &str = r"Local\AISwitching_SingleInstance_v1";
pub const WM_APP_ACTIVATE: u32 = 0x8000 + 10;

pub struct SingleInstance {
    handle: HANDLE,
}

impl SingleInstance {
    pub fn acquire(name: &str) -> Result<Option<Self>> {
        let wide_name = wide(name);
        let handle = unsafe { CreateMutexW(ptr::null(), 0, wide_name.as_ptr()) };
        if handle.is_null() {
            return Err(anyhow!(
                "Không tạo được mutex single-instance: {}",
                io::Error::last_os_error()
            ));
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { CloseHandle(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

pub fn notify_existing_instance(window_class: &str) -> bool {
    let class_wide = wide(window_class);
    let hwnd = unsafe { FindWindowW(class_wide.as_ptr(), ptr::null()) };
    if hwnd.is_null() {
        return false;
    }
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != 0 {
        unsafe { AllowSetForegroundWindow(pid) };
    }
    unsafe { PostMessageW(hwnd, WM_APP_ACTIVATE, 0, 0) != 0 }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn single_instance_mutex_blocks_duplicate_until_dropped() {
        let name = format!(r"Local\AISwitching_Test_{}", Uuid::new_v4());
        let first = SingleInstance::acquire(&name).unwrap();
        assert!(first.is_some());

        let second = SingleInstance::acquire(&name).unwrap();
        assert!(second.is_none());

        drop(first);
        let third = SingleInstance::acquire(&name).unwrap();
        assert!(third.is_some());
    }
}
