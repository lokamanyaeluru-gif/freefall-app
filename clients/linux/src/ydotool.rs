//! Wayland drive-mode input through ydotool and Hyprland's cursor dispatcher.
//!
//! Hyprland's portal has no RemoteDesktop backend on this system, so pointer
//! and keyboard input go through ydotoold (uinput) and `hyprctl eval` moves
//! the pointer to absolute screen points. The stop key is a Hyprland binding
//! that touches /tmp/freefall-stop; portal_dbus watches that file.

use std::process::Command;

use freefall_client_core::backend::Input;
use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;

use crate::input::{self, Op};

pub struct YdotoolInput {
    held_keys: Vec<u16>,
    held_buttons: Vec<u8>,
}

impl YdotoolInput {
    pub fn new() -> Result<Self, String> {
        for tool in ["ydotool", "hyprctl"] {
            let ok = Command::new("sh")
                .arg("-c")
                .arg(format!("command -v {tool}"))
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if !ok {
                return Err(format!("drive mode on Wayland needs {tool} in PATH"));
            }
        }
        Ok(YdotoolInput {
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
        })
    }

    fn run(program: &str, args: &[String]) -> Result<(), String> {
        let out = Command::new(program)
            .args(args)
            .output()
            .map_err(|e| format!("{program}: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("{program} failed: {err}"))
    }

    fn move_cursor(x: f64, y: f64) -> Result<(), String> {
        let expr = format!(
            "hl.dispatch(hl.dsp.cursor.move({{x={}, y={}}}))",
            x.round() as i64,
            y.round() as i64
        );
        Self::run("hyprctl", &["eval".into(), expr])
    }

    fn flush_keys(pending: &mut Vec<String>) -> Result<(), String> {
        if pending.is_empty() {
            return Ok(());
        }
        let mut args = vec!["key".to_string(), "-d".to_string(), "4".to_string()];
        args.append(pending);
        Self::run("ydotool", &args)
    }
}

fn letter_code(c: char) -> u16 {
    match c {
        'a' => 30,
        'b' => 48,
        'c' => 46,
        'd' => 32,
        'e' => 18,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'i' => 23,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        'm' => 50,
        'n' => 49,
        'o' => 24,
        'p' => 25,
        'q' => 16,
        'r' => 19,
        's' => 31,
        't' => 20,
        'u' => 22,
        'v' => 47,
        'w' => 17,
        'x' => 45,
        'y' => 21,
        'z' => 44,
        _ => 0,
    }
}

/// X keysym to Linux evdev keycode, plus whether Shift is needed.
fn key_for(keysym: u32) -> Result<(u16, bool), String> {
    let named: &[(u32, u16)] = &[
        (0xff08, 14),
        (0xff09, 15),
        (0xff0d, 28),
        (0xff1b, 1),
        (0xffff, 111),
        (0xff50, 102),
        (0xff51, 105),
        (0xff52, 103),
        (0xff53, 106),
        (0xff54, 108),
        (0xff55, 104),
        (0xff56, 109),
        (0xff57, 107),
        (0xff63, 110),
        (0xffe5, 58),
        (0xffe1, 42),
        (0xffe2, 54),
        (0xffe3, 29),
        (0xffe4, 97),
        (0xffe9, 56),
        (0xffea, 100),
        (0xffeb, 125),
        (0xffec, 126),
        (0x1008ff12, 113),
        (0x1008ff11, 114),
        (0x1008ff13, 115),
    ];
    if let Some((_, code)) = named.iter().find(|(sym, _)| *sym == keysym) {
        return Ok((*code, false));
    }
    if (0xffbe..=0xffc9).contains(&keysym) {
        const F: [u16; 12] = [59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88];
        return Ok((F[(keysym - 0xffbe) as usize], false));
    }
    let c = if keysym >= 0x0100_0000 {
        char::from_u32(keysym - 0x0100_0000)
            .ok_or_else(|| "bad_command: unsupported character".to_string())?
    } else if keysym <= 0xff {
        char::from_u32(keysym).ok_or_else(|| "bad_command: unsupported key".to_string())?
    } else {
        return Err(format!(
            "bad_command: unsupported key in Wayland drive mode ({keysym:#x})"
        ));
    };
    let (code, shift) = match c {
        'a'..='z' => (letter_code(c), false),
        'A'..='Z' => (letter_code(c.to_ascii_lowercase()), true),
        '1'..='9' => (2 + (c as u16 - '1' as u16), false),
        '0' => (11, false),
        ' ' => (57, false),
        '\n' => (28, false),
        '\t' => (15, false),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        '\\' => (43, false),
        '|' => (43, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        _ => {
            return Err(format!(
                "bad_command: character {c:?} is not supported in Wayland drive mode"
            ));
        }
    };
    Ok((code, shift))
}

impl Input for YdotoolInput {
    fn name(&self) -> &'static str {
        "ydotool"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if mode != Mode::Drive {
            return input::ElementsOnly.post(events, mode, target);
        }
        let ops = input::ops(events)?;
        let mut pending: Vec<String> = Vec::new();
        let mut i = 0;
        while i < ops.len() {
            match &ops[i] {
                Op::Motion { x, y } => {
                    Self::flush_keys(&mut pending)?;
                    Self::move_cursor(*x, *y)?;
                }
                Op::Button { button, press } => {
                    Self::flush_keys(&mut pending)?;
                    let idx: u8 = match button {
                        Button::Left => 0,
                        Button::Right => 1,
                        Button::Middle => 2,
                    };
                    // A click is a press right before its release: ydotool does
                    // both in one call (0xC0|idx = down + up), half the process
                    // starts and one fewer wake-up for every click.
                    if *press {
                        if let Some(Op::Button { button: next, press: false }) = ops.get(i + 1) {
                            if next == button {
                                Self::run("ydotool", &["click".into(), format!("0x{:02x}", 0xc0 | idx)])?;
                                i += 2;
                                continue;
                            }
                        }
                    }
                    let code = if *press { 0x40 | idx } else { 0x80 | idx };
                    Self::run("ydotool", &["click".into(), format!("0x{code:02x}")])?;
                    if *press {
                        if !self.held_buttons.contains(&idx) {
                            self.held_buttons.push(idx);
                        }
                    } else {
                        self.held_buttons.retain(|b| *b != idx);
                    }
                }
                Op::Scroll { x_button, count } => {
                    Self::flush_keys(&mut pending)?;
                    let (dx, dy): (i64, i64) = match *x_button {
                        4 => (0, *count as i64),
                        5 => (0, -(*count as i64)),
                        6 => (-(*count as i64), 0),
                        _ => (*count as i64, 0),
                    };
                    Self::run(
                        "ydotool",
                        &[
                            "mousemove".into(),
                            "--wheel".into(),
                            "-x".into(),
                            dx.to_string(),
                            "-y".into(),
                            dy.to_string(),
                        ],
                    )?;
                }
                Op::Key { keysym, press } => {
                    let (code, shift) = key_for(*keysym)?;
                    if *press {
                        if shift {
                            pending.push("42:1".into());
                        }
                        pending.push(format!("{code}:1"));
                        if !self.held_keys.contains(&code) {
                            self.held_keys.push(code);
                        }
                    } else {
                        pending.push(format!("{code}:0"));
                        if shift {
                            pending.push("42:0".into());
                        }
                        self.held_keys.retain(|k| *k != code);
                    }
                }
                Op::Sleep { ms } => {
                    Self::flush_keys(&mut pending)?;
                    std::thread::sleep(std::time::Duration::from_millis(*ms));
                }
            }
            i += 1;
        }
        Self::flush_keys(&mut pending)?;
        Ok("hid-events")
    }

    fn open(&self, name: &str) -> Result<String, String> {
        input::open_app(name)
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        let mut released = Vec::new();
        if !self.held_keys.is_empty() {
            let mut args = vec!["key".to_string()];
            for code in self.held_keys.drain(..) {
                args.push(format!("{code}:0"));
                released.push(format!("key {code}"));
            }
            Self::run("ydotool", &args)?;
        }
        for idx in self.held_buttons.drain(..) {
            let code = 0x80 | idx;
            Self::run("ydotool", &["click".into(), format!("0x{code:02x}")])?;
            released.push(format!("button {idx}"));
        }
        Ok(released)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysym_to_evdev_mapping() {
        assert_eq!(key_for(0x61).unwrap(), (30, false)); // a
        assert_eq!(key_for(0x41).unwrap(), (30, true)); // A
        assert_eq!(key_for(0x21).unwrap(), (2, true)); // !
        assert_eq!(key_for(0x2f).unwrap(), (53, false)); // /
        assert_eq!(key_for(0xff0d).unwrap(), (28, false)); // return
        assert_eq!(key_for(0xffe3).unwrap(), (29, false)); // ctrl
        assert!(key_for(0x0100_20ac).is_err()); // unsupported unicode
    }
}
