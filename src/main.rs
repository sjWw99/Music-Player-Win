//! Music Player — музыкальный «островок» для Windows, как Dynamic Island на iPhone.
//! Spotify, Яндекс Музыка, SoundCloud, VK Музыка (через системный медиа-интерфейс Windows).

#![windows_subsystem = "windows"]

// первым: макросы log_info!/log_warn!/log_error! нужны всем модулям ниже
#[macro_use]
mod logger;

mod app;
mod draw;
mod info;
mod media;
mod model;
mod native;
mod render;
mod services;
mod settings;
mod uia;
mod volume;

use app::{App, MenuCmd, Pace};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_MEDIA: u32 = WM_APP + 1;
const MENU_TIMER: usize = 1;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Выполнить действие над приложением (если оно не занято — защита от повторного входа).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    let v = lp.0 as u32;
    ((v & 0xFFFF) as i16 as i32, (v >> 16) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MEDIA => {
            with_app(|a| a.on_media());
            LRESULT(0)
        }
        // Пока открыто контекстное меню, наш цикл стоит (у меню свой модальный цикл),
        // поэтому анимации досчитываются по таймеру.
        WM_TIMER if wp.0 == MENU_TIMER => {
            with_app(|a| {
                a.tick();
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // координаты в колесе — экранные
            let (x, y) = lparam_xy(lp);
            let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
            with_app(|a| a.on_wheel(x, y, delta));
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            with_app(|a| a.on_mouse_move(x, y));
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lp);
            with_app(|a| a.on_mouse_down(x, y, msg == WM_LBUTTONDBLCLK));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lp);
            with_app(|a| a.on_mouse_up(x, y));
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            with_app(|a| a.on_right_click());
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if HWND(lp.0 as _) != hwnd {
                with_app(|a| a.on_capture_lost());
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Some(c) = with_app(|a| a.cursor()) {
                if let Ok(h) = LoadCursorW(None, c) {
                    SetCursor(h);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xFFFF) as u32;
            with_app(|a| a.set_dpi(dpi));
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn show_menu(hwnd: HWND, x: i32, y: i32, hover: bool, peek: bool) -> u32 {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return 0 };
        let chk = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(m, MF_STRING, MenuCmd::Center as usize, w!("Вернуть наверх по центру"));
        let _ = AppendMenuW(m, MF_STRING | chk(hover), MenuCmd::Hover as usize, w!("Раскрывать при наведении"));
        let _ = AppendMenuW(m, MF_STRING | chk(peek), MenuCmd::Peek as usize, w!("Показывать новый трек"));
        let _ = AppendMenuW(m, MF_STRING | chk(native::autostart_enabled()), MenuCmd::Autostart as usize, w!("Запускать вместе с Windows"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(m, MF_STRING, MenuCmd::Diagnose as usize, w!("Диагностика (что видит островок)"));
        let _ = AppendMenuW(m, MF_STRING, MenuCmd::Logs as usize, w!("Открыть папку с логами"));
        let _ = AppendMenuW(m, MF_STRING, MenuCmd::Exit as usize, w!("Выход"));
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, x, y, 0, hwnd, None);
        let _ = DestroyMenu(m);
        cmd.0 as u32
    }
}

fn main() {
    unsafe {
        // один экземпляр
        let _mutex = CreateMutexW(None, true, w!("MusicPlayer.SingleInstance.v1"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            log_info!("Уже запущена другая копия — выходим");
            return;
        }

        logger::init();
        log_info!("===== Music Player {} запущен =====", env!("CARGO_PKG_VERSION"));
        log_info!("Файл программы: {}", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default());
        log_info!("Автозапуск: {}", if native::autostart_enabled() { "включён" } else { "выключен" });

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        native::enable_dark_menus();
        native::migrate_autostart();

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("MusicPlayerWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(hinst, PCWSTR(1 as _)).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Music Player"),
            WS_POPUP,
            0,
            0,
            draw::WIN_W as i32,
            draw::WIN_H as i32,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_else(|e| {
            log_error!("Не удалось создать окно: {e}");
            panic!("CreateWindowExW: {e}");
        });
        log_info!("Окно создано, DPI {}", windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd));

        // медиа-поток: будит UI сообщением WM_MEDIA
        let shared = Arc::new(Mutex::new(media::Snapshot::default()));
        let raw = hwnd.0 as usize;
        let tx = media::spawn(shared.clone(), move || {
            let _ = PostMessageW(HWND(raw as _), WM_MEDIA, WPARAM(0), LPARAM(0));
        });

        let info = info::spawn();

        APP.with(|a| *a.borrow_mut() = Some(App::new(hwnd, shared, tx, info)));

        // главный цикл: сообщения + анимация, синхронизированная с монитором
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    log_info!("===== Music Player завершён =====");
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let pace = with_app(|a| a.tick()).unwrap_or(Pace::Wait(50));

            // контекстное меню показываем вне заимствования App (у меню свой цикл сообщений)
            if let Some(Some((x, y))) = with_app(|a| a.menu_request.take()) {
                let (hover, peek) = with_app(|a| (a.settings.expand_on_hover, a.settings.peek_on_track_change)).unwrap_or((true, true));
                with_app(|a| a.menu_open = true);
                SetTimer(hwnd, MENU_TIMER, 15, None);
                let cmd = show_menu(hwnd, x, y, hover, peek);
                let _ = KillTimer(hwnd, MENU_TIMER);
                with_app(|a| a.menu_open = false);
                if cmd != 0 && with_app(|a| a.menu_command(cmd)) == Some(false) {
                    let _ = DestroyWindow(hwnd);
                }
                continue;
            }

            match pace {
                Pace::Vsync => {
                    if DwmFlush().is_err() {
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                }
                Pace::Wait(ms) => {
                    MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
                }
            }
        }
    }
}
