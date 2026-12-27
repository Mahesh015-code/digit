use std::path::Path;

#[derive(Clone, Debug)]
pub struct Gpu {
    pub card: String,
    pub vendor: String,
    pub name: String,
    pub driver: String,
    pub pci: (u32, u32),
}

impl Gpu {
    pub fn kind(&self) -> &'static str {
        match self.pci.0 {
            0x10de => "nvidia",
            0x1002 => "amd",
            0x8086 => "intel",
            _ => "other",
        }
    }
}

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn pci_names(vendor: u32, device: u32) -> (String, String) {
    let text = std::fs::read_to_string("/usr/share/hwdata/pci.ids").unwrap_or_default();
    let v = format!("{vendor:04x}");
    let d = format!("\t{device:04x}");
    let mut vname = String::new();
    let mut inside = false;
    for line in text.lines() {
        if !line.starts_with('\t') && !line.starts_with('#') {
            if inside {
                break;
            }
            if line.starts_with(&v) {
                inside = true;
                vname = line[v.len()..].trim().to_string();
            }
        } else if inside && line.starts_with(&d) && !line.starts_with("\t\t") {
            return (vname, line[d.len()..].trim().to_string());
        }
    }
    (vname, String::new())
}

pub fn gpus() -> Vec<Gpu> {
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else { return Vec::new() };
    let mut out: Vec<Gpu> = Vec::new();
    for e in dir.flatten() {
        let card = e.file_name().to_string_lossy().to_string();
        if !card.starts_with("card") || card.contains('-') {
            continue;
        }
        let dev = e.path().join("device");
        let hex = |f: &str| u32::from_str_radix(read(dev.join(f)).trim_start_matches("0x"), 16).unwrap_or(0);
        let pci = (hex("vendor"), hex("device"));
        if pci.0 == 0 {
            continue;
        }
        let driver = std::fs::read_link(dev.join("driver")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).unwrap_or_else(|| "none".into());
        let (vendor, model) = pci_names(pci.0, pci.1);
        let short = model.split_once('[').and_then(|(_, r)| r.split_once(']')).map(|(m, _)| m.to_string()).unwrap_or(model);
        let vendor = vendor.replace(" Corporation", "").replace(", Inc.", "").replace(" [AMD/ATI]", "");
        out.push(Gpu { card, name: if short.is_empty() { format!("{:04x}:{:04x}", pci.0, pci.1) } else { short }, vendor, driver, pci });
    }
    out.sort_by(|a, b| a.card.cmp(&b.card));
    out
}
