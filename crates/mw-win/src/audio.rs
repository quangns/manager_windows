//! Tiến trình đang phát âm thanh, qua Core Audio.
use crate::Result;
use std::collections::HashSet;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::Interface;

/// PID có phiên âm thanh đang hoạt động trên mọi thiết bị phát. Lỗi thì trả rỗng.
pub fn active_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    let _ = collect(&mut pids);
    pids
}

fn collect(pids: &mut HashSet<u32>) -> Result<()> {
    crate::wmi::init_com();
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let Ok(sessions) = devices.Item(i).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)).and_then(|m| m.GetSessionEnumerator()) else {
                continue;
            };
            for s in 0..sessions.GetCount()? {
                let Ok(c) = sessions.GetSession(s).and_then(|c| c.cast::<IAudioSessionControl2>()) else { continue };
                if c.GetState() == Ok(AudioSessionStateActive) {
                    pids.extend(c.GetProcessId().ok().filter(|p| *p > 0));
                }
            }
        }
    }
    Ok(())
}
