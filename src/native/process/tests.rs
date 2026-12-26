use super::{Plan, command_line, shell_start, start, wait_for_workers};
use crate::wide;
use std::{
    env,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{self, Command},
    ptr::{null, null_mut},
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::{
        JobObjects::CreateJobObjectW,
        Threading::{CREATE_NO_WINDOW, CreateEventW, SetEvent, WaitForSingleObject},
    },
};

const PROBE: &str = "native::process::tests::tree_probe";
const PREFIX: &str = r"Local\FoxUninstallerTree-";

fn event(name: &str) -> OwnedHandle {
    let handle = unsafe { CreateEventW(null(), 1, 0, wide(name).as_ptr()) };
    assert!(!handle.is_null(), "{}", std::io::Error::last_os_error());
    unsafe { OwnedHandle::from_raw_handle(handle) }
}

fn wait_for(handle: &OwnedHandle) {
    assert_eq!(
        unsafe { WaitForSingleObject(handle.as_raw_handle(), 10_000) },
        WAIT_OBJECT_0
    );
}

#[test]
fn tree_probe() {
    let Some(name) = env::args().find(|arg| arg.starts_with(PREFIX)) else {
        return;
    };
    if let Some(base) = name.strip_suffix("-child") {
        let release = event(base);
        let ready = event(&format!("{base}-ready"));
        assert_ne!(unsafe { SetEvent(ready.as_raw_handle()) }, 0);
        wait_for(&release);
    } else {
        // Simulate a bootstrapper that leaves its worker running and exits immediately.
        drop(
            Command::new(env::current_exe().unwrap())
                .args(["--exact", PROBE, "--skip", &format!("{name}-child")])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap(),
        );
    }
}

#[test]
fn waits_for_worker_after_bootstrapper_exits() {
    let name = format!("{PREFIX}{}", process::id());
    let ready = event(&format!("{name}-ready"));
    let release = event(&name);
    let plan = Plan {
        file: env::current_exe().unwrap(),
        args: format!("--exact {PROBE} --skip {name}"),
    };
    let process = start(null_mut(), &plan).unwrap().unwrap();
    wait_for(&process.root);
    wait_for(&ready);
    assert!(wait_for_workers(process.job.as_ref().unwrap(), Duration::ZERO, || {}).is_err());

    let (tx, rx) = mpsc::channel();
    let (waiting, started) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(process.wait(|| waiting.send(()).unwrap()));
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let early = rx.recv_timeout(Duration::from_millis(250));
    assert_ne!(unsafe { SetEvent(release.as_raw_handle()) }, 0);
    assert_eq!(early, Err(RecvTimeoutError::Timeout));
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(Ok(0)));
}

#[test]
fn empty_or_unreadable_job_is_not_a_completed_uninstall() {
    let job = unsafe { CreateJobObjectW(null(), null()) };
    assert!(!job.is_null());
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    assert!(wait_for_workers(&job, Duration::ZERO, || {}).is_err());
    let other = event(&format!("{PREFIX}{}-other", process::id()));
    assert!(wait_for_workers(&other, Duration::ZERO, || {}).is_err());
}

#[test]
fn shell_launch_cannot_confirm_removal_even_on_zero_exit() {
    let plan = Plan {
        file: env::current_exe().unwrap(),
        args: "--exact native::tests::child_probe".into(),
    };
    let process = shell_start(null_mut(), &plan).unwrap().unwrap();
    assert!(process.wait(|| panic!("no job to wait on")).is_err());
}

#[test]
fn command_line_preserves_path_and_arguments() {
    let mut plan = Plan {
        file: r"E:\工具 箱\移除.exe".into(),
        args: r#"/remove "A B"  /property="甲&乙""#.into(),
    };
    assert_eq!(
        command_line(&plan),
        wide(r#""E:\工具 箱\移除.exe" /remove "A B"  /property="甲&乙""#)
    );
    plan.args.clear();
    assert_eq!(command_line(&plan), wide(r#""E:\工具 箱\移除.exe""#));
}
