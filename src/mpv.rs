//! Minimal libmpv binding loaded at runtime (no import library / pkg-config needed).

use libloading::Library;
use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::ptr;

type Handle = *mut c_void;

pub const FORMAT_FLAG: c_int = 3;
pub const FORMAT_INT64: c_int = 4;
pub const FORMAT_DOUBLE: c_int = 5;

#[repr(C)]
struct RawEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct RawEventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct RawLogMessage {
    prefix: *const c_char,
    level: *const c_char,
    text: *const c_char,
    log_level: c_int,
}

#[repr(C)]
struct RawEventEndFile {
    reason: c_int,
    error: c_int,
}

#[derive(Debug, Clone, Copy)]
pub enum PropValue {
    Double(f64),
    Flag(bool),
    Int(i64),
    None,
}

#[derive(Debug)]
pub enum Event {
    Shutdown,
    StartFile,
    FileLoaded,
    /// reason: 0=eof 2=stop 3=quit 4=error 5=redirect
    EndFile { reason: i32 },
    Property { id: u64, value: PropValue },
    /// Log message (only after `request_log_messages`).
    Log { prefix: String, text: String },
    Other,
}

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    terminate_destroy: unsafe extern "C" fn(Handle),
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    command: unsafe extern "C" fn(Handle, *mut *const c_char) -> c_int,
    observe_property: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, c_double) -> *mut RawEvent,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    get_property_string: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    request_log_messages: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    // Keep the library alive as long as the function pointers are used.
    _lib: Library,
}

pub struct Mpv {
    api: Api,
    h: Handle,
}

// The mpv client API is thread-safe (all functions may be called from any thread,
// mpv_wait_event only from one thread at a time, which we guarantee).
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

fn candidates() -> Vec<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"]
    } else if cfg!(target_os = "macos") {
        &["libmpv.2.dylib", "libmpv.dylib"]
    } else {
        &["libmpv.so.2", "libmpv.so"]
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        dirs.push(exe_dir.clone());
        dirs.push(exe_dir.join("lib"));
        // K-tune.app/Contents/MacOS/k-tune → K-tune.app/Contents/Frameworks
        if cfg!(target_os = "macos") {
            dirs.push(exe_dir.join("..").join("Frameworks"));
        }
    }
    if cfg!(target_os = "macos") {
        // Homebrew (Apple silicon, Intel); dlopen does not search these by itself.
        dirs.push(PathBuf::from("/opt/homebrew/lib"));
        dirs.push(PathBuf::from("/usr/local/lib"));
    }
    if cfg!(debug_assertions) {
        dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lib"));
    }
    let mut out = Vec::new();
    for d in &dirs {
        for n in names {
            out.push(d.join(n));
        }
    }
    // Finally let the OS search its default paths.
    for n in names {
        out.push(PathBuf::from(n));
    }
    out
}

fn load_library() -> Result<Library, String> {
    let mut last = String::new();
    for path in candidates() {
        if path.components().count() > 1 && !path.exists() {
            continue;
        }
        match unsafe { Library::new(&path) } {
            Ok(lib) => return Ok(lib),
            Err(e) => last = format!("{}: {e}", path.display()),
        }
    }
    Err(tr!("libmpv が見つかりません。{last}", "libmpv was not found. {last}", "لم يُعثر على libmpv. {last}", "libmpv ne troviĝis. {last}"))
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        *$lib
            .get(concat!($name, "\0").as_bytes())
            .map_err(|e| tr!("libmpv: {} が見つかりません: {e}", "libmpv: {} not found: {e}", "libmpv: لم يُعثر على {}: {e}", "libmpv: {} ne troviĝis: {e}", $name))?
    };
}

impl Mpv {
    pub fn new() -> Result<Self, String> {
        let lib = load_library()?;
        let api = unsafe {
            Api {
                create: sym!(lib, "mpv_create"),
                initialize: sym!(lib, "mpv_initialize"),
                terminate_destroy: sym!(lib, "mpv_terminate_destroy"),
                set_option_string: sym!(lib, "mpv_set_option_string"),
                set_property_string: sym!(lib, "mpv_set_property_string"),
                set_property: sym!(lib, "mpv_set_property"),
                command: sym!(lib, "mpv_command"),
                observe_property: sym!(lib, "mpv_observe_property"),
                wait_event: sym!(lib, "mpv_wait_event"),
                error_string: sym!(lib, "mpv_error_string"),
                get_property_string: sym!(lib, "mpv_get_property_string"),
                free: sym!(lib, "mpv_free"),
                request_log_messages: sym!(lib, "mpv_request_log_messages"),
                _lib: lib,
            }
        };
        let h = unsafe { (api.create)() };
        if h.is_null() {
            return Err(tr!("mpv_create に失敗しました", "mpv_create failed", "فشل mpv_create", "mpv_create malsukcesis").into());
        }
        Ok(Mpv { api, h })
    }

    fn check(&self, code: c_int, what: &str) -> Result<(), String> {
        if code >= 0 {
            Ok(())
        } else {
            let msg = unsafe { CStr::from_ptr((self.api.error_string)(code)) };
            Err(format!("mpv {what}: {}", msg.to_string_lossy()))
        }
    }

    pub fn set_option(&self, name: &str, value: &str) -> Result<(), String> {
        let (n, v) = (cstr(name), cstr(value));
        let r = unsafe { (self.api.set_option_string)(self.h, n.as_ptr(), v.as_ptr()) };
        self.check(r, name)
    }

    pub fn initialize(&self) -> Result<(), String> {
        let r = unsafe { (self.api.initialize)(self.h) };
        self.check(r, "initialize")
    }

    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        let r = unsafe { (self.api.command)(self.h, ptrs.as_mut_ptr()) };
        self.check(r, args.first().copied().unwrap_or("command"))
    }

    pub fn set_property_string(&self, name: &str, value: &str) -> Result<(), String> {
        let (n, v) = (cstr(name), cstr(value));
        let r = unsafe { (self.api.set_property_string)(self.h, n.as_ptr(), v.as_ptr()) };
        self.check(r, name)
    }

    pub fn set_property_f64(&self, name: &str, mut value: f64) -> Result<(), String> {
        let n = cstr(name);
        let r = unsafe {
            (self.api.set_property)(self.h, n.as_ptr(), FORMAT_DOUBLE, &mut value as *mut f64 as *mut c_void)
        };
        self.check(r, name)
    }

    pub fn get_property_string(&self, name: &str) -> Option<String> {
        let n = cstr(name);
        unsafe {
            let p = (self.api.get_property_string)(self.h, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p as *mut c_void);
            Some(s)
        }
    }

    /// Receive log messages of at least `level` ("error", "warn", "info", …) as events.
    pub fn request_log_messages(&self, level: &str) -> Result<(), String> {
        let l = cstr(level);
        let r = unsafe { (self.api.request_log_messages)(self.h, l.as_ptr()) };
        self.check(r, "request_log_messages")
    }

    pub fn observe(&self, id: u64, name: &str, format: c_int) -> Result<(), String> {
        let n = cstr(name);
        let r = unsafe { (self.api.observe_property)(self.h, id, n.as_ptr(), format) };
        self.check(r, name)
    }

    /// Must only be called from a single thread.
    pub fn wait_event(&self, timeout: f64) -> Option<Event> {
        unsafe {
            let ev = &*(self.api.wait_event)(self.h, timeout);
            Some(match ev.event_id {
                0 => return None,
                1 => Event::Shutdown,
                2 => {
                    let m = &*(ev.data as *const RawLogMessage);
                    let s = |p: *const c_char| if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().trim_end().to_string() };
                    Event::Log { prefix: s(m.prefix), text: s(m.text) }
                }
                6 => Event::StartFile,
                8 => Event::FileLoaded,
                7 => {
                    let ef = &*(ev.data as *const RawEventEndFile);
                    Event::EndFile { reason: ef.reason }
                }
                22 => {
                    let p = &*(ev.data as *const RawEventProperty);
                    let value = if p.data.is_null() {
                        PropValue::None
                    } else {
                        match p.format {
                            FORMAT_DOUBLE => PropValue::Double(*(p.data as *const f64)),
                            FORMAT_FLAG => PropValue::Flag(*(p.data as *const c_int) != 0),
                            FORMAT_INT64 => PropValue::Int(*(p.data as *const i64)),
                            _ => PropValue::None,
                        }
                    };
                    Event::Property { id: ev.reply_userdata, value }
                }
                _ => Event::Other,
            })
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe { (self.api.terminate_destroy)(self.h) }
    }
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}
