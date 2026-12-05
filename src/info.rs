//! Панель «‹‹»: нагрузка на ПК, фоновый поток. Ничего не отправляет в интернет.
//!
//! Процессор (GetSystemTimes), память (GlobalMemoryStatusEx),
//! видеокарта (счётчики производительности «GPU Engine», как в Диспетчере задач).

use crate::model::InfoSnap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn spawn() -> Arc<Mutex<InfoSnap>> {
    let shared = Arc::new(Mutex::new(InfoSnap::default()));

    let s = shared.clone();
    let _ = std::thread::Builder::new().name("sysload".into()).spawn(move || load_loop(s));

    shared
}

// =====================================================================
//  Нагрузка на ПК
// =====================================================================

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct FileTime {
    lo: u32,
    hi: u32,
}

impl FileTime {
    fn get(self) -> u64 {
        (self.hi as u64) << 32 | self.lo as u64
    }
}

#[repr(C)]
#[derive(Default)]
struct MemStatus {
    length: u32,
    load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page: u64,
    avail_page: u64,
    total_virt: u64,
    avail_virt: u64,
    avail_ext: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    fn GlobalMemoryStatusEx(st: *mut MemStatus) -> i32;
}

/// Элемент массива значений счётчика PDH (x64: имя 8 байт + статус 4 + выравнивание 4 + значение 8).
#[repr(C)]
struct PdhItem {
    name: *const u16,
    status: u32,
    value: f64,
}

#[link(name = "pdh")]
extern "system" {
    fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut isize) -> u32;
    fn PdhAddEnglishCounterW(query: isize, path: *const u16, user: usize, counter: *mut isize) -> u32;
    fn PdhCollectQueryData(query: isize) -> u32;
    fn PdhGetFormattedCounterArrayW(counter: isize, format: u32, size: *mut u32, count: *mut u32, items: *mut PdhItem) -> u32;
    fn PdhCloseQuery(query: isize) -> u32;
}

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_MORE_DATA: u32 = 0x8000_07D2;

/// Загрузка видеокарты — сумма по всем процессам 3D-движка (как «3D» в Диспетчере задач).
struct Gpu {
    query: isize,
    counter: isize,
    opened: Instant,
}

impl Gpu {
    fn open() -> Result<Gpu, String> {
        let path: Vec<u16> = "\\GPU Engine(*engtype_3D)\\Utilization Percentage".encode_utf16().chain(Some(0)).collect();
        let mut query = 0isize;
        let mut counter = 0isize;
        unsafe {
            let r = PdhOpenQueryW(std::ptr::null(), 0, &mut query);
            if r != 0 {
                return Err(format!("PdhOpenQuery: 0x{r:08X}"));
            }
            let r = PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter);
            if r != 0 {
                PdhCloseQuery(query);
                return Err(format!("счётчик GPU Engine недоступен (старый драйвер?): 0x{r:08X}"));
            }
            PdhCollectQueryData(query);
        }
        Ok(Gpu { query, counter, opened: Instant::now() })
    }

    fn sample(&mut self) -> Option<f32> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            let r = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
            if r != PDH_MORE_DATA || size == 0 {
                // нет ни одного процесса с 3D — видеокарта простаивает
                return Some(0.0);
            }
            // буфер с выравниванием на 8 байт: элементы, а за ними строки имён
            let mut buf = vec![0u64; (size as usize + 7) / 8];
            let items = buf.as_mut_ptr() as *mut PdhItem;
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                return None;
            }
            let mut sum = 0.0;
            for i in 0..count as usize {
                let it = &*items.add(i);
                // 0 — PDH_CSTATUS_VALID_DATA, 1 — PDH_CSTATUS_NEW_DATA
                if it.status <= 1 && it.value.is_finite() {
                    sum += it.value;
                }
            }
            Some((sum / 100.0).clamp(0.0, 1.0) as f32)
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

// =====================================================================
//  Характеристики: модели процессора и видеокарты (один раз при запуске)
// =====================================================================

#[link(name = "advapi32")]
extern "system" {
    fn RegGetValueW(hkey: isize, sub: *const u16, value: *const u16, flags: u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> i32;
}

/// HKEY_LOCAL_MACHINE (в Windows это знаковое 0x80000002, расширенное до размера указателя)
const HKLM: isize = 0x8000_0002u32 as i32 as isize;
const RRF_RT_ANY: u32 = 0x0000_FFFF;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn reg_raw(sub: &str, value: &str) -> Option<Vec<u8>> {
    let (sub, value) = (wide(sub), wide(value));
    let mut len = 0u32;
    unsafe {
        if RegGetValueW(HKLM, sub.as_ptr(), value.as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), std::ptr::null_mut(), &mut len) != 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if RegGetValueW(HKLM, sub.as_ptr(), value.as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), buf.as_mut_ptr(), &mut len) != 0 {
            return None;
        }
        buf.truncate(len as usize);
        Some(buf)
    }
}

fn reg_str(sub: &str, value: &str) -> Option<String> {
    let b = reg_raw(sub, value)?;
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    Some(String::from_utf16_lossy(&w).trim().to_string()).filter(|s| !s.is_empty())
}

fn reg_num(sub: &str, value: &str) -> Option<u64> {
    let b = reg_raw(sub, value)?;
    if b.is_empty() || b.len() > 8 {
        return None;
    }
    let mut a = [0u8; 8];
    a[..b.len()].copy_from_slice(&b);
    Some(u64::from_le_bytes(a))
}

/// SYSTEM_LOGICAL_PROCESSOR_INFORMATION на x64: маска 8 + тип 4 (+4) + объединение 16 = 32 байта.
#[repr(C)]
#[derive(Clone, Copy)]
struct ProcInfo {
    mask: usize,
    relationship: u32,
    _pad: u32,
    _data: [u64; 2],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLogicalProcessorInformation(buf: *mut ProcInfo, len: *mut u32) -> i32;
}

/// (физические ядра, логические потоки)
fn cpu_counts() -> (u32, u32) {
    let threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0);
    let mut len = 0u32;
    unsafe {
        GetLogicalProcessorInformation(std::ptr::null_mut(), &mut len);
    }
    let size = std::mem::size_of::<ProcInfo>();
    if len == 0 {
        return (0, threads);
    }
    let mut v = vec![ProcInfo { mask: 0, relationship: 0, _pad: 0, _data: [0; 2] }; len as usize / size + 1];
    if unsafe { GetLogicalProcessorInformation(v.as_mut_ptr(), &mut len) } == 0 {
        return (0, threads);
    }
    v.truncate(len as usize / size);
    // 0 — RelationProcessorCore: одна запись на физическое ядро, в маске — его потоки
    let cores: Vec<&ProcInfo> = v.iter().filter(|p| p.relationship == 0).collect();
    let logical: u32 = cores.iter().map(|p| p.mask.count_ones()).sum();
    (cores.len() as u32, if logical > 0 { logical } else { threads })
}

/// Самая мощная видеокарта (с наибольшей видеопамятью), как её видит DirectX.
fn gpu_model() -> Option<(String, u64)> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    unsafe {
        let factory: IDXGIFactory1 = match CreateDXGIFactory1() {
            Ok(f) => f,
            Err(e) => {
                log_warn!("DXGI недоступен, название видеокарты не определить: {e}");
                return None;
            }
        };
        let mut best: Option<(String, u64)> = None;
        for i in 0..16u32 {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let Ok(d) = adapter.GetDesc1() else { continue };
            let len = d.Description.iter().position(|c| *c == 0).unwrap_or(d.Description.len());
            let name = String::from_utf16_lossy(&d.Description[..len]).trim().to_string();
            let vram = d.DedicatedVideoMemory as u64 / (1024 * 1024);
            // 2 — DXGI_ADAPTER_FLAG_SOFTWARE (Microsoft Basic Render Driver)
            let software = d.Flags & 2 != 0 || name.contains("Microsoft Basic");
            log_info!("Видеоадаптер {i}: {name}, видеопамять {vram} МБ{}", if software { " (программный, пропускаем)" } else { "" });
            if software || name.is_empty() {
                continue;
            }
            if best.as_ref().map_or(true, |(_, v)| vram > *v) {
                best = Some((name, vram));
            }
        }
        best
    }
}

fn detect_hardware(shared: &Arc<Mutex<InfoSnap>>) {
    const CPU_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    let cpu_name = reg_str(CPU_KEY, "ProcessorNameString").map(|s| crate::model::clean_cpu_name(&s)).unwrap_or_default();
    let cpu_mhz = reg_num(CPU_KEY, "~MHz").unwrap_or(0) as u32;
    let (cores, threads) = cpu_counts();
    let (gpu_name, vram) = gpu_model().unwrap_or_default();
    log_info!("Процессор: {cpu_name} ({cores} ядер, {threads} потоков, {cpu_mhz} МГц)");
    log_info!("Видеокарта: {gpu_name} ({vram} МБ)");
    if let Ok(mut g) = shared.lock() {
        g.cpu_name = cpu_name;
        g.cpu_cores = cores;
        g.cpu_threads = threads;
        g.cpu_mhz = cpu_mhz;
        g.gpu_name = gpu_name;
        g.gpu_vram_mb = vram;
    }
}

fn load_loop(shared: Arc<Mutex<InfoSnap>>) {
    detect_hardware(&shared);
    let mut prev: Option<(u64, u64)> = None;
    let mut gpu = match Gpu::open() {
        Ok(g) => Some(g),
        Err(e) => {
            log_warn!("Нагрузка видеокарты не будет показываться: {e}");
            None
        }
    };
    let mut gpu_failed = false;
    loop {
        // --- процессор ---
        let (mut idle, mut kernel, mut user) = (FileTime::default(), FileTime::default(), FileTime::default());
        let cpu = if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0 {
            let total = kernel.get() + user.get(); // kernel включает простой
            let idle = idle.get();
            let v = prev.and_then(|(pt, pi)| {
                let (dt, di) = (total.saturating_sub(pt), idle.saturating_sub(pi));
                (dt > 0).then(|| (1.0 - di as f64 / dt as f64).clamp(0.0, 1.0) as f32)
            });
            prev = Some((total, idle));
            v
        } else {
            None
        };

        // --- память ---
        let mut ms = MemStatus { length: std::mem::size_of::<MemStatus>() as u32, ..Default::default() };
        let mem = (unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 && ms.total_phys > 0).then(|| {
            let gb = 1024.0 * 1024.0 * 1024.0;
            let used = ms.total_phys - ms.avail_phys;
            (used as f32 / ms.total_phys as f32, used as f32 / gb, ms.total_phys as f32 / gb)
        });

        // --- видеокарта ---
        // набор процессов меняется — раз в минуту пересоздаём запрос
        if gpu.as_ref().map_or(false, |g| g.opened.elapsed() > Duration::from_secs(60)) {
            gpu = Gpu::open().ok();
        }
        let gpu_v = gpu.as_mut().and_then(|g| g.sample());
        if gpu.is_some() && gpu_v.is_none() && !gpu_failed {
            gpu_failed = true;
            log_warn!("Не удалось прочитать загрузку видеокарты");
        }

        if let Ok(mut g) = shared.lock() {
            g.cpu = cpu;
            if let Some((frac, used, total)) = mem {
                g.ram = Some(frac);
                g.ram_used_gb = used;
                g.ram_total_gb = total;
            }
            g.gpu = gpu_v;
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}
