use std::env;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::mem;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use fastfind_core::{
    list_ntfs_drives, scan_mft, wait_usn_deltas_overlapped, IndexEngine, NtfsVolume, UsnDelta,
    VolumeIndex, WinEvent,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_JOURNAL_ENTRY_DELETED, ERROR_PIPE_CONNECTED,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerW,
    SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW, SC_MANAGER_ALL_ACCESS,
    SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL,
    SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_STOP_PENDING,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::shell::{to_wide_null, trim_working_set};

pub const SERVICE_NAME: &str = "RSearchService";
const SERVICE_DISPLAY_NAME: &str = "RSearch NTFS Index Service";
const PIPE_NAME: &str = r"\\.\pipe\RSearchIndexV1";

const OP_SCAN_ALL: u8 = 1;
const OP_WATCH_USN: u8 = 2;

const FRAME_HEARTBEAT: u8 = 0;
const FRAME_ADD_UPDATE: u8 = 1;
const FRAME_REMOVE: u8 = 2;
const FRAME_RENAME: u8 = 3;
const FRAME_RESCAN: u8 = 4;
const FRAME_NEXT_USN: u8 = 5;

static SERVICE_STOP: AtomicBool = AtomicBool::new(false);
static SERVICE_STATUS_HDL: AtomicIsize = AtomicIsize::new(0);

/// Compact buffered USN delta held in memory while the GUI window is hidden in the tray,
/// so background filesystem churn never touches the paged-out MFT index (keeping idle RAM ~1 MB).
enum PendingPipeDelta {
    AddOrUpdate {
        drive: char,
        frn: u64,
        parent_frn: u64,
        is_dir: bool,
        name: String,
    },
    Rename {
        drive: char,
        frn: u64,
        parent_frn: u64,
        is_dir: bool,
        name: String,
    },
    Remove {
        drive: char,
        frn: u64,
    },
    NextUsn {
        drive: char,
        next_usn: i64,
    },
}

const MAX_PENDING_HIDDEN_DELTAS: usize = 2_048;

fn flush_pending_queue(engine: &IndexEngine, pending: &Mutex<Vec<PendingPipeDelta>>) -> bool {
    let drained: Vec<PendingPipeDelta> = {
        let mut q = pending.lock();
        if q.is_empty() {
            return false;
        }
        let mut out = Vec::new();
        mem::swap(&mut *q, &mut out);
        out
    };
    // Group deltas by drive so each volume acquires at most ONE write lock per flush.
    let mut by_drive: Vec<(char, Vec<UsnDelta>, Option<i64>)> = Vec::new();
    for item in drained {
        let drive = match &item {
            PendingPipeDelta::AddOrUpdate { drive, .. }
            | PendingPipeDelta::Rename { drive, .. }
            | PendingPipeDelta::Remove { drive, .. }
            | PendingPipeDelta::NextUsn { drive, .. } => *drive,
        };
        let slot = if let Some(pos) = by_drive.iter().position(|(d, _, _)| *d == drive) {
            &mut by_drive[pos]
        } else {
            by_drive.push((drive, Vec::new(), None));
            by_drive.last_mut().unwrap()
        };
        match item {
            PendingPipeDelta::AddOrUpdate {
                frn,
                parent_frn,
                is_dir,
                name,
                ..
            } => slot.1.push(UsnDelta::AddOrUpdate {
                frn,
                parent_frn,
                name,
                is_dir,
            }),
            PendingPipeDelta::Rename {
                frn,
                parent_frn,
                is_dir,
                name,
                ..
            } => slot.1.push(UsnDelta::Rename {
                frn,
                parent_frn,
                name,
                is_dir,
            }),
            PendingPipeDelta::Remove { frn, .. } => slot.1.push(UsnDelta::Remove { frn }),
            PendingPipeDelta::NextUsn { next_usn, .. } => slot.2 = Some(next_usn),
        }
    }
    for (drive, deltas, last_usn) in by_drive {
        engine.apply_usn_batch(drive, &deltas, last_usn);
    }
    true
}

/// Handle to a background client thread streaming live USN deltas from `RSearchService`.
pub struct PipeWatcherHandle {
    stop: Arc<AtomicBool>,
    engine: Arc<IndexEngine>,
    pending: Arc<Mutex<Vec<PendingPipeDelta>>>,
    handle: Option<JoinHandle<()>>,
}

impl PipeWatcherHandle {
    /// Applies any USN deltas buffered while the GUI was hidden (< 0.5 ms typical).
    pub fn flush_pending(&self) {
        let _ = flush_pending_queue(&self.engine, &self.pending);
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for PipeWatcherHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Live installation/running state of `RSearchService` (queried without Admin rights).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatusKind {
    NotInstalled,
    Stopped,
    Running,
}

/// Queries whether `RSearchService` is installed and running (works as a normal user).
pub fn query_service_status() -> ServiceStatusKind {
    let svc_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opening local SCM with read-only `SC_MANAGER_CONNECT` permission.
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        return ServiceStatusKind::NotInstalled;
    }
    // SAFETY: Opening `RSearchService` with read-only `SERVICE_QUERY_STATUS`.
    let svc = unsafe { OpenServiceW(scm, svc_name.as_ptr(), SERVICE_QUERY_STATUS) };
    if svc.is_null() {
        // SAFETY: Closing SCM handle.
        unsafe {
            CloseServiceHandle(scm);
        }
        return ServiceStatusKind::NotInstalled;
    }
    // SAFETY: `SERVICE_STATUS` is a POD C struct; querying status and closing both handles.
    let state = unsafe {
        let mut st: SERVICE_STATUS = mem::zeroed();
        let ok = QueryServiceStatus(svc, &mut st) != 0;
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        if ok && (st.dwCurrentState == SERVICE_RUNNING || st.dwCurrentState == SERVICE_START_PENDING)
        {
            ServiceStatusKind::Running
        } else {
            ServiceStatusKind::Stopped
        }
    };
    state
}

/// Checks if the binary was launched with `--service`, `--install-service`, `--start-service`,
/// `--stop-service`, or `--uninstall-service`.
/// Returns `true` if a service command ran and `main()` should exit immediately.
pub fn handle_cli_service_args() -> bool {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--service") {
        run_windows_service();
        return true;
    }
    if args.iter().any(|a| a == "--install-service") {
        let _ = install_and_start_service();
        return true;
    }
    if args.iter().any(|a| a == "--start-service") {
        let _ = start_existing_service();
        return true;
    }
    if args.iter().any(|a| a == "--stop-service") {
        let _ = stop_existing_service();
        return true;
    }
    if args.iter().any(|a| a == "--uninstall-service") {
        let _ = stop_and_uninstall_service();
        return true;
    }
    if args.iter().any(|a| a == "--restart-service") {
        let _ = restart_existing_service();
        return true;
    }
    false
}

/// Launches `RSearch.exe <flag>` with a single UAC prompt (`runas`) to manage `RSearchService`.
pub fn launch_elevated_service_action(flag: &str) -> bool {
    let Ok(exe) = env::current_exe() else {
        return false;
    };
    let verb = to_wide_null("runas");
    let exe_w = to_wide_null(&exe.to_string_lossy());
    let params = to_wide_null(flag);
    // SAFETY: `verb`, `exe_w`, and `params` are valid null-terminated UTF-16 strings.
    let res = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            exe_w.as_ptr(),
            params.as_ptr(),
            ptr::null(),
            SW_HIDE,
        )
    };
    (res as isize) > 32
}

/// Launches `RSearch.exe --install-service` with a single UAC prompt (`runas`).
pub fn launch_elevated_service_install() -> bool {
    launch_elevated_service_action("--install-service")
}

/// Connects to `RSearchService` over the Named Pipe and streams a full NTFS MFT snapshot into `engine`.
pub fn pipe_scan_all(engine: &IndexEngine) -> io::Result<Vec<char>> {
    let mut pipe = OpenOptions::new().read(true).write(true).open(PIPE_NAME)?;
    pipe.write_all(&[OP_SCAN_ALL])?;
    pipe.flush()?;
    let mut reader = BufReader::with_capacity(64 * 1024, pipe);
    engine.read_snapshot(&mut reader)
}

/// Connects to `RSearchService` over the Named Pipe and streams live USN Journal deltas into `engine`.
///
/// While `gui_visible` is `false` (hidden in tray), incoming deltas are buffered in a tiny bounded
/// queue instead of touching the paged-out MFT index, keeping idle Working Set at ~1 MB.
pub fn pipe_spawn_watcher<F>(
    volumes: Vec<(char, u64, i64)>,
    engine: Arc<IndexEngine>,
    gui_visible: Arc<AtomicBool>,
    on_rescan_needed: F,
) -> io::Result<PipeWatcherHandle>
where
    F: Fn() + Send + 'static,
{
    let mut pipe = OpenOptions::new().read(true).write(true).open(PIPE_NAME)?;
    let count = volumes.len().min(32) as u8;
    let mut req = Vec::with_capacity(2 + count as usize * 17);
    req.push(OP_WATCH_USN);
    req.push(count);
    for &(drive, jid, nusn) in volumes.iter().take(count as usize) {
        req.push(drive as u8);
        req.extend_from_slice(&jid.to_le_bytes());
        req.extend_from_slice(&nusn.to_le_bytes());
    }
    pipe.write_all(&req)?;
    pipe.flush()?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    let pending: Arc<Mutex<Vec<PendingPipeDelta>>> = Arc::new(Mutex::new(Vec::new()));
    let pending_clone = Arc::clone(&pending);
    let engine_clone = Arc::clone(&engine);

    let handle = thread::Builder::new()
        .name("rsearch-pipe-watcher".to_owned())
        .spawn(move || {
            let mut r = BufReader::with_capacity(4 * 1024, pipe);
            let mut hdr = [0u8; 2];
            let mut name_buf: Vec<u8> = Vec::with_capacity(256);
            let mut idle_trim_needed = false;

            while !stop_clone.load(Ordering::Relaxed) {
                if r.read_exact(&mut hdr).is_err() {
                    break;
                }
                let tag = hdr[0];
                let drive = hdr[1] as char;
                let visible = gui_visible.load(Ordering::Relaxed);

                match tag {
                    FRAME_HEARTBEAT => {
                        if !visible && idle_trim_needed {
                            idle_trim_needed = false;
                            trim_working_set();
                        }
                    }
                    FRAME_ADD_UPDATE | FRAME_RENAME => {
                        let mut fixed = [0u8; 19]; // frn(8) + parent(8) + is_dir(1) + name_len(2)
                        if r.read_exact(&mut fixed).is_err() {
                            break;
                        }
                        let frn = u64::from_le_bytes(fixed[0..8].try_into().unwrap());
                        let parent_frn = u64::from_le_bytes(fixed[8..16].try_into().unwrap());
                        let is_dir = fixed[16] != 0;
                        let name_len =
                            u16::from_le_bytes(fixed[17..19].try_into().unwrap()) as usize;
                        name_buf.resize(name_len, 0);
                        if r.read_exact(&mut name_buf).is_err() {
                            break;
                        }
                        let name = String::from_utf8_lossy(&name_buf);
                        if visible {
                            let _ = flush_pending_queue(&engine_clone, &pending_clone);
                            if tag == FRAME_RENAME {
                                match engine_clone
                                    .rename_by_frn(drive, frn, parent_frn, &name, Some(is_dir))
                                {
                                    Ok(true) => {}
                                    _ => {
                                        let _ = engine_clone.add_or_update(
                                            drive, frn, parent_frn, &name, is_dir,
                                        );
                                    }
                                }
                            } else {
                                let _ = engine_clone
                                    .add_or_update(drive, frn, parent_frn, &name, is_dir);
                            }
                        } else {
                            let overflow = {
                                let mut q = pending_clone.lock();
                                let delta = if tag == FRAME_RENAME {
                                    PendingPipeDelta::Rename {
                                        drive,
                                        frn,
                                        parent_frn,
                                        is_dir,
                                        name: name.into_owned(),
                                    }
                                } else {
                                    PendingPipeDelta::AddOrUpdate {
                                        drive,
                                        frn,
                                        parent_frn,
                                        is_dir,
                                        name: name.into_owned(),
                                    }
                                };
                                q.push(delta);
                                q.len() >= MAX_PENDING_HIDDEN_DELTAS
                            };
                            if overflow {
                                let _ = flush_pending_queue(&engine_clone, &pending_clone);
                                trim_working_set();
                                idle_trim_needed = false;
                            } else {
                                idle_trim_needed = true;
                            }
                        }
                    }
                    FRAME_REMOVE => {
                        let mut frn_buf = [0u8; 8];
                        if r.read_exact(&mut frn_buf).is_err() {
                            break;
                        }
                        let frn = u64::from_le_bytes(frn_buf);
                        if visible {
                            let _ = flush_pending_queue(&engine_clone, &pending_clone);
                            engine_clone.remove_by_frn(drive, frn);
                        } else {
                            let overflow = {
                                let mut q = pending_clone.lock();
                                q.push(PendingPipeDelta::Remove { drive, frn });
                                q.len() >= MAX_PENDING_HIDDEN_DELTAS
                            };
                            if overflow {
                                let _ = flush_pending_queue(&engine_clone, &pending_clone);
                                trim_working_set();
                                idle_trim_needed = false;
                            } else {
                                idle_trim_needed = true;
                            }
                        }
                    }
                    FRAME_NEXT_USN => {
                        let mut usn_buf = [0u8; 8];
                        if r.read_exact(&mut usn_buf).is_err() {
                            break;
                        }
                        let nusn = i64::from_le_bytes(usn_buf);
                        if visible {
                            let _ = flush_pending_queue(&engine_clone, &pending_clone);
                            engine_clone.update_next_usn(drive, nusn);
                        } else {
                            let mut q = pending_clone.lock();
                            if let Some(PendingPipeDelta::NextUsn {
                                drive: prev_d,
                                next_usn,
                            }) = q.last_mut()
                            {
                                if *prev_d == drive {
                                    *next_usn = nusn;
                                    continue;
                                }
                            }
                            q.push(PendingPipeDelta::NextUsn {
                                drive,
                                next_usn: nusn,
                            });
                        }
                    }
                    FRAME_RESCAN => {
                        on_rescan_needed();
                        break;
                    }
                    _ => break,
                }
            }
        })
        .map_err(io::Error::other)?;

    Ok(PipeWatcherHandle {
        stop,
        engine,
        pending,
        handle: Some(handle),
    })
}

// ---------------------------------------------------------------------------
// Windows Service Control Manager (SCM) installation & runtime
// ---------------------------------------------------------------------------

fn install_and_start_service() -> Result<(), u32> {
    let exe = env::current_exe().map_err(|_| 1u32)?;
    let bin_cmd = format!("\"{}\" --service", exe.display());
    let svc_name = to_wide_null(SERVICE_NAME);
    let disp_name = to_wide_null(SERVICE_DISPLAY_NAME);
    let bin_w = to_wide_null(&bin_cmd);

    // SAFETY: Opening local SCM with full access (requires Administrator via UAC `--install-service`).
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        // SAFETY: Reading last Win32 error code.
        return Err(unsafe { GetLastError() });
    }

    // SAFETY: Try opening existing service first; if present, update its binary path, else create it.
    let svc = unsafe {
        let existing = OpenServiceW(scm, svc_name.as_ptr(), SERVICE_ALL_ACCESS);
        if !existing.is_null() {
            ChangeServiceConfigW(
                existing,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                disp_name.as_ptr(),
            );
            existing
        } else {
            CreateServiceW(
                scm,
                svc_name.as_ptr(),
                disp_name.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            )
        }
    };

    if svc.is_null() {
        // SAFETY: Reading error and closing SCM handle.
        let err = unsafe {
            let e = GetLastError();
            CloseServiceHandle(scm);
            e
        };
        return Err(err);
    }

    // SAFETY: Starting the service (succeeds or returns `ERROR_SERVICE_ALREADY_RUNNING`) and waiting briefly.
    unsafe {
        let _ = StartServiceW(svc, 0, ptr::null());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut status: SERVICE_STATUS = mem::zeroed();
        while Instant::now() < deadline {
            if QueryServiceStatus(svc, &mut status) != 0 && status.dwCurrentState == SERVICE_RUNNING
            {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
    }
    Ok(())
}

fn start_existing_service() -> Result<(), u32> {
    let svc_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opening local SCM to start `RSearchService`.
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        // SAFETY: Reading last error.
        return Err(unsafe { GetLastError() });
    }
    // SAFETY: Opening and starting `RSearchService`.
    unsafe {
        let svc = OpenServiceW(scm, svc_name.as_ptr(), SERVICE_ALL_ACCESS);
        if !svc.is_null() {
            let _ = StartServiceW(svc, 0, ptr::null());
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
    }
    Ok(())
}

fn stop_existing_service() -> Result<(), u32> {
    let svc_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opening local SCM to stop `RSearchService`.
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        // SAFETY: Reading last error.
        return Err(unsafe { GetLastError() });
    }
    // SAFETY: Opening and sending `SERVICE_CONTROL_STOP` to `RSearchService`.
    unsafe {
        let svc = OpenServiceW(scm, svc_name.as_ptr(), SERVICE_ALL_ACCESS);
        if !svc.is_null() {
            let mut status: SERVICE_STATUS = mem::zeroed();
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
    }
    Ok(())
}

fn restart_existing_service() -> Result<(), u32> {
    let _ = stop_existing_service();
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if query_service_status() != ServiceStatusKind::Running {
            break;
        }
        thread::sleep(Duration::from_millis(120));
    }
    start_existing_service()
}

fn stop_and_uninstall_service() -> Result<(), u32> {
    let svc_name = to_wide_null(SERVICE_NAME);
    // SAFETY: Opening local SCM to stop and delete `RSearchService`.
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        // SAFETY: Reading last error.
        return Err(unsafe { GetLastError() });
    }
    // SAFETY: Opening, stopping, and deleting `RSearchService` if installed.
    unsafe {
        let svc = OpenServiceW(scm, svc_name.as_ptr(), SERVICE_ALL_ACCESS);
        if !svc.is_null() {
            let mut status: SERVICE_STATUS = mem::zeroed();
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
            thread::sleep(Duration::from_millis(300));
            let _ = DeleteService(svc);
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
    }
    Ok(())
}

fn run_windows_service() {
    let mut name_w = to_wide_null(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name_w.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: Null-terminated `SERVICE_TABLE_ENTRYW` table for Windows SCM.
    unsafe {
        StartServiceCtrlDispatcherW(table.as_ptr());
    }
}

fn set_svc_status(state: u32, controls: u32) {
    let h = SERVICE_STATUS_HDL.load(Ordering::SeqCst) as SERVICE_STATUS_HANDLE;
    if h.is_null() {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    // SAFETY: Updating service status with valid SCM status handle `h`.
    unsafe {
        SetServiceStatus(h, &status);
    }
}

unsafe extern "system" fn service_ctrl_handler(control: u32) {
    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        set_svc_status(SERVICE_STOP_PENDING, 0);
        SERVICE_STOP.store(true, Ordering::SeqCst);
        // Wake up blocking `ConnectNamedPipe` immediately.
        let _ = OpenOptions::new().read(true).write(true).open(PIPE_NAME);
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let name_w = to_wide_null(SERVICE_NAME);
    // SAFETY: Registering SCM control handler for `RSearchService`.
    let h = unsafe { RegisterServiceCtrlHandlerW(name_w.as_ptr(), Some(service_ctrl_handler)) };
    if h.is_null() {
        return;
    }
    SERVICE_STATUS_HDL.store(h as isize, Ordering::SeqCst);
    set_svc_status(SERVICE_START_PENDING, 0);
    set_svc_status(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
    );

    run_pipe_server_loop();

    set_svc_status(SERVICE_STOPPED, 0);
}

fn create_authenticated_pipe(first_instance: bool) -> HANDLE {
    // Grant Authenticated Users strictly read/write (`GRGW`), while Admins & LocalSystem retain full access.
    let sddl = to_wide_null("D:(A;;GRGW;;;AU)(A;;GA;;;BA)(A;;GA;;;SY)");
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: Converting well-formed SDDL string into a heap-allocated security descriptor.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return INVALID_HANDLE_VALUE;
    }

    let sa = SECURITY_ATTRIBUTES {
        nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let pipe_w = to_wide_null(PIPE_NAME);
    let open_mode = if first_instance {
        PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        PIPE_ACCESS_DUPLEX
    };
    // SAFETY: Creating named pipe with valid `SECURITY_ATTRIBUTES`; `sd` is freed immediately after.
    let h = unsafe {
        let handle = CreateNamedPipeW(
            pipe_w.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            16 * 1024,
            0,
            &sa,
        );
        LocalFree(sd);
        handle
    };
    h
}

fn run_pipe_server_loop() {
    let _ = SERVICE_NO_CHANGE;
    trim_working_set();
    let mut is_first = true;
    while !SERVICE_STOP.load(Ordering::SeqCst) {
        let h = create_authenticated_pipe(is_first);
        if h == INVALID_HANDLE_VALUE {
            is_first = false;
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        is_first = false;
        // SAFETY: `h` is a valid named pipe handle created above.
        let connected = unsafe {
            let ok = ConnectNamedPipe(h, ptr::null_mut());
            ok != 0 || GetLastError() == ERROR_PIPE_CONNECTED
        };
        if !connected || SERVICE_STOP.load(Ordering::SeqCst) {
            // SAFETY: Closing unconnected pipe handle.
            unsafe {
                CloseHandle(h);
            }
            continue;
        }

        let raw_usize = h as usize;
        let _ = thread::Builder::new()
            .name("rsearch-pipe-client".to_owned())
            .spawn(move || {
                // SAFETY: Ownership of `h` transfers exclusively into `File`, which closes it on drop.
                let file = unsafe { File::from_raw_handle(raw_usize as RawHandle) };
                handle_pipe_client(file);
                trim_working_set();
            });
    }
}

fn handle_pipe_client(mut pipe: File) {
    let mut op = [0u8; 1];
    if pipe.read_exact(&mut op).is_err() {
        return;
    }
    match op[0] {
        OP_SCAN_ALL => {
            let engine = IndexEngine::new();
            if let Ok(drives) = list_ntfs_drives() {
                let scanned: Vec<VolumeIndex> = thread::scope(|scope| {
                    let handles: Vec<_> = drives
                        .into_iter()
                        .map(|d| {
                            scope.spawn(move || {
                                let vol = NtfsVolume::open(d).ok()?;
                                let scan = scan_mft(&vol).ok()?;
                                Some(VolumeIndex::from_scan_result(d, scan))
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .filter_map(|h| h.join().ok().flatten())
                        .collect()
                });
                for vi in scanned {
                    engine.replace_volume(vi);
                }
            }
            let mut w = BufWriter::with_capacity(64 * 1024, pipe);
            let _ = engine.write_snapshot(&mut w);
            drop(w);
            drop(engine);
            trim_working_set();
        }
        OP_WATCH_USN => {
            let mut cnt = [0u8; 1];
            if pipe.read_exact(&mut cnt).is_err() {
                return;
            }
            let count = (cnt[0] as usize).min(32);
            let mut tracked: Vec<(NtfsVolume, u64, i64)> = Vec::with_capacity(count);
            for _ in 0..count {
                let mut entry = [0u8; 17];
                if pipe.read_exact(&mut entry).is_err() {
                    return;
                }
                let drive = (entry[0] as char).to_ascii_uppercase();
                let jid = u64::from_le_bytes(entry[1..9].try_into().unwrap());
                let nusn = i64::from_le_bytes(entry[9..17].try_into().unwrap());
                if let Ok(vol) = NtfsVolume::open_overlapped(drive) {
                    tracked.push((vol, jid, nusn));
                }
            }

            let Some(client_stop_event) = WinEvent::new_manual_reset() else {
                return;
            };
            let client_stop = Arc::new(AtomicBool::new(false));
            let stop_ev = Arc::new(client_stop_event);
            let writer = Arc::new(Mutex::new(BufWriter::with_capacity(4 * 1024, pipe)));
            trim_working_set();

            // Event-driven OVERLAPPED USN watcher per volume: sleeps in kernel with 0% idle CPU,
            // wakes in < 1 ms on NTFS changes, and sends a lightweight 30 s heartbeat for disconnect detection.
            thread::scope(|scope| {
                // Service-stop forwarder so SCM shutdown cancels all overlapped waits promptly.
                let cs_fwd = Arc::clone(&client_stop);
                let ev_fwd = Arc::clone(&stop_ev);
                let w_hb = Arc::clone(&writer);
                scope.spawn(move || {
                    let mut last_hb = Instant::now();
                    let mut last_trim = Instant::now();
                    while !cs_fwd.load(Ordering::Relaxed) {
                        if SERVICE_STOP.load(Ordering::SeqCst) {
                            cs_fwd.store(true, Ordering::Relaxed);
                            ev_fwd.signal();
                            break;
                        }
                        if last_hb.elapsed() >= Duration::from_secs(30) {
                            let mut g = w_hb.lock();
                            if g.write_all(&[FRAME_HEARTBEAT, 0]).is_err() || g.flush().is_err() {
                                cs_fwd.store(true, Ordering::Relaxed);
                                ev_fwd.signal();
                                break;
                            }
                            last_hb = Instant::now();
                        }
                        if last_trim.elapsed() >= Duration::from_secs(60) {
                            trim_working_set();
                            last_trim = Instant::now();
                        }
                        thread::sleep(Duration::from_millis(500));
                    }
                });

                for (vol, jid, mut nusn) in tracked {
                    let cs = Arc::clone(&client_stop);
                    let ev = Arc::clone(&stop_ev);
                    let w_shared = Arc::clone(&writer);
                    scope.spawn(move || {
                        let Some(io_ev) = WinEvent::new_manual_reset() else {
                            return;
                        };
                        let drive_b = vol.drive_letter() as u8;
                        let mut aligned_buf = vec![0u64; (32 * 1024) / mem::size_of::<u64>()];
                        let mut utf16_scratch = Vec::with_capacity(128);
                        let mut deltas = Vec::with_capacity(64);

                        while !cs.load(Ordering::Relaxed) && !SERVICE_STOP.load(Ordering::SeqCst) {
                            match wait_usn_deltas_overlapped(
                                &vol,
                                jid,
                                &mut nusn,
                                &mut aligned_buf,
                                &io_ev,
                                &ev,
                                30_000,
                                &mut utf16_scratch,
                                &mut deltas,
                            ) {
                                Ok(true) => {
                                    let mut w = w_shared.lock();
                                    for d in deltas.drain(..) {
                                        let res = match d {
                                            UsnDelta::AddOrUpdate {
                                                frn,
                                                parent_frn,
                                                name,
                                                is_dir,
                                            } => write_name_frame(
                                                &mut *w,
                                                FRAME_ADD_UPDATE,
                                                drive_b,
                                                frn,
                                                parent_frn,
                                                is_dir,
                                                &name,
                                            ),
                                            UsnDelta::Rename {
                                                frn,
                                                parent_frn,
                                                name,
                                                is_dir,
                                            } => write_name_frame(
                                                &mut *w,
                                                FRAME_RENAME,
                                                drive_b,
                                                frn,
                                                parent_frn,
                                                is_dir,
                                                &name,
                                            ),
                                            UsnDelta::Remove { frn } => {
                                                let mut buf = [0u8; 10];
                                                buf[0] = FRAME_REMOVE;
                                                buf[1] = drive_b;
                                                buf[2..10].copy_from_slice(&frn.to_le_bytes());
                                                w.write_all(&buf)
                                            }
                                        };
                                        if res.is_err() {
                                            cs.store(true, Ordering::Relaxed);
                                            ev.signal();
                                            return;
                                        }
                                    }
                                    let mut buf = [0u8; 10];
                                    buf[0] = FRAME_NEXT_USN;
                                    buf[1] = drive_b;
                                    buf[2..10].copy_from_slice(&nusn.to_le_bytes());
                                    if w.write_all(&buf).is_err() || w.flush().is_err() {
                                        cs.store(true, Ordering::Relaxed);
                                        ev.signal();
                                        return;
                                    }
                                    drop(w);
                                    thread::sleep(Duration::from_millis(25));
                                }
                                Ok(false) => {}
                                Err(code) if code == ERROR_JOURNAL_ENTRY_DELETED => {
                                    let mut w = w_shared.lock();
                                    let _ = w.write_all(&[FRAME_RESCAN, drive_b]);
                                    let _ = w.flush();
                                    cs.store(true, Ordering::Relaxed);
                                    ev.signal();
                                    return;
                                }
                                Err(_) => {
                                    thread::sleep(Duration::from_secs(1));
                                }
                            }
                        }
                    });
                }
            });
        }
        _ => {}
    }
}

fn write_name_frame<W: Write>(
    w: &mut W,
    tag: u8,
    drive: u8,
    frn: u64,
    parent_frn: u64,
    is_dir: bool,
    name: &str,
) -> io::Result<()> {
    let bytes = name.as_bytes();
    let len = bytes.len().min(u16::MAX as usize) as u16;
    let mut hdr = [0u8; 21];
    hdr[0] = tag;
    hdr[1] = drive;
    hdr[2..10].copy_from_slice(&frn.to_le_bytes());
    hdr[10..18].copy_from_slice(&parent_frn.to_le_bytes());
    hdr[18] = u8::from(is_dir);
    hdr[19..21].copy_from_slice(&len.to_le_bytes());
    w.write_all(&hdr)?;
    w.write_all(&bytes[..len as usize])
}
