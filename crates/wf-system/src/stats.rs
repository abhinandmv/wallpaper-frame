//! Live system readings for desktop widgets: CPU, memory, network speed and battery.
//!
//! No thread and no timer: the caller polls [`Sampler::sample`] while a widget is visible.

use std::time::{Duration, Instant};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

/// Which readings to take; anything not wanted is not read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Want {
    pub cpu: bool,
    pub memory: bool,
    pub network: bool,
    pub battery: bool,
}

/// One set of readings. `None`: not wanted, not readable, or no earlier sample to compare with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readings {
    /// Overall CPU usage, 0..=100.
    pub cpu: Option<f32>,
    pub memory: Option<Memory>,
    pub network: Option<Network>,
    pub battery: Option<Battery>,
}

/// Physical memory in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    /// 0..=100.
    pub percent: u32,
    pub used_bytes: u64,
    pub total_bytes: u64,
}

/// Bytes per second over all counted interfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Network {
    pub download: f64,
    pub upload: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Battery {
    /// A desktop PC, or a battery whose charge Windows cannot tell.
    Absent,
    Present {
        /// 0..=100.
        percent: u8,
        charging: bool,
        plugged_in: bool,
    },
}

/// Cumulative (idle, kernel, user) CPU time; kernel time includes idle time.
type CpuTimes = (u64, u64, u64);

/// Cumulative byte counters of one interface.
#[derive(Clone, Copy)]
struct Counters {
    luid: u64,
    received: u64,
    sent: u64,
}

/// Takes readings on demand; keeps only the previous CPU and network counters.
#[derive(Default)]
pub struct Sampler {
    cpu: Option<CpuTimes>,
    network: Option<(Instant, Vec<Counters>)>,
}

impl Sampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads what `want` asks for. CPU and network cover the time since the previous call, so
    /// they are `None` on the first call and after a call that did not want them.
    pub fn sample(&mut self, want: Want) -> Readings {
        let cpu = want.cpu.then(cpu_times).flatten();
        let network = want.network.then(interfaces).flatten().map(|now| (Instant::now(), now));
        let readings = Readings {
            cpu: self.cpu.zip(cpu).and_then(|(before, now)| cpu_percent(before, now)),
            memory: want.memory.then(memory).flatten(),
            network: match (&self.network, &network) {
                (Some((t0, before)), Some((t1, now))) => network_rate(before, now, *t1 - *t0),
                _ => None,
            },
            battery: want.battery.then(battery).flatten(),
        };
        self.cpu = cpu;
        self.network = network;
        readings
    }
}

/// Busy share between two snapshots; `None` when no time passed or a counter went backwards.
fn cpu_percent(before: CpuTimes, now: CpuTimes) -> Option<f32> {
    let idle = now.0.checked_sub(before.0)?;
    let total = now.1.checked_sub(before.1)? + now.2.checked_sub(before.2)?;
    if total == 0 {
        return None;
    }
    // The counters are not read atomically: idle can come out slightly above the total.
    Some((total.saturating_sub(idle) as f64 / total as f64 * 100.0) as f32)
}

/// Total speed of the interfaces present in both snapshots, so one that just appeared does not
/// add its lifetime total; `None` when no time passed.
fn network_rate(before: &[Counters], now: &[Counters], elapsed: Duration) -> Option<Network> {
    if elapsed.is_zero() {
        return None;
    }
    let mut sum = Network::default();
    for n in now {
        if let Some(b) = before.iter().find(|b| b.luid == n.luid) {
            sum.download += rate(b.received, n.received, elapsed);
            sum.upload += rate(b.sent, n.sent, elapsed);
        }
    }
    Some(sum)
}

/// Bytes per second; 0 for a counter that went backwards (reset). `elapsed` must not be zero.
fn rate(before: u64, now: u64, elapsed: Duration) -> f64 {
    now.saturating_sub(before) as f64 / elapsed.as_secs_f64()
}

/// Whether an interface's traffic counts, from its `InterfaceAndOperStatusFlags`.
///
/// Only hardware interfaces (bit 0) that are not filters (bit 1). Windows lists one connection
/// many times: every filter bound to an adapter repeats its counters, and VPN, tunnel and virtual
/// switch traffic leaves through a physical adapter that already counts it. Loopback is not
/// hardware either.
fn counts(flags: u8) -> bool {
    flags & 0b11 == 0b01
}

fn decode_battery(ac_line: u8, flag: u8, percent: u8) -> Battery {
    // Flag 255 means "unknown", not every bit set.
    let has = |bit: u8| flag != 255 && flag & bit != 0;
    if has(128) || percent == 255 {
        return Battery::Absent;
    }
    Battery::Present {
        percent: percent.min(100),
        charging: has(8),
        plugged_in: ac_line == 1,
    }
}

fn cpu_times() -> Option<CpuTimes> {
    let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
    // SAFETY: writes only into the three local structs.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Some((ticks(idle), ticks(kernel), ticks(user)))
}

fn memory() -> Option<Memory> {
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `m` is a valid, writable MEMORYSTATUSEX with dwLength set.
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some(Memory {
        percent: m.dwMemoryLoad,
        used_bytes: m.ullTotalPhys.saturating_sub(m.ullAvailPhys),
        total_bytes: m.ullTotalPhys,
    })
}

/// Counters of the interfaces that are up and [count](counts).
fn interfaces() -> Option<Vec<Counters>> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: on success `table` receives a table that is freed below.
    unsafe { GetIfTable2(&mut table) }.ok().ok()?;
    // SAFETY: the table holds NumEntries rows starting at `Table`; the pointer to them is taken
    // without a reference to the one-element array, and the rows are not used after the free.
    let rows = unsafe {
        let first = (&raw const (*table).Table).cast::<MIB_IF_ROW2>();
        std::slice::from_raw_parts(first, (*table).NumEntries as usize)
    };
    let list = rows
        .iter()
        .filter(|r| {
            r.OperStatus == IfOperStatusUp && counts(r.InterfaceAndOperStatusFlags._bitfield)
        })
        .map(|r| Counters {
            // SAFETY: every bit pattern of the LUID union is a valid u64.
            luid: unsafe { r.InterfaceLuid.Value },
            received: r.InOctets,
            sent: r.OutOctets,
        })
        .collect();
    // SAFETY: `table` came from GetIfTable2 and is freed once.
    unsafe { FreeMibTable(table.cast()) };
    Some(list)
}

fn battery() -> Option<Battery> {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: writes only into the local struct.
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    Some(decode_battery(s.ACLineStatus, s.BatteryFlag, s.BatteryLifePercent))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Want = Want { cpu: true, memory: true, network: true, battery: true };
    const SECOND: Duration = Duration::from_secs(1);

    fn nic(luid: u64, received: u64, sent: u64) -> Counters {
        Counters { luid, received, sent }
    }

    #[test]
    fn cpu_percent_from_deltas() {
        // 100 ticks passed (80 kernel including 75 idle, 20 user): 25 busy.
        assert_eq!(cpu_percent((10, 20, 30), (85, 100, 50)), Some(25.0));
        assert_eq!(cpu_percent((0, 0, 0), (100, 100, 0)), Some(0.0));
        assert_eq!(cpu_percent((0, 0, 0), (0, 40, 60)), Some(100.0));
        assert_eq!(cpu_percent((0, 0, 0), (101, 100, 0)), Some(0.0), "idle above total");
        assert_eq!(cpu_percent((5, 5, 5), (5, 5, 5)), None, "no time passed");
        assert_eq!(cpu_percent((5, 5, 5), (6, 4, 9)), None, "went backwards");
    }

    #[test]
    fn network_rate_uses_elapsed_time_and_sums() {
        let before = [nic(1, 1000, 100), nic(2, 0, 0)];
        let now = [nic(2, 500, 50), nic(1, 3000, 300)];
        let rate = network_rate(&before, &now, SECOND * 2).unwrap();
        assert_eq!(rate, Network { download: 1250.0, upload: 125.0 });
        assert_eq!(network_rate(&before, &now, Duration::ZERO), None);
    }

    #[test]
    fn network_rate_has_no_spikes() {
        let idle = Some(Network::default());
        let big = nic(1, u64::MAX, u64::MAX);
        assert_eq!(network_rate(&[big], &[nic(1, 5, 5)], SECOND), idle, "reset");
        assert_eq!(network_rate(&[], &[big], SECOND), idle, "appeared");
        assert_eq!(network_rate(&[big], &[], SECOND), idle, "went away");
    }

    #[test]
    fn only_hardware_interfaces_count() {
        assert!(counts(0b0000_0101), "adapter with a connector");
        assert!(!counts(0b0000_0010), "filter");
        assert!(!counts(0b0000_0011), "filter claiming hardware");
        assert!(!counts(0), "loopback, tunnel, virtual");
    }

    #[test]
    fn battery_decoding() {
        let present = |percent, charging, plugged_in| Battery::Present {
            percent,
            charging,
            plugged_in,
        };
        assert_eq!(decode_battery(1, 128, 255), Battery::Absent);
        assert_eq!(decode_battery(1, 128, 100), Battery::Absent);
        assert_eq!(decode_battery(0, 1, 255), Battery::Absent);
        assert_eq!(decode_battery(255, 255, 255), Battery::Absent);
        assert_eq!(decode_battery(0, 1, 80), present(80, false, false));
        assert_eq!(decode_battery(1, 9, 80), present(80, true, true));
        assert_eq!(decode_battery(1, 1, 100), present(100, false, true));
        assert_eq!(decode_battery(0, 255, 50), present(50, false, false), "unknown flag");
    }

    #[test]
    fn real_samples_are_sane() {
        let mut sampler = Sampler::new();
        let first = sampler.sample(ALL);
        assert_eq!((first.cpu, first.network), (None, None));
        std::thread::sleep(Duration::from_millis(200));
        let r = sampler.sample(ALL);
        assert!((0.0..=100.0).contains(&r.cpu.unwrap()));
        let m = r.memory.unwrap();
        assert!(m.percent <= 100 && m.used_bytes <= m.total_bytes && m.total_bytes > 0);
        let n = r.network.unwrap();
        assert!(n.download.is_finite() && n.download >= 0.0);
        assert!(n.upload.is_finite() && n.upload >= 0.0);

        assert_eq!(sampler.sample(Want::default()), Readings::default());
        assert_eq!(sampler.sample(ALL).cpu, None, "baseline dropped while not wanted");
    }
}
