use std::collections::{HashMap, VecDeque};
use std::mem::size_of;

use windows::Win32::Foundation::FILETIME;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::{MemorySnapshot, ProcessMemory};

/// Closes a handle when dropped.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: we own this handle and close it exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Entry {
    parent: u32,
    name: String,
}

fn list_processes() -> Result<HashMap<u32, Entry>, String> {
    // SAFETY: plain Win32 call; the returned handle is closed by `OwnedHandle`.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| format!("CreateToolhelp32Snapshot: {e}"))?;
    let snapshot = OwnedHandle(snapshot);

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut processes = HashMap::new();
    // SAFETY: `entry` is a properly sized PROCESSENTRY32W with dwSize set.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) }.is_ok();
    while more {
        let len = entry
            .szExeFile
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(entry.szExeFile.len());
        processes.insert(
            entry.th32ProcessID,
            Entry {
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..len]),
            },
        );
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) }.is_ok();
    }
    Ok(processes)
}

/// Private bytes, working set and processor time (ms) of one process.
fn process_memory(pid: u32) -> Option<(u64, u64, u64)> {
    // SAFETY: plain Win32 call; the handle is closed by `OwnedHandle`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let handle = OwnedHandle(handle);
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    // SAFETY: PROCESS_MEMORY_COUNTERS_EX starts with the PROCESS_MEMORY_COUNTERS fields,
    // and `cb` tells the API how large the buffer really is.
    unsafe {
        GetProcessMemoryInfo(
            handle.0,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    }
    .ok()?;
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: four valid FILETIME out-parameters and a live process handle.
    let cpu_ms =
        unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) }
            .map(|()| {
                let ticks =
                    |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
                (ticks(kernel) + ticks(user)) / 10_000
            })
            .unwrap_or(0);
    Some((
        counters.PrivateUsage as u64,
        counters.WorkingSetSize as u64,
        cpu_ms,
    ))
}

fn system_commit_bytes() -> Result<u64, String> {
    let mut info = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a properly sized PERFORMANCE_INFORMATION.
    unsafe { GetPerformanceInfo(&mut info, size_of::<PERFORMANCE_INFORMATION>() as u32) }
        .map_err(|e| format!("GetPerformanceInfo: {e}"))?;
    Ok(info.CommitTotal as u64 * info.PageSize as u64)
}

pub(crate) fn snapshot_process_tree() -> Result<MemorySnapshot, String> {
    let all = list_processes()?;
    let root = std::process::id();

    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, entry) in &all {
        // A pid can be its own "parent" (System Idle); skip that loop.
        if *pid != entry.parent {
            children.entry(entry.parent).or_default().push(*pid);
        }
    }

    let mut processes = Vec::new();
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        let Some(entry) = all.get(&pid) else { continue };
        if let Some((private_bytes, working_set_bytes, cpu_ms)) = process_memory(pid) {
            processes.push(ProcessMemory {
                pid,
                parent_pid: entry.parent,
                name: entry.name.clone(),
                private_bytes,
                working_set_bytes,
                cpu_ms,
            });
        }
        if let Some(kids) = children.get(&pid) {
            queue.extend(kids.iter().copied());
        }
    }

    Ok(MemorySnapshot {
        total_private_bytes: processes.iter().map(|p| p.private_bytes).sum(),
        total_working_set_bytes: processes.iter().map(|p| p.working_set_bytes).sum(),
        total_cpu_ms: processes.iter().map(|p| p.cpu_ms).sum(),
        processes,
        system_commit_bytes: system_commit_bytes()?,
    })
}

pub(crate) fn memory_load_percent() -> Option<u32> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a valid MEMORYSTATUSEX with `dwLength` set, as the call requires.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(status.dwMemoryLoad)
}

pub(crate) fn memory_status() -> Option<crate::MemoryStatus> {
    use windows::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject,
    };
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    /// JOBOBJECT_MEMORY_USAGE_INFORMATION (Windows 10 1607 and later), which the
    /// windows crate doesn't define.
    #[repr(C)]
    #[derive(Default)]
    struct MemoryUsage {
        job_memory: u64,
        peak_job_memory_used: u64,
    }
    const JOB_OBJECT_MEMORY_USAGE_INFORMATION: JOBOBJECTINFOCLASS = JOBOBJECTINFOCLASS(28);

    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a valid MEMORYSTATUSEX with `dwLength` set, as the call requires.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    let mut out = crate::MemoryStatus {
        total_bytes: status.ullTotalPhys,
        load_percent: status.dwMemoryLoad,
        ..Default::default()
    };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: a null job handle asks about our own job; the buffer is the size we pass.
    let in_job = unsafe {
        QueryInformationJobObject(
            None,
            JobObjectExtendedLimitInformation,
            &mut limits as *mut _ as *mut core::ffi::c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            None,
        )
    }
    .is_ok();
    let capped = limits.BasicLimitInformation.LimitFlags.0 & JOB_OBJECT_LIMIT_JOB_MEMORY.0 != 0;
    if !in_job || !capped || limits.JobMemoryLimit == 0 {
        return Some(out);
    }
    out.cap_bytes = Some(limits.JobMemoryLimit as u64);
    let mut usage = MemoryUsage::default();
    // SAFETY: as above.
    if unsafe {
        QueryInformationJobObject(
            None,
            JOB_OBJECT_MEMORY_USAGE_INFORMATION,
            &mut usage as *mut _ as *mut core::ffi::c_void,
            size_of::<MemoryUsage>() as u32,
            None,
        )
    }
    .is_ok()
    {
        out.capped_used_bytes = Some(usage.job_memory);
    }
    let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: as above.
    if unsafe {
        QueryInformationJobObject(
            None,
            JobObjectBasicAccountingInformation,
            &mut accounting as *mut _ as *mut core::ffi::c_void,
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            None,
        )
    }
    .is_ok()
    {
        out.capped_processes = Some(accounting.ActiveProcesses);
    }
    Some(out)
}

pub(crate) fn cap_memory(bytes: u64) -> Result<(), String> {
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::core::PCWSTR;

    // SAFETY: plain Win32 calls; the job handle is kept open for the life of the process
    // on purpose (the cap must outlive every process in it).
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| e.to_string())?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.JobMemoryLimit = usize::try_from(bytes).map_err(|e| e.to_string())?;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const core::ffi::c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(|e| e.to_string())?;
        AssignProcessToJobObject(job, GetCurrentProcess()).map_err(|e| e.to_string())
    }
}

pub(crate) fn end_process(pid: u32) -> bool {
    use windows::Win32::System::Threading::{PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: plain Win32 calls; the handle is closed when `handle` drops.
    unsafe {
        let Ok(raw) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
            return false;
        };
        let handle = OwnedHandle(raw);
        TerminateProcess(handle.0, 1).is_ok()
    }
}

pub(crate) fn release_free_memory() {
    use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapCompact};
    // SAFETY: plain Win32 calls on our own process heap, which lives as long as the process.
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            HeapCompact(heap, HEAP_FLAGS(0));
        }
    }
}

pub(crate) fn clipboard_sequence() -> Option<u32> {
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
    // SAFETY: plain Win32 call with no arguments.
    let sequence = unsafe { GetClipboardSequenceNumber() };
    (sequence != 0).then_some(sequence)
}

pub(crate) fn clear_clipboard() -> bool {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
    // SAFETY: open with no owner window, empty, close; each call checks its own result.
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let emptied = EmptyClipboard().is_ok();
        let _ = CloseClipboard();
        emptied
    }
}

pub(crate) fn hide_from_capture(window: isize, hide: bool) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WDA_NONE,
    };
    let hwnd = HWND(window as *mut core::ffi::c_void);
    // SAFETY: `window` is a live top-level window of this process.
    unsafe {
        if !hide {
            return SetWindowDisplayAffinity(hwnd, WDA_NONE).is_ok();
        }
        // Windows 10 2004 and later leave the window out entirely; older versions can
        // only black it out.
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok()
            || SetWindowDisplayAffinity(hwnd, WDA_MONITOR).is_ok()
    }
}

pub(crate) fn merge_title_bar(window: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::SetWindowSubclass;
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    let hwnd = HWND(window as *mut core::ffi::c_void);
    // SAFETY: `window` is a live top-level window of this process, and the subclass
    // procedure only adjusts the sizes Windows passes it.
    unsafe {
        if !SetWindowSubclass(hwnd, Some(title_bar_proc), 0x0A1DE, 0).as_bool() {
            return false;
        }
        // Make Windows measure the frame again, without the title bar.
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// Keeps the side and bottom resize edges Windows works out, but starts the window's
/// inside at its very top, where the title bar was. A maximized window overhangs the
/// screen by its frame, so its inside starts that much lower.
unsafe extern "system" fn title_bar_proc(
    hwnd: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows::Win32::UI::Shell::DefSubclassProc;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsZoomed, NCCALCSIZE_PARAMS, SM_CXPADDEDBORDER, SM_CYFRAME, WM_NCCALCSIZE,
    };
    // SAFETY: Windows calls this with the window's own messages; for WM_NCCALCSIZE with
    // wparam set, lparam points to an NCCALCSIZE_PARAMS for the length of the call.
    unsafe {
        if message != WM_NCCALCSIZE || wparam.0 == 0 {
            return DefSubclassProc(hwnd, message, wparam, lparam);
        }
        let params = lparam.0 as *mut NCCALCSIZE_PARAMS;
        let top = (*params).rgrc[0].top;
        let result = DefSubclassProc(hwnd, message, wparam, lparam);
        (*params).rgrc[0].top = top;
        if IsZoomed(hwnd).as_bool() {
            let dpi = GetDpiForWindow(hwnd);
            (*params).rgrc[0].top += GetSystemMetricsForDpi(SM_CYFRAME, dpi)
                + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        }
        result
    }
}

pub(crate) fn verify_user(
    window: isize,
    message: &str,
    done: Box<dyn FnOnce(crate::Verification) + Send>,
) {
    use crate::Verification;
    use windows::Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::core::HSTRING;
    use windows_future::IAsyncOperation;

    let start = || -> windows::core::Result<IAsyncOperation<UserConsentVerificationResult>> {
        let interop = windows::core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
        // SAFETY: `window` is a live top-level window of this process; the prompt is
        // shown over it.
        unsafe {
            interop.RequestVerificationForWindowAsync(
                HWND(window as *mut core::ffi::c_void),
                &HSTRING::from(message),
            )
        }
    };
    let operation = match start() {
        Ok(operation) => operation,
        Err(error) => {
            log::warn!("Windows Hello: {error}");
            done(Verification::NotSetUp);
            return;
        }
    };
    let done = std::sync::Mutex::new(Some(done));
    let answer = move |verification| {
        if let Some(done) = done.lock().ok().and_then(|mut done| done.take()) {
            done(verification);
        }
    };
    let result = operation.when(move |result| {
        let verification = match result {
            Ok(UserConsentVerificationResult::Verified) => Verification::Verified,
            Ok(
                UserConsentVerificationResult::DeviceNotPresent
                | UserConsentVerificationResult::NotConfiguredForUser
                | UserConsentVerificationResult::DisabledByPolicy,
            ) => Verification::NotSetUp,
            Ok(other) => {
                log::info!("Windows Hello answered {}", other.0);
                Verification::NotConfirmed
            }
            Err(error) => {
                log::warn!("Windows Hello: {error}");
                Verification::NotConfirmed
            }
        };
        answer(verification);
    });
    if let Err(error) = result {
        log::warn!("Windows Hello: {error}");
    }
}

/// Seals (`seal`) or unseals data with DPAPI for the current user.
pub(crate) fn dpapi(data: &[u8], seal: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).ok()?,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` points at `data`, which outlives the call; DPAPI allocates `output`
    // with LocalAlloc, and it is copied out and freed below.
    unsafe {
        let result = if seal {
            CryptProtectData(
                &input,
                windows::core::w!("Oxide"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if let Err(error) = result {
            log::warn!("DPAPI: {error}");
            return None;
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Some(bytes)
    }
}

pub(crate) fn capture_hidden(window: isize) -> Option<bool> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowDisplayAffinity;
    let mut affinity = 0u32;
    // SAFETY: `window` is a live window of this process; `affinity` is a valid out-pointer.
    unsafe { GetWindowDisplayAffinity(HWND(window as *mut core::ffi::c_void), &mut affinity) }
        .ok()?;
    Some(affinity != 0)
}

pub(crate) fn process_alive(pid: u32) -> bool {
    use windows::Win32::System::Threading::GetExitCodeProcess;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: plain Win32 calls; the handle is closed by `OwnedHandle`.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let handle = OwnedHandle(handle);
        let mut code = 0u32;
        GetExitCodeProcess(handle.0, &mut code).is_ok() && code == STILL_ACTIVE
    }
}

pub(crate) fn show_error(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (title, text) = (wide(title), wide(text));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// See [`crate::grab_screen`].
pub(crate) fn grab_screen(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    step: u32,
) -> Option<crate::ScreenGrab> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SRCCOPY, SelectObject,
    };
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return None;
    }
    let (w, h) = (width as i32, height as i32);
    // SAFETY: plain GDI calls on handles made and freed here; the DIB's bits are read
    // only while the bitmap lives, within the size it was made with.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let grab = match CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bits.is_null() => {
                let old = SelectObject(memory, bitmap.into());
                let copied = BitBlt(memory, 0, 0, w, h, Some(screen), x, y, SRCCOPY).is_ok();
                let _ = GdiFlush();
                let grab = copied.then(|| {
                    let data = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
                    let (gw, gh) = (width.div_ceil(step), height.div_ceil(step));
                    let mut pixels = Vec::with_capacity((gw * gh) as usize);
                    for gy in 0..gh {
                        for gx in 0..gw {
                            let at = (((gy * step) * width + gx * step) * 4) as usize;
                            pixels.push([data[at + 2], data[at + 1], data[at]]);
                        }
                    }
                    crate::ScreenGrab {
                        width: gw,
                        height: gh,
                        pixels,
                    }
                });
                SelectObject(memory, old);
                let _ = DeleteObject(bitmap.into());
                grab
            }
            _ => None,
        };
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        grab
    }
}

// ---- Focus lockdown ----

mod lock {
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, SetWindowsHookExW,
        UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use crate::LockKey;

    /// The keyboard hook while lockdown is on (0 when off). Set and read on the main
    /// thread, which also runs the hook.
    static HOOK: AtomicIsize = AtomicIsize::new(0);
    static CTRL: AtomicBool = AtomicBool::new(false);
    static SHIFT: AtomicBool = AtomicBool::new(false);

    fn name(vk: u32) -> String {
        match vk {
            0x41..=0x5A => char::from(vk as u8).to_string(),
            0x1B => "Escape".into(),
            0x09 => "Tab".into(),
            0x20 => "Space".into(),
            0x5B | 0x5C => "Meta".into(),
            0x70..=0x87 => format!("F{}", vk - 0x6F),
            0x11 | 0xA2 | 0xA3 => "Control".into(),
            0x10 | 0xA0 | 0xA1 => "Shift".into(),
            0x12 | 0xA4 | 0xA5 => "Alt".into(),
            _ => "Other".into(),
        }
    }

    unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && lparam.0 != 0 {
            // SAFETY: for WH_KEYBOARD_LL, lparam points at a KBDLLHOOKSTRUCT for this call.
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let message = wparam.0 as u32;
            let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
            let up = message == WM_KEYUP || message == WM_SYSKEYUP;
            let key = name(info.vkCode);
            if key == "Control" && (down || up) {
                CTRL.store(down, Ordering::Relaxed);
            }
            if key == "Shift" && (down || up) {
                SHIFT.store(down, Ordering::Relaxed);
            }
            if down {
                let alt = info.flags.0 & LLKHF_ALTDOWN.0 != 0;
                let ctrl = CTRL.load(Ordering::Relaxed);
                let shift = SHIFT.load(Ordering::Relaxed);
                let blocked = match key.as_str() {
                    "Meta" => true,
                    "Tab" => alt,
                    "Escape" => alt || ctrl,
                    "F4" | "Space" => alt,
                    // The way out is typed with Ctrl+Shift held; the page doesn't get it.
                    letter if letter.len() == 1 => ctrl && shift,
                    _ => false,
                };
                crate::push_lock_key(LockKey {
                    key: key.clone(),
                    ctrl,
                    shift,
                    alt,
                    blocked,
                });
                if blocked {
                    return LRESULT(1);
                }
            } else if up && key == "Meta" {
                return LRESULT(1);
            }
        }
        // SAFETY: passes the event on, as every hook must.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    pub fn lockdown(on: bool) -> bool {
        let current = HOOK.load(Ordering::Relaxed);
        if on {
            if current != 0 {
                return true;
            }
            CTRL.store(false, Ordering::Relaxed);
            SHIFT.store(false, Ordering::Relaxed);
            // SAFETY: the hook procedure lives for the program; this thread runs a
            // message loop, which low-level hooks need.
            let made = unsafe {
                let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), module, 0)
            };
            match made {
                Ok(hook) => {
                    HOOK.store(hook.0 as isize, Ordering::Relaxed);
                    true
                }
                Err(error) => {
                    log::warn!("lockdown key watch: {error}");
                    false
                }
            }
        } else {
            if current != 0 {
                // SAFETY: the hook was made by `SetWindowsHookExW` above and is removed once.
                unsafe {
                    let _ = UnhookWindowsHookEx(HHOOK(current as *mut core::ffi::c_void));
                }
                HOOK.store(0, Ordering::Relaxed);
            }
            true
        }
    }

    fn key_input(vk: u16, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    pub fn press_keys(chords: Vec<Vec<u16>>) {
        let _ = std::thread::Builder::new()
            .name("test keys".into())
            .spawn(move || {
                for chord in chords {
                    let mut inputs: Vec<INPUT> =
                        chord.iter().map(|&vk| key_input(vk, false)).collect();
                    inputs.extend(chord.iter().rev().map(|&vk| key_input(vk, true)));
                    for input in inputs {
                        // SAFETY: one well-formed keyboard input at a time.
                        unsafe {
                            SendInput(&[input], size_of::<INPUT>() as i32);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(30));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
            });
    }

    use std::mem::size_of;
}

pub use lock::{lockdown, press_keys};
