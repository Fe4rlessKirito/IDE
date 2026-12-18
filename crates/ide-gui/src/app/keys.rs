//! Keybinding specs: defaults, parsing/matching, conflict detection and pretty display names.

/// Turn a keybinding spec (`ctrl+shift+s`) into a display label (`Ctrl+Shift+S`)
/// so the Help reference matches any user rebinds.
pub(super) fn pretty_keys(spec: &str) -> String {
    let parts: Vec<String> = spec
        .split('+')
        .map(|part| {
            let lower = part.trim().to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" => "Ctrl".to_string(),
                "shift" => "Shift".to_string(),
                "alt" => "Alt".to_string(),
                "cmd" | "meta" | "win" => "Cmd".to_string(),
                "enter" | "return" => "Enter".to_string(),
                "esc" | "escape" => "Esc".to_string(),
                "space" => "Space".to_string(),
                "tab" => "Tab".to_string(),
                "backspace" => "Backspace".to_string(),
                "delete" | "del" => "Del".to_string(),
                "up" => "↑".to_string(),
                "down" => "↓".to_string(),
                "left" => "←".to_string(),
                "right" => "→".to_string(),
                "" => String::new(),
                single if single.chars().count() == 1 => single.to_uppercase(),
                other => {
                    let mut chars = other.chars();
                    match chars.next() {
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                        None => String::new(),
                    }
                }
            }
        })
        .filter(|part| !part.is_empty())
        .collect();
    parts.join("+")
}

/// Built-in default key spec for an action.
pub(super) fn default_binding(action: &str) -> &'static str {
    match action {
        "save" => "ctrl+s",
        "close" => "ctrl+w",
        "palette" => "ctrl+p",
        "find" => "ctrl+f",
        "send" => "ctrl+enter",
        "terminal" => "ctrl+`",
        _ => "",
    }
}

/// Parse a key spec like `ctrl+shift+p` into `(key, ctrl, shift, alt)`.
pub(super) fn parse_key_spec(spec: &str) -> Option<(egui::Key, bool, bool, bool)> {
    let (mut ctrl, mut shift, mut alt) = (false, false, false);
    let mut key = None;
    for part in spec.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" | "option" => alt = true,
            "" => {}
            other => key = key_from_name(other),
        }
    }
    key.map(|key| (key, ctrl, shift, alt))
}

pub(super) fn key_from_name(name: &str) -> Option<egui::Key> {
    use egui::Key;
    Some(match name {
        "a" => Key::A,
        "b" => Key::B,
        "c" => Key::C,
        "d" => Key::D,
        "e" => Key::E,
        "f" => Key::F,
        "g" => Key::G,
        "h" => Key::H,
        "i" => Key::I,
        "j" => Key::J,
        "k" => Key::K,
        "l" => Key::L,
        "m" => Key::M,
        "n" => Key::N,
        "o" => Key::O,
        "p" => Key::P,
        "q" => Key::Q,
        "r" => Key::R,
        "s" => Key::S,
        "t" => Key::T,
        "u" => Key::U,
        "v" => Key::V,
        "w" => Key::W,
        "x" => Key::X,
        "y" => Key::Y,
        "z" => Key::Z,
        "0" => Key::Num0,
        "1" => Key::Num1,
        "2" => Key::Num2,
        "3" => Key::Num3,
        "4" => Key::Num4,
        "5" => Key::Num5,
        "6" => Key::Num6,
        "7" => Key::Num7,
        "8" => Key::Num8,
        "9" => Key::Num9,
        "enter" | "return" => Key::Enter,
        "`" | "backquote" | "backtick" => Key::Backtick,
        "." | "period" => Key::Period,
        "," | "comma" => Key::Comma,
        "space" => Key::Space,
        "escape" | "esc" => Key::Escape,
        "tab" => Key::Tab,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return None,
    })
}

/// Whether the current input matches a key spec.
pub(super) fn key_spec_matches(ctx: &egui::Context, spec: &str) -> bool {
    let Some((key, ctrl, shift, alt)) = parse_key_spec(spec) else {
        return false;
    };
    ctx.input(|i| {
        i.key_pressed(key)
            && i.modifiers.ctrl == ctrl
            && i.modifiers.shift == shift
            && i.modifiers.alt == alt
    })
}

/// Canonicalise a key spec so `Shift+Ctrl+S` and `ctrl+shift+s` compare equal.
/// Modifiers are lowercased and sorted, then the key name.
pub(super) fn normalize_spec(spec: &str) -> String {
    let mut mods: Vec<String> = Vec::new();
    let mut key = String::new();
    for part in spec.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.push("ctrl".into()),
            "shift" => mods.push("shift".into()),
            "alt" | "option" => mods.push("alt".into()),
            "" => {}
            other => key = other.into(),
        }
    }
    mods.sort();
    mods.dedup();
    if key.is_empty() {
        return String::new();
    }
    mods.push(key);
    mods.join("+")
}

/// Detect shortcut conflicts among `(action, spec)` pairs. Returns one message
/// per shortcut bound to more than one action; empty when all are distinct.
pub(super) fn keybinding_conflicts(effective: &[(&str, &str)]) -> Vec<String> {
    use std::collections::BTreeMap;
    let mut by: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (action, spec) in effective {
        let norm = normalize_spec(spec);
        if norm.is_empty() {
            continue;
        }
        by.entry(norm).or_default().push(action);
    }
    by.into_iter()
        .filter(|(_, actions)| actions.len() > 1)
        .map(|(spec, actions)| {
            format!(
                "{spec} is bound to more than one action: {}",
                actions.join(", ")
            )
        })
        .collect()
}
