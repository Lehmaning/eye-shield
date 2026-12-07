#![windows_subsystem = "windows"]
//! EyeShieldSvc - Windows 服务：在用户会话中拉起并监管 eyeshield_native.exe 覆盖层。
//! 服务本体跑 Session 0（SYSTEM），通过 WTSQueryUserToken + DuplicateTokenEx +
//! CreateProcessAsUserW 把 GUI 进程创建到活动控制台会话，并用 Job Object 绑定，
//! 服务停止或崩溃时覆盖层进程随 Job Object 一起被内核终止。

use std::ffi::{c_void, OsString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Environment::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::JobObjects::*;
use windows_service::define_windows_service;
use windows_service::service::{ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType};
use windows_service::service_control_handler::{self as sch, ServiceControlHandlerResult, ServiceStatusHandle};
use windows_service::service_dispatcher;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn WTSGetActiveConsoleSessionId() -> u32;
}

const SERVICE_NAME: &str = "EyeShieldSvc";
const OVERLAY_PROC: &str = "eyeshield_native.exe";
static STOP: AtomicBool = AtomicBool::new(false);

/// 覆盖层 exe 路径：取服务程序自身所在目录，拼上覆盖层文件名。
/// 路径跟着部署位置走，不写死用户目录。
fn overlay_exe_path() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe()
        .map_err(|_| Error::from_hresult(HRESULT(0x80070005u32 as i32)))?;
    let dir = exe.parent()
        .ok_or_else(|| Error::from_hresult(HRESULT(0x80070005u32 as i32)))?;
    Ok(dir.join(OVERLAY_PROC))
}

define_windows_service!(ffi_service_main, service_main);

fn main() {
    if std::env::args().any(|a| a == "--console") {
        eprintln!("[svc] console mode");
        service_main(Vec::new());
        return;
    }
    service_dispatcher::start(SERVICE_NAME, ffi_service_main).expect("dispatcher start failed");
}

fn make_status(state: ServiceState) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: ServiceControlAccept::STOP,
        exit_code: ServiceExitCode::NO_ERROR,
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    }
}

fn service_main(_args: Vec<OsString>) {
    let handler = match sch::register(SERVICE_NAME, |control| {
        if control == ServiceControl::Stop {
            STOP.store(true, Ordering::SeqCst);
        }
        ServiceControlHandlerResult::NoError
    }) {
        Ok(h) => h,
        Err(e) => { eprintln!("[svc] register failed: {e:?}"); return; }
    };
    let _ = handler.set_service_status(make_status(ServiceState::Running));
    let overlay_exe = match overlay_exe_path() {
        Ok(p) => p,
        Err(e) => { eprintln!("[svc] overlay path failed: {e:?}"); return; }
    };
    // Job Object：KILL_ON_JOB_CLOSE，覆盖层进程绑定到它。服务退出（含被 SCM 强制杀）时
    // 内核关闭句柄，覆盖层自动被终止。
    let job = match unsafe { create_job() } {
        Ok(j) => j,
        Err(e) => { eprintln!("[svc] create job object failed: {e:?}"); return; }
    };
    while !STOP.load(Ordering::SeqCst) {
        match unsafe { overlay_pids() } {
            Ok(pids) if pids.is_empty() => {
                match unsafe { launch_overlay_in_session(job) } {
                    Ok(pid) => println!("[svc] launched overlay pid={pid}"),
                    Err(e) => eprintln!("[svc] launch failed: {e:?}"),
                }
            }
            Ok(_) => {}
            Err(e) => eprintln!("[svc] enum failed: {e:?}"),
        }
        std::thread::sleep(Duration::from_secs(5));
    }
    // 服务停止：显式杀掉 Job Object 里的覆盖层，再关句柄。
    let _ = unsafe { TerminateJobObject(job, 1) };
    let _ = unsafe { CloseHandle(job) };
    let _ = handler.set_service_status(make_status(ServiceState::Stopped));
    if let Ok(pids) = unsafe { overlay_pids() } {
        for pid in pids { unsafe { terminate_pid(pid); } }
    }
    println!("[svc] stopped");
}

/// 创建并配置 Job Object（KILL_ON_JOB_CLOSE）。
unsafe fn create_job() -> Result<HANDLE> {
    let job = CreateJobObjectW(None, PWSTR::null())?;
    let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
    limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    SetInformationJobObject(job, JobObjectExtendedLimitInformation,
        std::ptr::addr_of!(limit) as *const c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32)?;
    Ok(job)
}

/// 用 Toolhelp 快照枚举 eyeshield_native.exe 的所有 PID。
unsafe fn overlay_pids() -> Result<Vec<u32>> {
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
    if snap == INVALID_HANDLE_VALUE { return Ok(vec![]); }
    let mut entry: PROCESSENTRY32W = std::mem::zeroed();
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut out = Vec::new();
    if Process32FirstW(snap, &mut entry).is_ok() {
        loop {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            let name = name.trim_end_matches('\0').to_ascii_lowercase();
            if name == OVERLAY_PROC { out.push(entry.th32ProcessID); }
            if Process32NextW(snap, &mut entry).is_err() { break; }
        }
    }
    let _ = CloseHandle(snap);
    Ok(out)
}

unsafe fn terminate_pid(pid: u32) {
    if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
        let _ = TerminateProcess(h, 1);
        let _ = CloseHandle(h);
    }
}

fn no_session_err() -> Error {
    Error::from_hresult(HRESULT(0x8007001fu32 as i32)) // 无活动登录会话
}

/// 在活动控制台会话中以用户令牌启动覆盖层 GUI，并把进程绑定到 Job Object。
unsafe fn launch_overlay_in_session(job: HANDLE) -> Result<u32> {
    let session = WTSGetActiveConsoleSessionId();
    if session == 0xFFFF_FFFF { return Err(no_session_err()); }
    let mut token = HANDLE::default();
    WTSQueryUserToken(session, &mut token)?;
    if token.0.is_null() { return Err(no_session_err()); }
    let mut dup = HANDLE::default();
    DuplicateTokenEx(
        token,
        TOKEN_ALL_ACCESS,
        None,
        SecurityImpersonation,
        TokenPrimary,
        &mut dup,
    )?;
    let _ = CloseHandle(token);
    let mut env: *mut c_void = std::ptr::null_mut();
    CreateEnvironmentBlock(&mut env, Some(dup), false)?;
    let mut cmdline: Vec<u16> = overlay_exe_path()?.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let desktop: Vec<u16> = "winsta0\\default".encode_utf16().chain(std::iter::once(0)).collect();
    let mut si: STARTUPINFOW = std::mem::zeroed();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.lpDesktop = PWSTR(desktop.as_ptr() as *mut u16);
    let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
    let flags = PROCESS_CREATION_FLAGS(CREATE_UNICODE_ENVIRONMENT.0 | CREATE_NO_WINDOW.0);
    let r = CreateProcessAsUserW(
        Some(dup),
        None,
        Some(PWSTR(cmdline.as_mut_ptr())),
        None,
        None,
        false,
        flags,
        Some(env),
        None,
        &si,
        &mut pi,
    );
    DestroyEnvironmentBlock(env);
    let _ = CloseHandle(dup);
    r?;
    // 把覆盖层进程绑定到 Job Object：服务退出时内核自动终止它。
    AssignProcessToJobObject(job, pi.hProcess)?;
    let _ = CloseHandle(pi.hProcess);
    let _ = CloseHandle(pi.hThread);
    Ok(pi.dwProcessId)
}