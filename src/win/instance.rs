//! Single-instance Windows named event guard.

use color_eyre::eyre::{Result, eyre};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::System::Threading::CreateEventW;

const INSTANCE_EVENT_NAME: &str = r"Local\hex.api.stt.instance";

pub struct SingleInstance {
    handle: HANDLE,
}

unsafe impl Send for SingleInstance {}

impl SingleInstance {
    pub fn claim() -> Result<Option<Self>> {
        let name: Vec<u16> = INSTANCE_EVENT_NAME.encode_utf16().chain([0]).collect();
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(eyre!("could not create Windows single-instance event"));
        }
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already {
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
        }
    }
}
