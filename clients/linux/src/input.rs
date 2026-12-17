//! Planned events to Linux input operations, and the background-mode rule.
//!
//! Background mode never touches the pointer or the keyboard: on Linux it
//! acts only through AT-SPI on the bound target's elements (`press #N`,
//! `type #N`, `focus #N`), so coordinate input is refused there. Drive mode
//! posts system input through XTest (X11) or the RemoteDesktop portal
//! (Wayland); both use the operations below.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use freefall_client_core::backend::Input;
use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;

use crate::keysyms;

fn spawn_detached(program: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = if Path::new("/usr/bin/setsid").exists() {
        let mut c = Command::new("setsid");
        c.arg(program);
        c
    } else {
        Command::new(program)
    };
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().map(|_| ()).map_err(|e| format!("open_not_found: {e}"))
}

fn desktop_dirs() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    vec![
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from(format!("{home}/.local/share/applications")),
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
        PathBuf::from(format!("{home}/.local/share/flatpak/exports/share/applications")),
    ]
}

fn find_desktop(target: &str) -> Option<(String, PathBuf, Option<String>)> {
    let want = target.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    let mut best: Option<(i32, String, PathBuf, Option<String>)> = None;
    for dir in desktop_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let path = ent.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let mut name = String::new();
            let mut exec = String::new();
            let mut kind = String::new();
            let mut wm_class = String::new();
            let mut nodisplay = false;
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("Name=") {
                    if name.is_empty() {
                        name = v.trim().to_string();
                    }
                } else if let Some(v) = line.strip_prefix("Exec=") {
                    if exec.is_empty() {
                        exec = v.trim().to_string();
                    }
                } else if let Some(v) = line.strip_prefix("StartupWMClass=") {
                    if wm_class.is_empty() {
                        wm_class = v.trim().to_string();
                    }
                } else if let Some(v) = line.strip_prefix("Type=") {
                    kind = v.trim().to_string();
                } else if line.trim() == "NoDisplay=true" {
                    nodisplay = true;
                }
            }
            if nodisplay || (!kind.is_empty() && kind != "Application") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            let nlow = name.to_lowercase();
            let exe = exec.split_whitespace().next().unwrap_or("").trim_matches('"');
            let exe_base = Path::new(exe)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            let score = if nlow == want || stem == want {
                0
            } else if exe_base == want {
                1
            } else if nlow.starts_with(&want) || stem.starts_with(&want) {
                2
            } else if nlow.contains(&want) {
                3
            } else {
                continue;
            };
            if best.as_ref().map_or(true, |(s, _, _, _)| score < *s) {
                let wm = (!wm_class.is_empty()).then_some(wm_class);
                best = Some((score, name, path, wm));
            }
        }
    }
    best.map(|(_, name, path, wm)| (name, path, wm))
}

fn focus_hyprland_window(target: &str, wm_class: Option<&str>) -> bool {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return false;
    }
    let Ok(out) = Command::new("hyprctl").arg("clients").output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let want = target.trim().to_lowercase();
    let want_wm = wm_class.map(|s| s.trim().to_lowercase());
    let text = String::from_utf8_lossy(&out.stdout);
    let mut cur_addr = String::new();
    let mut cur_ws = String::new();
    let mut cur_class = String::new();
    let mut cur_init_class = String::new();
    let mut matched: Option<(i32, String, String)> = None;

    let check = |addr: &str, ws: &str, cls: &str, icls: &str, best: &mut Option<(i32, String, String)>| {
        if addr.is_empty() {
            return;
        }
        let cl = cls.to_lowercase();
        let icl = icls.to_lowercase();
        let score = if let Some(ref wm) = want_wm
            && (cl == *wm || icl == *wm)
        {
            0
        } else if cl == want || icl == want {
            1
        } else if want.len() >= 3 && (cl.contains(&want) || icl.contains(&want)) {
            2
        } else {
            return;
        };
        if best.as_ref().map_or(true, |(s, _, _)| score < *s) {
            *best = Some((score, addr.to_string(), ws.to_string()));
        }
    };

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Window ") {
            check(&cur_addr, &cur_ws, &cur_class, &cur_init_class, &mut matched);
            cur_addr = rest
                .split_whitespace()
                .next()
                .map(|hex| format!("0x{}", hex.trim_start_matches("0x")))
                .unwrap_or_default();
            cur_ws.clear();
            cur_class.clear();
            cur_init_class.clear();
        } else if let Some(v) = line.trim_start().strip_prefix("workspace:") {
            cur_ws = v.trim().to_string();
        } else if let Some(v) = line.trim_start().strip_prefix("class:") {
            cur_class = v.trim().to_string();
        } else if let Some(v) = line.trim_start().strip_prefix("initialClass:") {
            cur_init_class = v.trim().to_string();
        }
    }
    check(&cur_addr, &cur_ws, &cur_class, &cur_init_class, &mut matched);

    let Some((_, addr, ws)) = matched else {
        return false;
    };
    if ws.contains("special:minimized") {
        let home = std::env::var("HOME").unwrap_or_default();
        let restore = format!("{home}/.local/bin/dock-restore");
        if Path::new(&restore).exists()
            && Command::new(&restore)
                .arg(&addr)
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        {
            return true;
        }
    }
    let expr = format!("hl.dispatch(hl.dsp.focus({{ window = \"address:{addr}\" }}))");
    if Command::new("hyprctl")
        .args(["eval", &expr])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return true;
    }
    Command::new("hyprctl")
        .args(["dispatch", "focuswindow", &format!("address:{addr}")])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn find_in_path(target: &str) -> Option<PathBuf> {
    let want = target.trim().to_lowercase();
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
            if name.to_lowercase() == want && p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Open an app or folder by name on Linux (Drive mode).
pub fn open_app(name: &str) -> Result<String, String> {
    let target = name.trim();
    if target.is_empty() || target.contains('\n') {
        return Err("open_not_found".into());
    }
    let low = target.to_lowercase();
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let url_like = low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with("file://");
    let bare_domain = !url_like
        && !low.contains(char::is_whitespace)
        && low.contains('.')
        && low
            .split('/')
            .next()
            .map(|h| {
                !h.is_empty()
                    && h.contains('.')
                    && h.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':')
            })
            .unwrap_or(false);
    if url_like {
        spawn_detached("xdg-open", &[target])?;
        return Ok(target.to_string());
    }
    if bare_domain {
        let url = format!("https://{target}");
        spawn_detached("xdg-open", &[&url])?;
        return Ok(target.to_string());
    }
    if low == "home" {
        spawn_detached("xdg-open", &[&home])?;
        return Ok(target.to_string());
    }
    let folders = [
        "Desktop", "Documents", "Downloads", "Music", "Pictures", "Public", "Templates", "Videos",
    ];
    if let Some(folder) = folders.iter().find(|f| f.eq_ignore_ascii_case(target)) {
        let path = format!("{home}/{folder}");
        spawn_detached("xdg-open", &[&path])?;
        return Ok(folder.to_string());
    }
    if target.starts_with('/') || target.starts_with("~/") || target == "~" {
        let expanded = if let Some(rest) = target.strip_prefix("~/") {
            format!("{home}/{rest}")
        } else if target == "~" {
            home
        } else {
            target.to_string()
        };
        spawn_detached("xdg-open", &[&expanded])?;
        return Ok(target.to_string());
    }
    if let Some((display, path, wm_class)) = find_desktop(target) {
        if focus_hyprland_window(target, wm_class.as_deref()) {
            return Ok(display);
        }
        let p = path.to_string_lossy().to_string();
        if Command::new("sh")
            .arg("-c")
            .arg("command -v gio")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            spawn_detached("gio", &["launch", &p])?;
        } else {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(target);
            spawn_detached("gtk-launch", &[stem])?;
        }
        return Ok(display);
    }
    if focus_hyprland_window(target, None) {
        return Ok(target.to_string());
    }
    let aliases: &[(&str, &[&str])] = &[
        ("terminal", &["xdg-terminal-exec", "foot", "kitty"]),
        ("console", &["xdg-terminal-exec", "foot", "kitty"]),
        ("file manager", &["xdg-open"]),
        ("files", &["xdg-open"]),
    ];
    for (alias, programs) in aliases {
        if low == *alias {
            for prog in *programs {
                if *prog == "xdg-open" {
                    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
                    spawn_detached("xdg-open", &[&home])?;
                    return Ok(target.to_string());
                }
                if Command::new("sh")
                    .arg("-c")
                    .arg(format!("command -v {prog}"))
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
                {
                    spawn_detached(*prog, &[])?;
                    return Ok(target.to_string());
                }
            }
        }
    }
    if let Some(exe) = find_in_path(target) {
        let p = exe.to_string_lossy().to_string();
        spawn_detached(&p, &[])?;
        return Ok(target.to_string());
    }
    Err("open_not_found".into())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Absolute pointer position in global points (X11 root pixels).
    Motion {
        x: f64,
        y: f64,
    },
    Button {
        button: Button,
        press: bool,
    },
    /// X button 4 to 7, `count` clicks.
    Scroll {
        x_button: u8,
        count: u32,
    },
    Key {
        keysym: u32,
        press: bool,
    },
    Sleep {
        ms: u64,
    },
}

pub fn ops(events: &[PlannedEvent]) -> Result<Vec<Op>, String> {
    let mut out = Vec::new();
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => out.push(Op::Motion { x: *x, y: *y }),
            PlannedEvent::MouseDown { button } => out.push(Op::Button {
                button: *button,
                press: true,
            }),
            PlannedEvent::MouseUp { button } => out.push(Op::Button {
                button: *button,
                press: false,
            }),
            PlannedEvent::Scroll { dx, dy } => {
                for (b, n) in keysyms::scroll_buttons(*dx, *dy) {
                    out.push(Op::Scroll { x_button: b, count: n });
                }
            }
            PlannedEvent::KeyDown { key } => out.push(Op::Key {
                keysym: keysyms::keysym(key)?,
                press: true,
            }),
            PlannedEvent::KeyUp { key } => out.push(Op::Key {
                keysym: keysyms::keysym(key)?,
                press: false,
            }),
            PlannedEvent::Unicode { text } => {
                for c in text.chars() {
                    let keysym = keysyms::char_keysym(c).ok_or("bad_command: control character in text")?;
                    out.push(Op::Key { keysym, press: true });
                    out.push(Op::Key { keysym, press: false });
                }
            }
            PlannedEvent::Sleep { ms } => out.push(Op::Sleep { ms: *ms }),
        }
    }
    Ok(out)
}

pub const BACKGROUND_REFUSAL: &str = "bad_command: background mode on Linux acts on elements only (press #N, type #N, focus #N); pointer and keys need drive mode";

/// Background and dry-run input: posts nothing. Drive mode gets a real backend.
pub struct ElementsOnly;

impl Input for ElementsOnly {
    fn name(&self) -> &'static str {
        "at-spi"
    }
    fn post(
        &mut self,
        _events: &[PlannedEvent],
        mode: Mode,
        _target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => Err(BACKGROUND_REFUSAL.into()),
            Mode::Drive => Err("bad_command: drive mode was not set up for this session".into()),
            Mode::DryRun | Mode::Guide => Err("bad_command: this mode posts nothing".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_to_ops() {
        let ev = vec![
            PlannedEvent::MouseMove { x: 10.5, y: 20.5 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
            PlannedEvent::Scroll { dx: 0, dy: 2 },
            PlannedEvent::KeyDown { key: "ctrl".into() },
            PlannedEvent::KeyUp { key: "ctrl".into() },
            PlannedEvent::Unicode { text: "é\n".into() },
            PlannedEvent::Sleep { ms: 5 },
        ];
        let o = ops(&ev).unwrap();
        assert_eq!(o[0], Op::Motion { x: 10.5, y: 20.5 });
        assert_eq!(o[3], Op::Scroll { x_button: 5, count: 2 });
        assert_eq!(
            o[4],
            Op::Key {
                keysym: 0xffe3,
                press: true
            }
        );
        assert_eq!(
            &o[6..10],
            &[
                Op::Key {
                    keysym: 0xe9,
                    press: true
                },
                Op::Key {
                    keysym: 0xe9,
                    press: false
                },
                Op::Key {
                    keysym: 0xff0d,
                    press: true
                },
                Op::Key {
                    keysym: 0xff0d,
                    press: false
                },
            ]
        );
        assert!(ops(&[PlannedEvent::KeyDown { key: "hyper".into() }]).is_err());
        assert!(ops(&[PlannedEvent::Unicode { text: "\u{7}".into() }]).is_err());
    }

    #[test]
    fn background_never_posts_coordinates() {
        let mut i = ElementsOnly;
        let r = i.post(&[PlannedEvent::MouseMove { x: 1.0, y: 1.0 }], Mode::Background, None);
        assert_eq!(r, Err(BACKGROUND_REFUSAL.into()));
        assert!(i.post(&[], Mode::Guide, None).is_err());
    }
}
