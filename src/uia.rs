//! Заголовки ВСЕХ вкладок браузера (в том числе фоновых) через UI Automation.
//!
//! Windows отдаёт программам только заголовок активной вкладки (он же заголовок окна).
//! Если музыка играет в фоновой вкладке, узнать сайт можно только так — как это
//! делают программы экранного доступа. Обходим лишь интерфейс браузера (полоску
//! вкладок), а содержимое страниц не трогаем.

use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::*;

pub struct Uia {
    auto: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    cache: HashMap<isize, (Instant, Vec<String>)>,
}

/// Сколько элементов интерфейса окна максимум обходим (защита от тормозов).
const NODE_BUDGET: u32 = 700;
const MAX_DEPTH: u32 = 16;
const CACHE_TTL: Duration = Duration::from_millis(2500);

impl Uia {
    pub fn new() -> Option<Uia> {
        unsafe {
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let walker = auto.ControlViewWalker().ok()?;
            Some(Uia { auto, walker, cache: HashMap::new() })
        }
    }

    /// Названия вкладок окна браузера (с кэшем на пару секунд).
    pub fn tabs(&mut self, hwnd: isize) -> Vec<String> {
        if let Some((t, v)) = self.cache.get(&hwnd) {
            if t.elapsed() < CACHE_TTL {
                return v.clone();
            }
        }
        let mut out = Vec::new();
        unsafe {
            if let Ok(root) = self.auto.ElementFromHandle(HWND(hwnd as _)) {
                let mut budget = NODE_BUDGET;
                self.walk(&root, 0, &mut out, &mut budget);
            }
        }
        if self.cache.len() > 64 {
            self.cache.clear();
        }
        self.cache.insert(hwnd, (Instant::now(), out.clone()));
        out
    }

    unsafe fn walk(&self, el: &IUIAutomationElement, depth: u32, out: &mut Vec<String>, budget: &mut u32) {
        if depth > MAX_DEPTH {
            return;
        }
        let mut child = self.walker.GetFirstChildElement(el).ok();
        while let Some(c) = child {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            let ct = c.CurrentControlType().unwrap_or_default();
            if ct == UIA_TabItemControlTypeId {
                if let Ok(name) = c.CurrentName() {
                    let n = name.to_string();
                    if !n.trim().is_empty() {
                        out.push(n);
                    }
                }
            } else if ct != UIA_DocumentControlTypeId {
                // в содержимое страницы (Document) не заходим
                self.walk(&c, depth + 1, out, budget);
            }
            child = self.walker.GetNextSiblingElement(&c).ok();
        }
    }
}
