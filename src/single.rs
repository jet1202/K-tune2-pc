//! Single instance: the first K-tune listens on a fixed localhost port; a second start tells it
//! to show its window and exits.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

const PORT: u16 = 47913;
const HELLO: &str = "K-tune show";
const ACK: &str = "K-tune ok";

pub enum Instance {
    /// This is the only K-tune. `None` when the port is taken by some other program, in which
    /// case K-tune simply runs without the single-instance check.
    Primary(Option<TcpListener>),
    /// Another K-tune is running and was asked to show itself.
    Secondary,
}

fn addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], PORT))
}

pub fn acquire() -> Instance {
    match TcpListener::bind(addr()) {
        Ok(l) => Instance::Primary(Some(l)),
        Err(_) => {
            if ask_to_show() {
                Instance::Secondary
            } else {
                Instance::Primary(None)
            }
        }
    }
}

/// True when a running K-tune answered.
fn ask_to_show() -> bool {
    // Let the running instance bring its window to the front (Windows only lets the
    // foreground process do that otherwise).
    #[cfg(windows)]
    allow_foreground();
    let Ok(mut s) = TcpStream::connect_timeout(&addr(), Duration::from_millis(500)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    if writeln!(s, "{HELLO}").is_err() {
        return false;
    }
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    line.trim() == ACK
}

/// Answers later starts on a background thread; `on_show` runs for each of them.
pub fn serve(listener: TcpListener, on_show: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let mut line = String::new();
            let Ok(reader) = s.try_clone() else { continue };
            // One short line only, so a stray client can't make us buffer much.
            let _ = BufReader::new(reader.take(64)).read_line(&mut line);
            if line.trim() == HELLO {
                let _ = writeln!(s, "{ACK}");
                on_show();
            }
        }
    });
}

#[cfg(windows)]
fn allow_foreground() {
    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(pid: u32) -> i32;
    }
    const ASFW_ANY: u32 = u32::MAX;
    // SAFETY: plain Win32 call without pointers.
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// Brings this process' window titled `title` to the front.
#[cfg(windows)]
pub fn raise_window(title: &str) {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: extern "system" fn(*mut c_void, isize) -> i32, param: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
        fn GetWindowTextW(hwnd: *mut c_void, buf: *mut u16, len: i32) -> i32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
        fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
        fn IsIconic(hwnd: *mut c_void) -> i32;
    }
    struct Find {
        pid: u32,
        title: Vec<u16>,
        found: *mut c_void,
    }
    extern "system" fn cb(hwnd: *mut c_void, param: isize) -> i32 {
        // SAFETY: `param` is the `Find` passed below, alive for the whole EnumWindows call.
        let f = unsafe { &mut *(param as *mut Find) };
        let mut pid = 0u32;
        let mut buf = [0u16; 128];
        // SAFETY: valid window handle from EnumWindows and buffers of the given sizes.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != f.pid || IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
            if buf[..n] == f.title[..] {
                f.found = hwnd;
                return 0;
            }
        }
        1
    }
    let mut f = Find { pid: std::process::id(), title: title.encode_utf16().collect(), found: std::ptr::null_mut() };
    // SAFETY: the callback only touches `f` through the pointer we pass.
    unsafe {
        EnumWindows(cb, &mut f as *mut Find as isize);
        if !f.found.is_null() {
            const SW_RESTORE: i32 = 9;
            if IsIconic(f.found) != 0 {
                ShowWindow(f.found, SW_RESTORE);
            }
            SetForegroundWindow(f.found);
        }
    }
}
