//! How much memory to give an instance: a suggestion from its mod count and
//! this computer's RAM, shown next to the memory setting.

use anyhow::Result;
use serde::Serialize;

use crate::{instances, mods, shaders, Launcher};

/// More than this rarely helps Minecraft, and very large heaps can make the
/// garbage collector stutter.
const USEFUL_MAX_MB: u64 = 12 * 1024;
/// The least Minecraft should get.
const FLOOR_MB: u64 = 2048;

#[derive(Debug, Clone, Serialize)]
pub struct Advice {
    /// This computer's RAM, if it could be read.
    pub total_mb: Option<u64>,
    /// Mods that are turned on.
    pub mods: usize,
    /// A shader loader (Iris, Oculus, OptiFine) is installed; shaders need more.
    pub shaders: bool,
    /// What we'd set.
    pub recommended_mb: u64,
    /// The most to give without starving the rest of the computer.
    pub max_mb: Option<u64>,
}

pub async fn advise(l: &Launcher, instance_id: &str) -> Result<Advice> {
    instances::get(l, instance_id).await?;
    let on: Vec<_> = mods::list(l, instance_id).await.unwrap_or_default().into_iter().filter(|m| m.enabled).collect();
    let mods = on.len();
    let shaders = on.iter().any(|m| m.mod_id.as_deref().is_some_and(|id| shaders::SHADER_LOADER_MOD_IDS.contains(&id)));
    let total_mb = tokio::task::spawn_blocking(total_ram_mb).await.ok().flatten();
    Ok(compute(mods, shaders, total_mb))
}

/// The rule, apart from looking things up, so it can be tested.
pub fn compute(mods: usize, shaders: bool, total_mb: Option<u64>) -> Advice {
    let for_mods: u64 = match mods {
        0 => 3072,
        1..=40 => 4096,
        41..=100 => 6144,
        101..=200 => 8192,
        _ => 10240,
    };
    let want = (for_mods + if shaders { 1024 } else { 0 }).min(USEFUL_MAX_MB);
    // Leave the system at least 4 GB, or a quarter of a big machine.
    let max_mb = total_mb.map(|t| {
        let keep = (t / 4).max(4096);
        round_down(t.saturating_sub(keep)).max(FLOOR_MB)
    });
    let recommended_mb = match max_mb {
        Some(m) => want.min(m),
        None => want,
    }
    .max(FLOOR_MB);
    Advice { total_mb, mods, shaders, recommended_mb, max_mb }
}

/// To a whole 512 MB step, like the memory field.
fn round_down(mb: u64) -> u64 {
    mb / 512 * 512
}

/// Physical memory in MB.
pub fn total_ram_mb() -> Option<u64> {
    total_ram_bytes().map(|b| b / 1024 / 1024).filter(|&m| m > 0)
}

#[cfg(windows)]
fn total_ram_bytes() -> Option<u64> {
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
    let mut s = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    // SAFETY: the struct matches MEMORYSTATUSEX and its length field is set, as the call requires.
    let ok = unsafe { GlobalMemoryStatusEx(&mut s) };
    (ok != 0).then_some(s.total_phys)
}

#[cfg(target_os = "linux")]
fn total_ram_bytes() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

#[cfg(target_os = "macos")]
fn total_ram_bytes() -> Option<u64> {
    let out = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn total_ram_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn more_mods_more_memory() {
        let gb16 = Some(16384);
        assert_eq!(compute(0, false, gb16).recommended_mb, 3072);
        assert_eq!(compute(30, false, gb16).recommended_mb, 4096);
        assert_eq!(compute(80, false, gb16).recommended_mb, 6144);
        assert_eq!(compute(150, true, gb16).recommended_mb, 9216);
        assert_eq!(compute(400, true, gb16).recommended_mb, 11264);
        assert_eq!(compute(400, true, Some(65536)).recommended_mb, 11264);
        assert!(compute(400, true, Some(65536)).recommended_mb <= USEFUL_MAX_MB);
    }

    #[test]
    fn leaves_room_for_the_computer() {
        // 8 GB: keep 4 GB for the system.
        let a = compute(150, false, Some(8192));
        assert_eq!((a.max_mb, a.recommended_mb), (Some(4096), 4096));
        // 32 GB: keep a quarter.
        assert_eq!(compute(0, false, Some(32768)).max_mb, Some(24576));
        // A tiny machine still gets the floor.
        assert_eq!(compute(10, false, Some(4096)).recommended_mb, FLOOR_MB);
        // Unknown RAM: just the mod rule.
        assert_eq!(compute(80, false, None).max_mb, None);
    }

    #[test]
    fn reads_this_computers_ram() {
        let mb = total_ram_mb().expect("RAM should be readable here");
        assert!(mb >= 1024, "{mb} MB");
    }
}
