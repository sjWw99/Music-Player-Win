//! Тонкие обёртки над Win32.

use std::collections::HashMap;
use std::sync::Mutex;
use windows::core::{w, HSTRING, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Rect { left: r.left as f64, top: r.top as f64, right: r.right as f64, bottom: r.bottom as f64 }
    }
}

fn monitor_info(x: f64, y: f64) -> MONITORINFO {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: x as i32, y: y as i32 }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        mi
    }
}

/// Границы монитора под точкой (физические пиксели).
pub fn monitor_at(x: f64, y: f64) -> Rect {
    monitor_info(x, y).rcMonitor.into()
}

/// Рабочая область (без панели задач) монитора под точкой.
pub fn work_area_at(x: f64, y: f64) -> Rect {
    monitor_info(x, y).rcWork.into()
}

pub fn cursor_pos() -> (f64, f64) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x as f64, p.y as f64)
}

/// Текущее время в формате FILETIME (100 нс с 1601 г.) — как у SMTC.
pub fn now_filetime() -> i64 {
    unsafe {
        let ft = GetSystemTimePreciseAsFileTime();
        ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
    }
}

static PROC_NAMES: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);

fn process_name(pid: u32) -> String {
    let mut guard = PROC_NAMES.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(n) = map.get(&pid) {
        return n.clone();
    }
    let name = unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
                let _ = CloseHandle(h);
                if ok {
                    let full = String::from_utf16_lossy(&buf[..len as usize]);
                    full.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe").to_string()
                } else {
                    String::new()
                }
            }
            Err(_) => String::new(),
        }
    };
    if map.len() > 512 {
        map.clear();
    }
    map.insert(pid, name.clone());
    name
}

/// Видимые окна верхнего уровня: (окно, имя процесса, заголовок).
pub fn visible_windows() -> Vec<(isize, String, String)> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let list = &mut *(lp.0 as *mut Vec<(HWND, String)>);
        if IsWindowVisible(h).as_bool() {
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(h, &mut buf);
            if n > 0 {
                list.push((h, String::from_utf16_lossy(&buf[..n as usize])));
            }
        }
        TRUE
    }
    let mut raw: Vec<(HWND, String)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut raw as *mut _ as isize));
    }
    raw.into_iter()
        .map(|(h, t)| {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            (h.0 as isize, process_name(pid), t)
        })
        .collect()
}

/// Зарегистрирован ли протокол (например, spotify:) — значит, приложение установлено.
pub fn protocol_registered(scheme: &str) -> bool {
    unsafe {
        let key = HSTRING::from(scheme);
        RegGetValueW(HKEY_CLASSES_ROOT, &key, w!("URL Protocol"), RRF_RT_ANY, None, None, None) == ERROR_SUCCESS
    }
}

pub fn shell_open(target: &str) {
    unsafe {
        let t = HSTRING::from(target);
        ShellExecuteW(HWND::default(), w!("open"), &t, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("MusicPlayer");
const OLD_RUN_NAME: PCWSTR = w!("DynamicIsland");

/// Автозапуск, включённый под старым именем, переносим на новое (и новый путь к exe).
pub fn migrate_autostart() {
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, OLD_RUN_NAME, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, OLD_RUN_NAME);
            set_autostart(true);
        }
    }
}

pub fn autostart_enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            let value: Vec<u16> = format!("\"{exe}\"").encode_utf16().chain(std::iter::once(0)).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_NAME,
                REG_SZ.0,
                Some(value.as_ptr() as *const _),
                (value.len() * 2) as u32,
            );
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
        }
    }
}

/// Тёмные системные меню (недокументированный, но широко используемый uxtheme #135).
pub fn enable_dark_menus() {
    unsafe {
        if let Ok(lib) = LoadLibraryW(w!("uxtheme.dll")) {
            if let Some(f) = GetProcAddress(lib, PCSTR(135usize as *const u8)) {
                let set_preferred_app_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                set_preferred_app_mode(2); // ForceDark
            }
            if let Some(f) = GetProcAddress(lib, PCSTR(136usize as *const u8)) {
                let flush_menu_themes: extern "system" fn() = std::mem::transmute(f);
                flush_menu_themes();
            }
        }
    }
}
