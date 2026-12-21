//! Windows probes: DXGI adapters, monitors, power state.

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, DXGI_GPU_PREFERENCE,
    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_GPU_PREFERENCE_MINIMUM_POWER,
    DXGI_GPU_PREFERENCE_UNSPECIFIED, IDXGIAdapter1, IDXGIFactory1, IDXGIFactory6,
};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::core::{BOOL, Interface, PCWSTR, Result};

use crate::{AdapterInfo, GpuPolicy, MonitorInfo, Power};

/// The adapter to pass to `D3D11CreateDevice` (with `D3D_DRIVER_TYPE_UNKNOWN`).
#[derive(Debug, Clone)]
pub struct PickedAdapter {
    pub adapter: IDXGIAdapter1,
    pub info: AdapterInfo,
}

fn info(adapter: &IDXGIAdapter1) -> Result<AdapterInfo> {
    // SAFETY: `adapter` is a live COM pointer; GetDesc1 only writes the returned struct.
    let d = unsafe { adapter.GetDesc1()? };
    let len = d
        .Description
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(d.Description.len());
    let vram = d.DedicatedVideoMemory as u64;
    // WARP reports vendor 0x1414 / device 0x8c; the flag covers other software adapters too.
    let software = d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
        || (d.VendorId == 0x1414 && d.DeviceId == 0x8c);
    Ok(AdapterInfo {
        name: String::from_utf16_lossy(&d.Description[..len]),
        luid: ((d.AdapterLuid.HighPart as i64) << 32) | d.AdapterLuid.LowPart as i64,
        vendor_id: d.VendorId,
        device_id: d.DeviceId,
        dedicated_video_memory: vram,
        shared_system_memory: d.SharedSystemMemory as u64,
        integrated: !software && vram < 1 << 30,
        software,
    })
}

/// All adapters in `pref` order (IDXGIFactory6), or DXGI's default order on older Windows.
fn enumerate(pref: DXGI_GPU_PREFERENCE) -> Result<Vec<PickedAdapter>> {
    // SAFETY: plain factory creation, no pointers passed in.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let f6 = factory.cast::<IDXGIFactory6>().ok();
    let mut out = Vec::new();
    for i in 0.. {
        // SAFETY: index enumeration on a live factory; ends with DXGI_ERROR_NOT_FOUND.
        let next = unsafe {
            match &f6 {
                Some(f6) => f6.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, pref),
                None => factory.EnumAdapters1(i),
            }
        };
        match next {
            Ok(adapter) => {
                let info = info(&adapter)?;
                out.push(PickedAdapter { adapter, info });
            }
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Every adapter (software ones flagged) for a settings UI, in Windows' default order.
pub fn list_adapters() -> Result<Vec<AdapterInfo>> {
    Ok(enumerate(DXGI_GPU_PREFERENCE_UNSPECIFIED)?
        .into_iter()
        .map(|p| p.info)
        .collect())
}

/// Picks a hardware adapter by policy. Errors with `DXGI_ERROR_NOT_FOUND` when
/// there is none; the caller should then create a WARP device.
pub fn pick_adapter(policy: GpuPolicy, on_battery: bool) -> Result<PickedAdapter> {
    let pref = match policy {
        GpuPolicy::PowerSaving => DXGI_GPU_PREFERENCE_MINIMUM_POWER,
        GpuPolicy::HighPerformance => DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
        GpuPolicy::Auto | GpuPolicy::Adapter(_) if on_battery => DXGI_GPU_PREFERENCE_MINIMUM_POWER,
        GpuPolicy::Auto | GpuPolicy::Adapter(_) => DXGI_GPU_PREFERENCE_UNSPECIFIED,
    };
    let hw: Vec<_> = enumerate(pref)?
        .into_iter()
        .filter(|p| !p.info.software)
        .collect();
    let wanted = match policy {
        GpuPolicy::Adapter(luid) => hw.iter().position(|p| p.info.luid == luid),
        _ => None,
    };
    hw.into_iter()
        .nth(wanted.unwrap_or(0))
        .ok_or_else(|| DXGI_ERROR_NOT_FOUND.into())
}

unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `&mut Vec<HMONITOR>` passed by `monitors`, alive for the call.
    unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(h) };
    true.into()
}

/// Every monitor's resolution (physical pixels), refresh rate and effective DPI.
/// DPI reads 96 unless the process is per-monitor DPI aware.
pub fn monitors() -> Vec<MonitorInfo> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only pushes into `handles`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut handles as *mut _ as isize),
        )
    };
    handles
        .into_iter()
        .filter_map(|h| {
            let mut ex = MONITORINFOEXW::default();
            ex.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            // SAFETY: cbSize says MONITORINFOEXW, so Windows may write the whole struct.
            if !unsafe { GetMonitorInfoW(h, &mut ex as *mut _ as *mut MONITORINFO) }.as_bool() {
                return None;
            }
            let r = ex.monitorInfo.rcMonitor;
            let mut dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            // SAFETY: szDevice is NUL-terminated by GetMonitorInfoW; dm is sized via dmSize.
            let have_mode = unsafe {
                EnumDisplaySettingsW(PCWSTR(ex.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm)
            }
            .as_bool();
            let (mut dx, mut dy) = (96, 96);
            // SAFETY: valid HMONITOR from enumeration; out-pointers are locals.
            let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
            let len = ex.szDevice.iter().position(|c| *c == 0).unwrap_or(32);
            Some(MonitorInfo {
                device: String::from_utf16_lossy(&ex.szDevice[..len]),
                width: if have_mode {
                    dm.dmPelsWidth
                } else {
                    (r.right - r.left) as u32
                },
                height: if have_mode {
                    dm.dmPelsHeight
                } else {
                    (r.bottom - r.top) as u32
                },
                // 0 and 1 mean "hardware default".
                refresh_hz: if have_mode && dm.dmDisplayFrequency > 1 {
                    dm.dmDisplayFrequency
                } else {
                    0
                },
                dpi: dx,
            })
        })
        .collect()
}

/// Battery and battery-saver state; both false when unknown (desktops).
pub fn power() -> Power {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: writes only into the local struct.
    if unsafe { GetSystemPowerStatus(&mut s) }.is_err() {
        return Power::default();
    }
    Power {
        on_battery: s.ACLineStatus == 0,
        battery_saver: s.SystemStatusFlag == 1,
    }
}
