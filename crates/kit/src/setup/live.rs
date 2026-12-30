//! Only an explicit Settings edit may change a compositor started outside
//! Digit. Never install our startup config or replace the user's files.
use super::{Kind, session};
use crate::{hyprconf, keybinds::Bind, niriconf, winrules};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy)]
pub(crate) enum Selection<'a> {
    All,
    Edited(&'a [String]),
}

impl Selection<'_> {
    pub(crate) fn has(self, key: &str) -> bool {
        let Self::Edited(keys) = self else { return true };
        // Some controls supply different fields of a single compositor option.
        let related: &[&str] = match key {
            "hypr_layout_switch" | "hypr_caps" => &["hypr_caps", "hypr_layout_switch"],
            "hypr_shadow" | "hypr_shadow_size" => &["hypr_shadow", "hypr_shadow_size", "reduced_effects"],
            "hypr_blur" | "hypr_blur_strength" => &["hypr_blur", "hypr_blur_strength", "reduced_effects"],
            "compositor_motion" | "niri_motion" => &["compositor_motion", "reduce_motion", "niri_motion"],
            "border_color" => &["ui_accent"],
            "cursor_theme" => &["cursor_size"],
            _ => &[],
        };
        keys.iter().any(|k| k == key || related.contains(&k.as_str()))
    }
}

pub fn apply_shortcuts(previous: &[Bind]) -> Result<(), String> {
    if super::installed() { return super::apply(); }
    let now = super::shortcuts();
    let mut keys: Vec<_> = previous.iter().filter(|b| !now.contains(b))
        .chain(now.iter().filter(|b| !previous.contains(b)))
        .map(|b| format!("shortcut.{}", b.id)).collect();
    keys.sort();
    keys.dedup();
    apply_edit(&keys)
}

fn shortcuts(edit: Selection) -> Vec<Bind> {
    super::shortcuts().into_iter().filter(|b| edit.has(&format!("shortcut.{}", b.id))).collect()
}

pub fn apply_edit(keys: &[String]) -> Result<(), String> {
    if keys.is_empty() { return Ok(()); }
    if super::installed() { return super::apply(); }
    // Several slider saves may be in flight. Read preferences after taking
    // the lock so the last edit wins and niri retains earlier edits.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !crate::prefs::usable() { return Err("Could not read Digit preferences".into()); }
    crate::motion::refresh();
    crate::effects::invalidate();
    let prefs = crate::prefs::read();
    match super::kind() {
        Some(Kind::Hyprland) => hyprland(&prefs, keys),
        Some(Kind::Niri) if keys.iter().any(|k| !matches!(k.as_str(), "nvidia_env" | "theme_qt" | "terminal" | "spaces_always")) => niri(&prefs, keys),
        _ => Ok(()),
    }
}

// Keep handles only for rules added by Settings. Editing or deleting a rule
// must disable its previous version without reloading the user's config.
fn rules(kind: &str, body: &str) -> String {
    format!(r#"
do
    for _, rule in ipairs(digit_{kind} or {{}}) do rule:set_enabled(false) end
    digit_{kind} = {{}}
    local function add(spec)
        table.insert(digit_{kind}, hl.{kind}(spec))
    end
    local hl = {{ {kind} = add }}
    {body}
end
"#)
}

fn hyprland(prefs: &toml::Table, keys: &[String]) -> Result<(), String> {
    let edit = Selection::Edited(keys);
    let mut lua = hyprconf::settings(prefs, crate::motion::reduced(), crate::effects::reduced(), edit);
    if edit.has("window_rules") {
        lua.push_str(&rules("window_rule", &winrules::lua(&winrules::read(prefs))));
    }
    if ["spaces_always", "hypr_workspace_layouts", "monitor_workspaces", "primary_monitor"].iter().any(|k| edit.has(k)) {
        lua.push_str(&rules("workspace_rule", &hyprconf::workspaces(prefs)));
    }
    if edit.has("primary_monitor") {
        let name = crate::prefs::text(prefs, "primary_monitor", "");
        let mut cmd = Command::new("xrandr");
        if name.is_empty() { cmd.arg("--noprimary"); } else { cmd.args(["--output", &name, "--primary"]); }
        let _ = cmd.status();
    }
    if keys.iter().any(|k| k.starts_with("shortcut.")) {
        // Only remove combinations installed by a previous live edit.
        lua.push_str("digit_keys = digit_keys or {}\n");
        for key in keys {
            let id = hyprconf::lua_str(key);
            lua.push_str(&format!("for _, k in ipairs(digit_keys[{id}] or {{}}) do hl.unbind(k) end\ndigit_keys[{id}] = {{}}\n"));
        }
        let binds = shortcuts(edit);
        for bind in &binds {
            let id = hyprconf::lua_str(&format!("shortcut.{}", bind.id));
            let combos: &[&str] = if crate::keybinds::super_alone(&bind.keys) { &["Super_L", "Super_R"] } else { &[&bind.keys] };
            for combo in combos {
                lua.push_str(&format!("table.insert(digit_keys[{id}], {})\n", hyprconf::lua_str(combo)));
            }
        }
        if !binds.is_empty() { lua.push_str(&hyprconf::render_keybinds(&binds)); }
    }
    if edit.has("cursor_theme") { crate::cursors::apply_live(); }
    hyprconf::eval(&lua)
}

fn niri_runtime_config() -> Option<PathBuf> {
    let socket = std::env::var_os("NIRI_SOCKET")?;
    let name = Path::new(&socket).file_name()?;
    Some(gtk::glib::user_runtime_dir().join("digit").join(name).join("settings.kdl"))
}

// Remember edits across Settings restarts, scoped to one compositor instance.
fn niri_keys(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).ok()
        .and_then(|s| serde_json::from_str(s.lines().next()?.strip_prefix("// ")?).ok()).unwrap_or_default()
}

/// Free placement and its snap shortcuts are opt-in outside the Digit session.
pub fn manages_niri_windows() -> bool {
    niriconf::installed() || niri_runtime_config().is_some_and(|p| niri_keys(&p).iter().any(|k| k == "window_mode"))
}

fn niri(prefs: &toml::Table, keys: &[String]) -> Result<(), String> {
    let config = session::niri_config();
    if !config.is_file() { return Err("Could not locate the active niri config".into()); }
    let path = niri_runtime_config().ok_or("Invalid niri socket")?;
    let mut all = niri_keys(&path);
    for key in keys {
        if !all.contains(key) { all.push(key.clone()); }
    }
    let edit = Selection::Edited(&all);
    let include = |path: &Path| format!("include {}\n", niriconf::kdl_str(&path.to_string_lossy()));
    let mut kdl = format!("// {}\n", serde_json::to_string(&all).unwrap());
    // Output matching uses the first declaration. All other edits go after
    // the personal config, so the user's unrelated settings keep working.
    if edit.has("primary_monitor") || edit.has("outputs") {
        let outputs = if edit.has("outputs") {
            std::fs::read_to_string(niriconf::niri().join("digit-outputs.kdl")).map_err(|e| e.to_string())?
        } else { String::new() };
        kdl.push_str(&niriconf::primary(prefs, &outputs));
    }
    kdl.push_str(&include(&config));
    kdl.push_str(&niriconf::settings(prefs, crate::motion::reduced(), crate::effects::reduced(), edit));
    if edit.has("window_rules") { kdl.push_str(&winrules::kdl(&winrules::read(prefs))); }
    if edit.has("window_mode") { kdl.push_str(&include(&niriconf::niri().join("digit-windows.kdl"))); }
    if all.iter().any(|k| k.starts_with("shortcut.")) {
        kdl.push_str(&niriconf::render_keybinds(&shortcuts(edit)));
    }
    // Validate before replacing the watched file.
    let candidate = path.with_file_name("candidate.kdl");
    let run = |args: &[&str], file: &Path| -> Result<(), String> {
        let out = Command::new("niri").args(args).arg(file).output().map_err(|e| e.to_string())?;
        if out.status.success() { return Ok(()); }
        Err(format!("niri refused the change: {}", String::from_utf8_lossy(&out.stderr).trim()))
    };
    crate::atomic::write_mode(&candidate, kdl.as_bytes(), 0o600).map_err(|e| e.to_string())?;
    run(&["validate", "-c"], &candidate)?;
    let old = std::fs::read(&path).ok();
    std::fs::rename(candidate, &path).map_err(|e| e.to_string())?;
    if let Err(error) = run(&["msg", "action", "load-config-file", "--path"], &path) {
        match old {
            Some(bytes) => crate::atomic::write_mode(&path, &bytes, 0o600),
            None => std::fs::remove_file(&path),
        }.map_err(|e| format!("{error}. Could not restore the previous config: {e}"))?;
        return Err(error);
    }
    Ok(())
}
