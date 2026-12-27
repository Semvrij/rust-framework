use serde_json::{Value, json};

use super::chrome::Failure;

const ALT: u8 = 1;
const CONTROL: u8 = 2;
const META: u8 = 4;
const SHIFT: u8 = 8;

/// Each key's names, the `key` and `code` of its events, and its key code.
const NAMED: [(&[&str], &str, &str, u32); 29] = [
    (&["alt", "altleft"], "Alt", "AltLeft", 18),
    (&["altright"], "Alt", "AltRight", 18),
    (&["control", "controlleft", "ctrl"], "Control", "ControlLeft", 17),
    (&["controlright"], "Control", "ControlRight", 17),
    (&["meta", "metaleft", "cmd", "command"], "Meta", "MetaLeft", 91),
    (&["metaright"], "Meta", "MetaRight", 92),
    (&["shift", "shiftleft"], "Shift", "ShiftLeft", 16),
    (&["shiftright"], "Shift", "ShiftRight", 16),
    (&["arrowdown", "down"], "ArrowDown", "ArrowDown", 40),
    (&["arrowleft", "left"], "ArrowLeft", "ArrowLeft", 37),
    (&["arrowright", "right"], "ArrowRight", "ArrowRight", 39),
    (&["arrowup", "up"], "ArrowUp", "ArrowUp", 38),
    (&["backspace"], "Backspace", "Backspace", 8),
    (&["capslock"], "CapsLock", "CapsLock", 20),
    (&["contextmenu"], "ContextMenu", "ContextMenu", 93),
    (&["delete"], "Delete", "Delete", 46),
    (&["end"], "End", "End", 35),
    (&["enter", "return"], "Enter", "Enter", 13),
    (&["escape", "esc"], "Escape", "Escape", 27),
    (&["home"], "Home", "Home", 36),
    (&["insert"], "Insert", "Insert", 45),
    (&["numlock"], "NumLock", "NumLock", 144),
    (&["pagedown"], "PageDown", "PageDown", 34),
    (&["pageup"], "PageUp", "PageUp", 33),
    (&["pause"], "Pause", "Pause", 19),
    (&["printscreen"], "PrintScreen", "PrintScreen", 44),
    (&["scrolllock"], "ScrollLock", "ScrollLock", 145),
    (&["space"], " ", "Space", 32),
    (&["tab"], "Tab", "Tab", 9),
];

/// The characters of each key that isn't a letter, without and with Shift, its `code`, and its key code.
const CHARACTERS: [(char, char, &str, u32); 22] = [
    ('0', ')', "Digit0", 48),
    ('1', '!', "Digit1", 49),
    ('2', '@', "Digit2", 50),
    ('3', '#', "Digit3", 51),
    ('4', '$', "Digit4", 52),
    ('5', '%', "Digit5", 53),
    ('6', '^', "Digit6", 54),
    ('7', '&', "Digit7", 55),
    ('8', '*', "Digit8", 56),
    ('9', '(', "Digit9", 57),
    (' ', ' ', "Space", 32),
    ('`', '~', "Backquote", 192),
    ('-', '_', "Minus", 189),
    ('=', '+', "Equal", 187),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    ('\\', '|', "Backslash", 220),
    (';', ':', "Semicolon", 186),
    ('\'', '"', "Quote", 222),
    (',', '<', "Comma", 188),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
];

#[derive(Debug)]
pub(super) struct Key {
    name: String,
    code: String,
    key_code: u32,
}

impl Key {
    fn find(name: &str, has_shift: bool) -> Option<Self> {
        let name = match name {
            "\n" | "\r" => "Enter",
            "\t" => "Tab",
            name => name,
        };
        let mut characters = name.chars();
        if let (Some(character), None) = (characters.next(), characters.next()) {
            return Self::typing(character, has_shift);
        }

        let name = match name {
            "ControlOrMeta" if cfg!(target_os = "macos") => "meta".to_owned(),
            "ControlOrMeta" => "control".to_owned(),
            name => name.to_ascii_lowercase(),
        };
        if let Some(&(_, name, code, key_code)) = NAMED.iter().find(|(names, ..)| names.contains(&name.as_str())) {
            return Some(Self {
                name: name.to_owned(),
                code: code.to_owned(),
                key_code,
            });
        }

        let last = name.chars().next_back()?;
        match name.strip_suffix(last) {
            Some("key") if last.is_ascii_alphabetic() => Self::typing(last, has_shift),
            Some("digit") if last.is_ascii_digit() => Self::typing(last, has_shift),
            _ => {
                let number = (1..=24).find(|number| name == format!("f{number}"))?;

                Some(Self {
                    name: format!("F{number}"),
                    code: format!("F{number}"),
                    key_code: 111 + number,
                })
            }
        }
    }

    fn typing(character: char, has_shift: bool) -> Option<Self> {
        let (shifted, code, key_code) = if character.is_ascii_alphabetic() {
            let upper = character.to_ascii_uppercase();

            (upper, format!("Key{upper}"), u32::from(upper))
        } else {
            let &(_, shifted, code, key_code) = CHARACTERS
                .iter()
                .find(|&&(plain, shifted, ..)| character == plain || character == shifted)?;

            (shifted, code.to_owned(), key_code)
        };

        Some(Self {
            name: if has_shift { shifted } else { character }.to_string(),
            code,
            key_code,
        })
    }

    pub(super) fn modifier(&self) -> u8 {
        match self.name.as_str() {
            "Alt" => ALT,
            "Control" => CONTROL,
            "Meta" => META,
            "Shift" => SHIFT,
            _ => 0,
        }
    }

    fn text(&self, modifiers: u8) -> Option<&str> {
        if modifiers & !SHIFT != 0 {
            return None;
        }

        match self.name.as_str() {
            "Enter" => Some("\r"),
            "Tab" => Some("\t"),
            name if name.chars().count() == 1 => Some(name),
            _ => None,
        }
    }

    pub(super) fn event(&self, kind: &str, modifiers: u8) -> (&'static str, Value) {
        let location = match self.code.as_str() {
            _ if self.modifier() == 0 => 0,
            code if code.ends_with("Left") => 1,
            _ => 2,
        };

        let mut event = json!({
            "type": kind,
            "key": self.name,
            "code": self.code,
            "windowsVirtualKeyCode": self.key_code,
            "location": location,
            "modifiers": modifiers,
        });
        if kind == "keyDown" {
            match self.text(modifiers) {
                Some(text) => event["text"] = text.into(),
                None => event["type"] = "rawKeyDown".into(),
            }
            if cfg!(target_os = "macos")
                && let Some(command) = self.command(modifiers)
            {
                event["commands"] = json!([command]);
            }
        }

        ("Input.dispatchKeyEvent", event)
    }

    /// Return the editing command of a macOS shortcut, which Chrome gets from the system instead of the key.
    fn command(&self, modifiers: u8) -> Option<&'static str> {
        const SHIFT_META: u8 = SHIFT | META;

        Some(match (modifiers, self.code.as_str()) {
            (META, "KeyA") => "selectAll",
            (META, "KeyC") => "copy",
            (META, "KeyV") => "paste",
            (META, "KeyX") => "cut",
            (META, "KeyZ") => "undo",
            (SHIFT_META, "KeyZ") => "redo",
            (META, "Backspace") => "deleteToBeginningOfLine",
            (META, "ArrowDown") => "moveToEndOfDocument",
            (META, "ArrowLeft") => "moveToLeftEndOfLine",
            (META, "ArrowRight") => "moveToRightEndOfLine",
            (META, "ArrowUp") => "moveToBeginningOfDocument",
            (SHIFT_META, "ArrowDown") => "moveToEndOfDocumentAndModifySelection",
            (SHIFT_META, "ArrowLeft") => "moveToLeftEndOfLineAndModifySelection",
            (SHIFT_META, "ArrowRight") => "moveToRightEndOfLineAndModifySelection",
            (SHIFT_META, "ArrowUp") => "moveToBeginningOfDocumentAndModifySelection",
            _ => return None,
        })
    }
}

pub(super) fn hold(name: &str, modifiers: u8) -> Result<Key, Failure> {
    Key::find(name, modifiers & SHIFT != 0)
        .ok_or_else(|| format!("`{name}` isn't a key to hold. Use a name such as `Shift` or `Control`, or a character"))
}

pub(super) fn press(key: &str, mut held: u8) -> Result<Vec<(&'static str, Value)>, Failure> {
    let mut keys = Vec::new();
    let mut modifiers = held;
    let mut rest = key;

    while let Some((name, after)) = rest.split_once('+')
        && !after.is_empty()
    {
        let modifier = Key::find(name, false)
            .filter(|key| key.modifier() != 0)
            .ok_or_else(|| unknown(key))?;
        modifiers |= modifier.modifier();
        keys.push(modifier);
        rest = after;
    }

    match Key::find(rest, modifiers & SHIFT != 0) {
        Some(pressed) => keys.push(pressed),
        None if keys.is_empty() && rest.chars().count() == 1 => keys.push(Key {
            name: rest.to_owned(),
            code: String::new(),
            key_code: 0,
        }),
        None => return Err(unknown(key)),
    }

    let mut events = Vec::new();
    for key in &keys {
        held |= key.modifier();
        events.push(key.event("keyDown", held));
    }
    for key in keys.iter().rev() {
        held &= !key.modifier();
        events.push(key.event("keyUp", held));
    }

    Ok(events)
}

fn unknown(key: &str) -> Failure {
    format!(
        "`{key}` isn't a key. Use a character, a name such as `Enter` or `ArrowDown`, or a chord such as `Control+a`, and type text with `fill` or `type_in_slowly`"
    )
}
