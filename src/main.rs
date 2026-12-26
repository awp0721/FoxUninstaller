#![cfg_attr(not(test), windows_subsystem = "windows")]
#![allow(non_snake_case)]

mod batch;
mod catalog;
mod cleanup;
mod command;
mod compare;
mod local;
mod native;
mod receipts;
mod registry;
mod ui;
mod update;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn main() -> std::process::ExitCode {
    use windows_sys::Win32::System::{Com::*, LibraryLoader::*};
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        let com = CoInitializeEx(
            std::ptr::null(),
            COINIT_APARTMENTTHREADED as u32 | COINIT_DISABLE_OLE1DDE as u32,
        );
        let check = std::env::args_os().nth(1).is_some_and(|s| s == "--check");
        let result = if check { ui::check() } else { ui::run() };
        if !check && let Err(e) = &result {
            native::notice(std::ptr::null_mut(), "无法启动 Fox Uninstaller", e, true);
        }
        if com >= 0 {
            CoUninitialize();
        }
        if result.is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        }
    }
}
