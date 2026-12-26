//! Start a confirmed uninstaller in its own job before any of its code can run.
#[cfg(test)]
mod tests;

use super::{Plan, local_drive, wide, wide_path};
use std::{
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::{from_mut, from_ref, null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED, HANDLE, HWND, WAIT_OBJECT_0},
    System::{JobObjects::*, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};

pub struct Process {
    root: OwnedHandle,
    job: Option<OwnedHandle>,
}

impl Process {
    pub fn wait(self, on_workers: impl FnOnce()) -> Result<u32, &'static str> {
        let mut code = 0;
        let root = self.root.as_raw_handle();
        unsafe {
            if WaitForSingleObject(root, INFINITE) != WAIT_OBJECT_0
                || GetExitCodeProcess(root, &mut code) == 0
            {
                return Err("无法确认卸载器的退出状态。");
            }
        }
        drop(self.root);
        let job = self
            .job
            .ok_or("卸载器由 Windows 单独启动，无法跟踪其子进程。")?;
        wait_for_workers(&job, Duration::from_secs(600), on_workers)?;
        Ok(code)
    }
}

// A job handle is not a normal "all processes exited" signal. Query its actual
// membership after the launcher exits, including any newly spawned descendants.
fn wait_for_workers(
    job: &OwnedHandle,
    timeout: Duration,
    on_workers: impl FnOnce(),
) -> Result<(), &'static str> {
    let start = Instant::now();
    let mut notify = Some(on_workers);
    loop {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                from_mut(&mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        };
        if ok == 0 || info.TotalProcesses == 0 {
            return Err("无法确认卸载进程组的状态。");
        }
        if info.ActiveProcesses == 0 {
            return Ok(());
        }
        if start.elapsed() >= timeout {
            return Err("卸载器退出后仍有子进程运行，等待超时。");
        }
        if let Some(notify) = notify.take() {
            notify();
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// Keep the opaque list pointer-aligned and delete it before freeing its backing storage.
struct Attributes(Vec<usize>);
impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        }
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(storage))
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) }
    }
}

fn command_line(plan: &Plan) -> Vec<u16> {
    // lpApplicationName is always supplied separately. Only quote argv[0],
    // preserving the vendor's original argument string without shell parsing.
    let mut line = vec![b'"' as u16];
    line.extend(plan.file.as_os_str().encode_wide());
    line.push(b'"' as u16);
    if !plan.args.is_empty() {
        line.push(b' ' as u16);
        line.extend(plan.args.encode_utf16());
    }
    line.push(0);
    line
}

pub fn start(parent: HWND, plan: &Plan) -> Result<Option<Process>, String> {
    if !local_drive(&plan.file) || !plan.file.is_file() {
        return Err(format!(
            "找不到本地卸载程序。\n\n{}\n\n请刷新列表，或通过 Windows 设置管理此软件。",
            plan.file.display()
        ));
    }
    // Preserve the shell's zone checks for downloaded files and when we cannot
    // determine whether a source-zone mark is present.
    let mut zone = plan.file.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    if !std::fs::File::open(zone).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return shell_start(parent, plan);
    }
    // Non-inheritable, unnamed job. No breakaway or kill-on-close flags: closing
    // Fox, stopping the queue and timing out must all leave the uninstaller alone.
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(format!(
            "无法创建卸载进程组。{}",
            io::Error::last_os_error()
        ));
    }
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let handle = job.as_raw_handle(); // Attribute value must outlive the list.
    let mut attributes = Attributes::new().map_err(|e| format!("无法初始化进程跟踪。{e}"))?;
    let list = attributes.0.as_mut_ptr().cast();
    let updated = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            from_ref(&handle).cast(),
            size_of::<HANDLE>(),
            null_mut(),
            null(),
        )
    };
    if updated == 0 {
        return Err(format!("无法设置进程跟踪。{}", io::Error::last_os_error()));
    }
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: if cfg!(test) { SW_HIDE } else { SW_SHOWNORMAL } as u16,
            ..Default::default()
        },
        lpAttributeList: list,
    };
    let file = wide_path(&plan.file);
    let mut line = command_line(plan);
    let dir = plan.file.parent().map(wide_path);
    let mut info = PROCESS_INFORMATION::default();
    let created = unsafe {
        CreateProcessW(
            file.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT,
            null(),
            dir.as_ref().map_or(null(), |d| d.as_ptr()),
            from_ref(&startup).cast(),
            &mut info,
        )
    };
    if created == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED as i32) {
            return shell_start(parent, plan);
        }
        return Err(format!("Windows 未能在进程组中启动卸载程序。\n\n{err}"));
    }
    unsafe {
        drop(OwnedHandle::from_raw_handle(info.hThread));
        Ok(Some(Process {
            root: OwnedHandle::from_raw_handle(info.hProcess),
            job: Some(job),
        }))
    }
}

// Only Windows may prompt for elevation. The shell cannot bind the new process
// to our job at creation, so even a successful exit cannot advance the queue.
fn shell_start(parent: HWND, plan: &Plan) -> Result<Option<Process>, String> {
    let file = wide_path(&plan.file);
    let args = wide(&plan.args);
    let dir = plan.file.parent().map(wide_path);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        hwnd: parent,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::core::w!("open"),
        lpFile: file.as_ptr(),
        lpParameters: args.as_ptr(),
        lpDirectory: dir.as_ref().map_or(null(), |p| p.as_ptr()),
        nShow: if cfg!(test) { SW_HIDE } else { SW_SHOWNORMAL },
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut sei) } == 0 {
        let err = io::Error::last_os_error();
        return Err(if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            "操作已取消。".into()
        } else {
            format!("Windows 未能启动卸载程序。\n\n{err}")
        });
    }
    Ok((!sei.hProcess.is_null()).then(|| Process {
        root: unsafe { OwnedHandle::from_raw_handle(sei.hProcess) },
        job: None,
    }))
}
