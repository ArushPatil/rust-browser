//! macOS: the window's capture setting, the menu bar, Touch ID, the clipboard and memory
//! readings. `window` handles here are the `NSView` that winit gives for the window.

use std::sync::Mutex;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem, NSPasteboard, NSView, NSWindow,
    NSWindowSharingType,
};
use objc2_foundation::{NSError, NSString};
use objc2_local_authentication::{LAContext, LAPolicy};

use crate::{MemorySnapshot, ProcessMemory, Verification};

fn window_of(view: isize) -> Option<Retained<NSWindow>> {
    if view == 0 {
        return None;
    }
    // SAFETY: the handle is the live NSView winit made for the browser's window.
    let view = unsafe { &*(view as *const NSView) };
    view.window()
}

pub fn hide_from_capture(view: isize, hide: bool) -> bool {
    let Some(window) = window_of(view) else {
        return false;
    };
    window.setSharingType(if hide {
        NSWindowSharingType::None
    } else {
        NSWindowSharingType::ReadOnly
    });
    true
}

pub fn capture_hidden(view: isize) -> Option<bool> {
    window_of(view).map(|window| window.sharingType() == NSWindowSharingType::None)
}

fn item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    key: &str,
) -> Retained<NSMenuItem> {
    // SAFETY: every selector passed here is a standard AppKit action.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    }
}

fn submenu(
    mtm: MainThreadMarker,
    bar: &NSMenu,
    title: &str,
    items: &[Retained<NSMenuItem>],
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    for entry in items {
        menu.addItem(entry);
    }
    let holder = item(mtm, title, None, "");
    holder.setSubmenu(Some(&menu));
    bar.addItem(&holder);
    menu
}

/// The menu bar every Mac app has. Without its Edit menu, Command-C, -V, -X, -A and -Z
/// do nothing in web pages. Quit closes the window, so the browser shuts down the way it
/// does when the window is closed (Bank's storage is deleted, the clipboard cleared).
pub fn install_menu(app_name: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let bar = NSMenu::new(mtm);
    let option_command = NSEventModifierFlags::Option | NSEventModifierFlags::Command;
    let shift_command = NSEventModifierFlags::Shift | NSEventModifierFlags::Command;
    let control_command = NSEventModifierFlags::Control | NSEventModifierFlags::Command;

    let hide_others = item(mtm, "Hide Others", Some(sel!(hideOtherApplications:)), "h");
    hide_others.setKeyEquivalentModifierMask(option_command);
    submenu(
        mtm,
        &bar,
        app_name,
        &[
            item(
                mtm,
                &format!("About {app_name}"),
                Some(sel!(orderFrontStandardAboutPanel:)),
                "",
            ),
            NSMenuItem::separatorItem(mtm),
            item(mtm, &format!("Hide {app_name}"), Some(sel!(hide:)), "h"),
            hide_others,
            item(mtm, "Show All", Some(sel!(unhideAllApplications:)), ""),
            NSMenuItem::separatorItem(mtm),
            item(
                mtm,
                &format!("Quit {app_name}"),
                Some(sel!(performClose:)),
                "q",
            ),
        ],
    );

    let redo = item(mtm, "Redo", Some(sel!(redo:)), "z");
    redo.setKeyEquivalentModifierMask(shift_command);
    submenu(
        mtm,
        &bar,
        "Edit",
        &[
            item(mtm, "Undo", Some(sel!(undo:)), "z"),
            redo,
            NSMenuItem::separatorItem(mtm),
            item(mtm, "Cut", Some(sel!(cut:)), "x"),
            item(mtm, "Copy", Some(sel!(copy:)), "c"),
            item(mtm, "Paste", Some(sel!(paste:)), "v"),
            item(mtm, "Delete", Some(sel!(delete:)), ""),
            item(mtm, "Select All", Some(sel!(selectAll:)), "a"),
        ],
    );

    let full_screen = item(mtm, "Enter Full Screen", Some(sel!(toggleFullScreen:)), "f");
    full_screen.setKeyEquivalentModifierMask(control_command);
    let window_menu = submenu(
        mtm,
        &bar,
        "Window",
        &[
            item(mtm, "Minimize", Some(sel!(performMiniaturize:)), "m"),
            item(mtm, "Zoom", Some(sel!(performZoom:)), ""),
            full_screen,
        ],
    );
    app.setMainMenu(Some(&bar));
    app.setWindowsMenu(Some(&window_menu));
}

pub fn clipboard_sequence() -> Option<u32> {
    Some(NSPasteboard::generalPasteboard().changeCount() as u32)
}

pub fn clear_clipboard() -> bool {
    NSPasteboard::generalPasteboard().clearContents();
    true
}

/// Touch ID, or the Mac's password where there's no Touch ID. The answer comes on another
/// thread.
pub fn verify_user(message: &str, done: Box<dyn FnOnce(Verification) + Send>) {
    // SAFETY: LAContext is created and used as Apple documents; the reply block owns the
    // context so it lives until the answer comes.
    unsafe {
        let context = LAContext::new();
        let policy = LAPolicy::DeviceOwnerAuthentication;
        if context.canEvaluatePolicy_error(policy).is_err() {
            done(Verification::NotSetUp);
            return;
        }
        let done = Mutex::new(Some(done));
        let keep = Mutex::new(Some(context.clone()));
        let reply = RcBlock::new(move |ok: Bool, _error: *mut NSError| {
            if let Some(done) = done.lock().ok().and_then(|mut done| done.take()) {
                done(if ok.as_bool() {
                    Verification::Verified
                } else {
                    Verification::NotConfirmed
                });
            }
            if let Ok(mut keep) = keep.lock() {
                keep.take();
            }
        });
        context.evaluatePolicy_localizedReason_reply(policy, &NSString::from_str(message), &reply);
    }
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let name = std::ffi::CString::new(name).ok()?;
    let mut value: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: a plain sysctl read into a u64 of the size given.
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0).then_some(value)
}

fn sysctl_u32(name: &str) -> Option<u32> {
    let name = std::ffi::CString::new(name).ok()?;
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>();
    // SAFETY: a plain sysctl read into a u32 of the size given.
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0).then_some(value)
}

/// How full memory is, from macOS' own measure of free memory (the one memory pressure
/// in Activity Monitor follows).
pub fn memory_load_percent() -> Option<u32> {
    let free = sysctl_u32("kern.memorystatus_level")?;
    Some(100u32.saturating_sub(free.min(100)))
}

pub fn total_memory() -> Option<u64> {
    sysctl_u64("hw.memsize")
}

/// One process's footprint (what Activity Monitor's Memory column shows), resident
/// memory and processor time.
fn usage(pid: i32) -> Option<(u64, u64, u64)> {
    // SAFETY: rusage_info_v2 is plain integers, for which all zeroes is a valid value.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: proc_pid_rusage fills a rusage_info_v2 of the flavor asked for.
    let result = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    if result != 0 {
        return None;
    }
    // Processor time is in mach time units; on Apple silicon those aren't nanoseconds.
    let (numer, denom) = timebase();
    let ticks = info.ri_user_time + info.ri_system_time;
    let nanos = ticks as u128 * numer as u128 / denom.max(1) as u128;
    Some((
        info.ri_phys_footprint,
        info.ri_resident_size,
        (nanos / 1_000_000) as u64,
    ))
}

/// The mach clock's ratio to nanoseconds.
fn timebase() -> (u32, u32) {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }
    let mut info = Timebase { numer: 1, denom: 1 };
    // SAFETY: fills the struct given, which has the system's layout.
    unsafe { mach_timebase_info(&mut info) };
    (info.numer, info.denom)
}

fn process_name(pid: i32) -> String {
    let mut buffer = [0u8; 256];
    // SAFETY: proc_name writes at most the buffer's length.
    let length = unsafe { libc::proc_name(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    String::from_utf8_lossy(&buffer[..length.max(0) as usize]).into_owned()
}

/// The process macOS holds responsible for `pid`: WebKit's page, network and GPU
/// processes are started by launchd, not by us, but macOS records the browser as the one
/// responsible. The function isn't in Apple's headers, so it is looked up at run time.
fn responsible_pid(pid: i32) -> Option<i32> {
    type Lookup = unsafe extern "C" fn(i32) -> i32;
    static LOOKUP: std::sync::OnceLock<Option<Lookup>> = std::sync::OnceLock::new();
    let lookup = LOOKUP.get_or_init(|| {
        let name = c"responsibility_get_pid_responsible_for_pid";
        // SAFETY: dlsym on the default handle; a null answer means it isn't there.
        let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        // SAFETY: the symbol, where present, has this signature.
        (!found.is_null())
            .then(|| unsafe { std::mem::transmute::<*mut libc::c_void, Lookup>(found) })
    });
    // SAFETY: the function only reads the kernel's record for the pid.
    lookup.map(|lookup| unsafe { lookup(pid) })
}

/// Our process, then every WebKit process working for it.
pub fn snapshot_process_tree() -> Result<MemorySnapshot, String> {
    let own = std::process::id() as i32;
    let mut pids = vec![0i32; 4096];
    // SAFETY: proc_listallpids writes at most the buffer's size in bytes.
    let count = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * std::mem::size_of::<i32>()) as i32,
        )
    };
    pids.truncate(count.max(0) as usize);
    let mut processes = Vec::new();
    // Opened from the Dock or Finder, Oxide is responsible for its WebKit processes.
    // Started from a terminal, the terminal is responsible for both Oxide and them, so
    // then only processes named as WebKit's count.
    let ours = responsible_pid(own).unwrap_or(own);
    for pid in std::iter::once(own).chain(pids.into_iter().filter(|&pid| pid != own && pid > 0)) {
        if pid != own {
            let Some(owner) = responsible_pid(pid) else {
                continue;
            };
            if owner != own && !(owner == ours && process_name(pid).starts_with("com.apple.WebKit"))
            {
                continue;
            }
        }
        let Some((footprint, resident, cpu_ms)) = usage(pid) else {
            continue;
        };
        processes.push(ProcessMemory {
            pid: pid as u32,
            parent_pid: if pid == own { 0 } else { own as u32 },
            name: process_name(pid),
            private_bytes: footprint,
            working_set_bytes: resident,
            cpu_ms,
        });
    }
    if processes.is_empty() {
        return Err("couldn't read the browser's own memory".to_owned());
    }
    let total_private_bytes = processes.iter().map(|p| p.private_bytes).sum();
    let total_working_set_bytes = processes.iter().map(|p| p.working_set_bytes).sum();
    let total_cpu_ms = processes.iter().map(|p| p.cpu_ms).sum();
    let system_commit_bytes = total_memory()
        .zip(memory_load_percent())
        .map(|(total, load)| total / 100 * load as u64)
        .unwrap_or(0);
    Ok(MemorySnapshot {
        processes,
        total_private_bytes,
        total_working_set_bytes,
        system_commit_bytes,
        total_cpu_ms,
    })
}

/// Shows an error in a dialog, for failures before the browser window exists.
pub fn show_error(title: &str, text: &str) {
    let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        "display alert \"{}\" message \"{}\" as critical buttons {{\"OK\"}} default button \"OK\"",
        quote(title),
        quote(text)
    );
    let shown = std::process::Command::new("osascript")
        .args(["-e", &script])
        .status()
        .is_ok_and(|status| status.success());
    if !shown {
        eprintln!("{title}: {text}");
    }
}

// ---- Focus lockdown ----

thread_local! {
    /// The key watch while lockdown is on.
    static MONITOR: std::cell::RefCell<Option<Retained<objc2::runtime::AnyObject>>> =
        const { std::cell::RefCell::new(None) };
}

fn lock_key(event: &objc2_app_kit::NSEvent) -> crate::LockKey {
    let flags = event.modifierFlags();
    let ctrl = flags.contains(NSEventModifierFlags::Command);
    let shift = flags.contains(NSEventModifierFlags::Shift);
    let alt = flags.contains(NSEventModifierFlags::Option);
    let code = event.keyCode();
    let typed = event
        .charactersIgnoringModifiers()
        .map(|text| text.to_string())
        .unwrap_or_default();
    let key = match code {
        53 => "Escape".to_owned(),
        48 => "Tab".to_owned(),
        _ if typed.len() == 1 && typed.as_bytes()[0].is_ascii_alphabetic() => {
            typed.to_ascii_uppercase()
        }
        _ => "Other".to_owned(),
    };
    // Command+Q/W/H/M/Tab would leave; Command+Shift+letter is the way out being typed,
    // which the page shouldn't get either.
    let blocked = ctrl
        && (matches!(key.as_str(), "Q" | "W" | "H" | "M" | "Tab") || (shift && key.len() == 1));
    crate::LockKey {
        key,
        ctrl,
        shift,
        alt,
        blocked,
    }
}

pub fn lockdown(on: bool) -> bool {
    use objc2_app_kit::{NSApplicationPresentationOptions as P, NSEvent, NSEventMask};
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    if on {
        // A valid set: the Dock hidden makes the rest allowed.
        app.setPresentationOptions(
            P::HideDock
                | P::HideMenuBar
                | P::DisableProcessSwitching
                | P::DisableForceQuit
                | P::DisableSessionTermination
                | P::DisableHideApplication,
        );
        let installed = MONITOR.with(|slot| slot.borrow().is_some());
        if !installed {
            let block = RcBlock::new(|event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit hands the monitor a live event for this call.
                let key = lock_key(unsafe { event.as_ref() });
                let blocked = key.blocked;
                crate::push_lock_key(key);
                if blocked {
                    std::ptr::null_mut()
                } else {
                    event.as_ptr()
                }
            });
            // SAFETY: the block returns the event or null, as a local monitor must.
            let monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
            };
            MONITOR.with(|slot| *slot.borrow_mut() = monitor);
        }
        true
    } else {
        if let Some(monitor) = MONITOR.with(|slot| slot.borrow_mut().take()) {
            // SAFETY: the monitor came from `addLocalMonitorForEventsMatchingMask_handler`.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        // What simple full screen set, which puts back the rest when it ends.
        app.setPresentationOptions(P::HideDock | P::HideMenuBar);
        true
    }
}
