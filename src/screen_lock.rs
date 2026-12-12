use libloading::{Library, Symbol};
use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const DBUS_BUS_SESSION: c_int = 0;
const DBUS_BUS_SYSTEM: c_int = 1;
const DBUS_TYPE_BOOLEAN: c_int = b'b' as c_int;

#[repr(C, align(8))]
struct DBusMessageIter([u64; 24]);

type FnThreadsInit = unsafe extern "C" fn() -> u32;
type FnBusGet = unsafe extern "C" fn(c_int, *mut c_void) -> *mut c_void;
type FnBusAddMatch = unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void);
type FnFlush = unsafe extern "C" fn(*mut c_void);
type FnReadWrite = unsafe extern "C" fn(*mut c_void, c_int) -> u32;
type FnPopMessage = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnIsSignal = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> u32;
type FnIterInit = unsafe extern "C" fn(*mut c_void, *mut DBusMessageIter) -> u32;
type FnIterGetArgType = unsafe extern "C" fn(*mut DBusMessageIter) -> c_int;
type FnIterGetBasic = unsafe extern "C" fn(*mut DBusMessageIter, *mut c_void);
type FnMessageUnref = unsafe extern "C" fn(*mut c_void);

/// Spawns a zero-dependency D-Bus watcher thread using `libdbus-1.so.3` that sets `locked`
/// whenever `org.freedesktop.ScreenSaver.ActiveChanged(bool)` fires.
pub fn spawn_lock_watcher(locked: Arc<AtomicBool>, running: &'static AtomicBool) {
    let _ = std::thread::Builder::new()
        .name("dbus-lock".into())
        .spawn(move || {
            if let Err(e) = watch_bool_signal(
                DBUS_BUS_SESSION,
                "org.freedesktop.ScreenSaver",
                "ActiveChanged",
                "DPMS/RGB lock blanking",
                &locked,
                running,
            ) {
                eprintln!("monolith: lock-screen watcher disabled ({e})");
            }
        });
}

/// Spawns a zero-dependency system D-Bus watcher for `org.freedesktop.login1.Manager.PrepareForSleep(bool)`
/// so display & RGB black out cleanly on suspend and restore on resume.
pub fn spawn_sleep_watcher(suspended: Arc<AtomicBool>, running: &'static AtomicBool) {
    let _ = std::thread::Builder::new()
        .name("dbus-sleep".into())
        .spawn(move || {
            if let Err(e) = watch_bool_signal(
                DBUS_BUS_SYSTEM,
                "org.freedesktop.login1.Manager",
                "PrepareForSleep",
                "suspend/resume handling",
                &suspended,
                running,
            ) {
                eprintln!("monolith: sleep watcher disabled ({e})");
            }
        });
}

fn watch_bool_signal(
    bus_type: c_int,
    iface_str: &str,
    member_str: &str,
    purpose: &str,
    flag: &AtomicBool,
    running: &AtomicBool,
) -> Result<(), String> {
    unsafe {
        let lib = Library::new("libdbus-1.so.3")
            .or_else(|_| Library::new("libdbus-1.so"))
            .map_err(|e| format!("libdbus-1 load failed: {e}"))?;

        if let Ok(threads_init) = lib.get::<FnThreadsInit>(b"dbus_threads_init_default\0") {
            let _ = threads_init();
        }

        let bus_get: Symbol<FnBusGet> = lib.get(b"dbus_bus_get\0").map_err(|e| e.to_string())?;
        let add_match: Symbol<FnBusAddMatch> =
            lib.get(b"dbus_bus_add_match\0").map_err(|e| e.to_string())?;
        let flush: Symbol<FnFlush> =
            lib.get(b"dbus_connection_flush\0").map_err(|e| e.to_string())?;
        let read_write: Symbol<FnReadWrite> = lib
            .get(b"dbus_connection_read_write\0")
            .map_err(|e| e.to_string())?;
        let pop_msg: Symbol<FnPopMessage> = lib
            .get(b"dbus_connection_pop_message\0")
            .map_err(|e| e.to_string())?;
        let is_signal: Symbol<FnIsSignal> = lib
            .get(b"dbus_message_is_signal\0")
            .map_err(|e| e.to_string())?;
        let iter_init: Symbol<FnIterInit> = lib
            .get(b"dbus_message_iter_init\0")
            .map_err(|e| e.to_string())?;
        let iter_arg_type: Symbol<FnIterGetArgType> = lib
            .get(b"dbus_message_iter_get_arg_type\0")
            .map_err(|e| e.to_string())?;
        let iter_get_basic: Symbol<FnIterGetBasic> = lib
            .get(b"dbus_message_iter_get_basic\0")
            .map_err(|e| e.to_string())?;
        let msg_unref: Symbol<FnMessageUnref> = lib
            .get(b"dbus_message_unref\0")
            .map_err(|e| e.to_string())?;

        let conn = bus_get(bus_type, std::ptr::null_mut());
        if conn.is_null() {
            return Err("could not connect to D-Bus".into());
        }

        let rule = CString::new(format!(
            "type='signal',interface='{iface_str}',member='{member_str}'"
        ))
        .unwrap();
        let iface = CString::new(iface_str).unwrap();
        let member = CString::new(member_str).unwrap();

        add_match(conn, rule.as_ptr(), std::ptr::null_mut());
        flush(conn);
        eprintln!("monolith: watching {iface_str}.{member_str} for {purpose}");

        while running.load(Ordering::Relaxed) {
            if read_write(conn, 500) == 0 {
                return Err("D-Bus disconnected".into());
            }
            loop {
                let msg = pop_msg(conn);
                if msg.is_null() {
                    break;
                }
                if is_signal(msg, iface.as_ptr(), member.as_ptr()) != 0 {
                    let mut iter = DBusMessageIter([0u64; 24]);
                    if iter_init(msg, &mut iter) != 0 && iter_arg_type(&mut iter) == DBUS_TYPE_BOOLEAN
                    {
                        let mut active: u32 = 0;
                        iter_get_basic(&mut iter, (&mut active as *mut u32).cast());
                        flag.store(active != 0, Ordering::SeqCst);
                    }
                }
                msg_unref(msg);
            }
        }
        Ok(())
    }
}
