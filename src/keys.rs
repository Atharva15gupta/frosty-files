//! The keyboard shortcuts, and what the user changed about them.

use std::collections::BTreeMap;

use eframe::egui::{Context, Event, Key, Modifiers};

/// A command is named by its usual shortcut; those without one have a small letter first.
/// Then what it does, and whether it also works while typing in a text field.
pub const ALL: [(&str, &str, bool); 34] = [
    ("Ctrl T", "New tab", true),
    ("Ctrl W", "Close tab", true),
    ("Alt Left", "Back", true),
    ("Alt Right", "Forward", true),
    ("Alt Up", "Folder above", true),
    ("Ctrl L", "Type a path", true),
    ("Ctrl F", "Filter this folder", true),
    ("Ctrl Shift F", "Search everywhere", true),
    ("F5", "Refresh", true),
    ("Ctrl 1", "List", true),
    ("Ctrl 2", "Grid with pictures", true),
    ("Ctrl 3", "Columns", true),
    ("Ctrl \\", "Two folders", true),
    ("F6", "Go to the other side", true),
    ("Ctrl H", "Hidden files", true),
    ("Ctrl D", "Dark mode", true),
    ("Ctrl Shift N", "New folder", true),
    ("Ctrl Shift C", "Copy as path", false),
    ("F2", "Rename", false),
    ("Del", "Move to Recycle Bin", false),
    ("Alt Enter", "Properties", false),
    ("Ctrl Z", "Undo", false),
    ("Ctrl Y", "Redo", false),
    ("new file", "New file", false),
    ("terminal", "Terminal here", false),
    ("zip", "Zip", false),
    ("7z", "Make a 7z", false),
    ("unzip", "Unzip here", false),
    ("note", "Note", false),
    ("copy across", "Copy to other side", false),
    ("move across", "Move to other side", false),
    ("space", "What takes up space", false),
    ("small rows", "Small rows", false),
    ("windows menu", "Windows menu", false),
];

/// These always do the same.
const FIXED: [&str; 8] = ["Ctrl C", "Ctrl X", "Ctrl V", "Ctrl A", "Ctrl Tab", "Ctrl Shift Tab", "Ctrl Shift Z", "Alt D"];

pub type Changed = BTreeMap<String, String>;

pub fn read(text: &str) -> Option<(Modifiers, Key)> {
    let (mut held, mut key) = (Modifiers::NONE, None);
    for word in text.split(' ') {
        match word {
            "Ctrl" => held.ctrl = true,
            "Shift" => held.shift = true,
            "Alt" => held.alt = true,
            "Del" => key = Some(Key::Delete),
            _ => key = Some(Key::from_name(word)?),
        }
    }
    Some((held, key?))
}

fn write(held: Modifiers, key: Key) -> String {
    let sign = key.symbol_or_name();
    let name = if key == Key::Delete { "Del" } else if sign.len() == 1 && sign.is_ascii() { sign } else { key.name() };
    [(held.ctrl, "Ctrl "), (held.shift, "Shift "), (held.alt, "Alt ")].iter().filter(|m| m.0).map(|m| m.1).collect::<String>() + name
}

/// The shortcut a command has now; empty for none.
pub fn of<'a>(changed: &'a Changed, command: &'a str) -> &'a str {
    let usual = if command.starts_with(|c: char| c.is_ascii_uppercase()) { command } else { "" };
    changed.get(command).map_or(usual, |k| k)
}

/// Was exactly this shortcut pressed? Then nothing else gets it.
pub fn hit(ctx: &Context, shortcut: &str) -> bool {
    let Some((held, wanted)) = read(shortcut) else { return false };
    ctx.input_mut(|i| {
        let same = |m: &Modifiers| (m.ctrl, m.shift, m.alt) == (held.ctrl, held.shift, held.alt);
        let before = i.events.len();
        i.events.retain(|e| !matches!(e, Event::Key { key, pressed: true, modifiers, .. } if *key == wanted && same(modifiers)));
        let hit = i.events.len() < before;
        if hit {
            i.events.retain(|e| !matches!(e, Event::Text(_)));
        }
        hit
    })
}

/// What was pressed just now, for choosing a shortcut.
pub fn pressed(ctx: &Context) -> Option<(Modifiers, Key)> {
    ctx.input_mut(|i| {
        let found = i.events.iter().find_map(|e| match e {
            Event::Key { key, pressed: true, modifiers, .. } => Some((*modifiers, *key)),
            // These come as events of their own.
            Event::Copy => Some((Modifiers::CTRL, Key::C)),
            Event::Cut => Some((Modifiers::CTRL, Key::X)),
            Event::Paste(_) => Some((Modifiers::CTRL, Key::V)),
            _ => None,
        });
        i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)));
        found
    })
}

/// Gives a command another shortcut, or says why not.
pub fn change(changed: &mut Changed, command: &str, held: Modifiers, key: Key) -> Result<(), String> {
    let new = write(held, key);
    let alone = matches!(key, Key::Delete | Key::Insert) || matches!(key.name().strip_prefix('F'), Some(n) if n.parse::<u8>().is_ok());
    if !held.ctrl && !held.alt && !alone {
        return Err(format!("{new} needs Ctrl or Alt with it"));
    }
    if FIXED.contains(&&*new) || (held.alt && key == Key::F4) {
        return Err(format!("{new} can't be changed"));
    }
    if let Some((_, label, _)) = ALL.iter().find(|c| c.0 != command && of(changed, c.0) == new) {
        return Err(format!("{new} is already used for \"{label}\""));
    }
    set(changed, command, new);
    Ok(())
}

/// Only what differs from the usual is kept.
pub fn set(changed: &mut Changed, command: &str, shortcut: String) {
    changed.remove(command);
    if of(changed, command) != shortcut {
        changed.insert(command.to_owned(), shortcut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_can_change() {
        for (command, _, _) in ALL {
            match read(command) {
                Some((held, key)) => assert_eq!(write(held, key), command),
                None => assert_eq!(of(&Changed::new(), command), ""),
            }
        }
        let mut c = Changed::new();
        assert!(change(&mut c, "zip", Modifiers::CTRL, Key::H).unwrap_err().contains("Hidden files"));
        assert!(change(&mut c, "zip", Modifiers::NONE, Key::J).is_err());
        assert!(change(&mut c, "zip", Modifiers::CTRL, Key::A).is_err());
        change(&mut c, "Ctrl H", Modifiers::CTRL, Key::J).unwrap();
        // Free now that the other command has moved away.
        change(&mut c, "zip", Modifiers::CTRL, Key::H).unwrap();
        assert_eq!((of(&c, "Ctrl H"), of(&c, "zip")), ("Ctrl J", "Ctrl H"));
        assert!(change(&mut c, "Ctrl H", Modifiers::CTRL, Key::H).is_err());
        set(&mut c, "zip", String::new());
        change(&mut c, "Ctrl H", Modifiers::CTRL, Key::H).unwrap();
        assert!(c.is_empty());
    }
}
