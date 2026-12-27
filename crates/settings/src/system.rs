use std::collections::HashMap;
use std::path::Path;

pub use kit::gpu::gpus;

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub fn os_release() -> HashMap<String, String> {
    read("/etc/os-release")
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.trim_matches('"').to_string()))
        .collect()
}

pub fn os_name() -> String {
    let os = os_release();
    os.get("PRETTY_NAME").or(os.get("NAME")).cloned().unwrap_or_else(|| "Linux".into())
}

pub fn os_id() -> String {
    os_release().get("ID").cloned().unwrap_or_default()
}

pub fn kernel() -> String {
    read("/proc/sys/kernel/osrelease")
}

pub fn hostname() -> String {
    let h = read("/etc/hostname");
    if h.is_empty() { read("/proc/sys/kernel/hostname") } else { h }
}

pub fn cpu() -> String {
    let info = read("/proc/cpuinfo");
    let model = info.lines().find(|l| l.starts_with("model name")).and_then(|l| l.split_once(':')).map(|(_, v)| v.trim().to_string()).unwrap_or_default();
    let threads = info.lines().filter(|l| l.starts_with("processor")).count();
    if threads > 0 { format!("{model} · {threads} threads") } else { model }
}

pub fn memory() -> (u64, u64) {
    let info = read("/proc/meminfo");
    let kb = |key: &str| info.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()).unwrap_or(0);
    (kb("MemTotal:") * 1024, kb("MemAvailable:") * 1024)
}

pub fn uptime() -> u64 {
    read("/proc/uptime").split_whitespace().next().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) as u64
}

pub fn disk(path: &str) -> Option<(u64, u64)> {
    use gtk::gio::{self, prelude::FileExt};
    let info = gio::File::for_path(path).query_filesystem_info("filesystem::size,filesystem::free", gio::Cancellable::NONE).ok()?;
    Some((info.attribute_uint64("filesystem::size"), info.attribute_uint64("filesystem::free")))
}

pub fn bytes(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < units.len() {
        v /= 1024.0;
        i += 1;
    }
    if i >= 3 { format!("{v:.1} {}", units[i]) } else { format!("{v:.0} {}", units[i]) }
}

pub fn duration(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 { format!("{d}d {h}h") } else if h > 0 { format!("{h}h {m}m") } else { format!("{m}m") }
}

pub fn sound_without_firmware() -> bool {
    let drivers: Vec<String> = std::fs::read_dir("/sys/bus/pci/devices")
        .map(|dir| {
            dir.flatten()
                .filter(|e| read(e.path().join("class")).starts_with("0x04"))
                .filter_map(|e| std::fs::read_link(e.path().join("driver")).ok()?.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect()
        })
        .unwrap_or_default();
    sof_without_card(&drivers, &read("/proc/asound/cards"))
}

fn sof_without_card(drivers: &[String], cards: &str) -> bool {
    drivers.iter().any(|d| d.starts_with("sof-audio") || d.starts_with("snd_sof")) && !cards.lines().any(|l| l.contains("sof"))
}

pub fn nvidia_loaded() -> Option<(String, bool)> {
    let version = read("/sys/module/nvidia/version");
    if version.is_empty() {
        return None;
    }
    let open = read("/proc/driver/nvidia/version").contains("Open Kernel Module");
    Some((version, open))
}

#[cfg(test)]
mod tests {
    use super::sof_without_card;

    #[test]
    fn a_sof_chip_without_its_card_needs_firmware() {
        let sof = ["sof-audio-pci-intel-cnl".to_string()];
        assert!(sof_without_card(&sof, "--- no soundcards ---"));
        assert!(!sof_without_card(&sof, " 0 [sofhdadsp      ]: sof-hda-dsp - sof-hda-dsp\n"));
        let hda = ["snd_hda_intel".to_string()];
        assert!(!sof_without_card(&hda, "--- no soundcards ---"));
        assert!(!sof_without_card(&[], ""));
    }
}
