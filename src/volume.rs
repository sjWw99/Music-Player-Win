//! Системная громкость (Core Audio, устройство вывода по умолчанию).

use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

pub struct Volume {
    ep: Option<IAudioEndpointVolume>,
    acquired: Instant,
}

impl Volume {
    pub fn new() -> Volume {
        Volume { ep: None, acquired: Instant::now() - Duration::from_secs(60) }
    }

    /// Переполучаем устройство раз в пару секунд — его могут сменить (наушники/колонки).
    fn endpoint(&mut self) -> Option<&IAudioEndpointVolume> {
        if self.ep.is_none() || self.acquired.elapsed() > Duration::from_secs(2) {
            self.acquired = Instant::now();
            self.ep = unsafe {
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .and_then(|en| en.GetDefaultAudioEndpoint(eRender, eConsole))
                    .and_then(|dev| dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
                    .ok()
            };
        }
        self.ep.as_ref()
    }

    /// (уровень 0..1, выключен ли звук)
    pub fn get(&mut self) -> Option<(f32, bool)> {
        let ep = self.endpoint()?;
        unsafe {
            let v = ep.GetMasterVolumeLevelScalar().ok()?;
            let m = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            Some((v, m))
        }
    }

    pub fn set(&mut self, v: f32) {
        if let Some(ep) = self.endpoint() {
            unsafe {
                let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
                if v > 0.0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
        }
    }

    pub fn set_mute(&mut self, mute: bool) {
        if let Some(ep) = self.endpoint() {
            unsafe {
                let _ = ep.SetMute(mute, std::ptr::null());
            }
        }
    }
}
