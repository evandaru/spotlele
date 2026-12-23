//! Shortcut configuration: types, defaults, persistence (NSUserDefaults),
//! and key-code display names.

use objc2_foundation::{NSString, NSUserDefaults};

pub(crate) const MOD_SHIFT: u64 = 1 << 17;
pub(crate) const MOD_CTRL: u64 = 1 << 18;
pub(crate) const MOD_ALT: u64 = 1 << 19;
pub(crate) const MOD_CMD: u64 = 1 << 20;
pub(crate) const MOD_ALL: u64 = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_CMD;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shortcut {
    pub(crate) keycode: u16,
    pub(crate) mods: u64,
}

impl Shortcut {
    pub(crate) fn matches(&self, keycode: u16, flags: u64) -> bool {
        keycode == self.keycode && flags & MOD_ALL == self.mods
    }

    pub(crate) fn display(&self) -> String {
        let mut s = String::new();
        if self.mods & MOD_CTRL != 0 {
            s.push('⌃');
        }
        if self.mods & MOD_ALT != 0 {
            s.push('⌥');
        }
        if self.mods & MOD_SHIFT != 0 {
            s.push('⇧');
        }
        if self.mods & MOD_CMD != 0 {
            s.push('⌘');
        }
        s.push_str(&key_name(self.keycode, self.mods & MOD_SHIFT != 0));
        s
    }
}

pub(crate) fn key_name(keycode: u16, shift: bool) -> String {
    let s: &str = match keycode {
        49 => "Space",
        36 => "Return",
        51 => "Delete",
        53 => "Esc",
        48 => "Tab",
        41 => {
            if shift {
                ":"
            } else {
                ";"
            }
        }
        39 => {
            if shift {
                "\""
            } else {
                "'"
            }
        }
        43 => ",",
        47 => ".",
        44 => "/",
        42 => "\\",
        50 => "`",
        27 => "-",
        24 => "=",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        23 => "5",
        22 => "6",
        26 => "7",
        28 => "8",
        25 => "9",
        29 => "0",
        123 => "←",
        124 => "→",
        125 => "↓",
        126 => "↑",
        115 => "Home",
        119 => "End",
        116 => "PageUp",
        121 => "PageDown",
        122 => "F1",
        120 => "F2",
        99 => "F3",
        118 => "F4",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        100 => "F8",
        101 => "F9",
        109 => "F10",
        103 => "F11",
        111 => "F12",
        0 => "A",
        11 => "B",
        8 => "C",
        2 => "D",
        14 => "E",
        3 => "F",
        5 => "G",
        4 => "H",
        34 => "I",
        38 => "J",
        40 => "K",
        37 => "L",
        46 => "M",
        45 => "N",
        31 => "O",
        35 => "P",
        12 => "Q",
        15 => "R",
        1 => "S",
        17 => "T",
        32 => "U",
        9 => "V",
        13 => "W",
        7 => "X",
        16 => "Y",
        6 => "Z",
        _ => return format!("Key {}", keycode),
    };
    s.to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shortcuts {
    pub(crate) search: Shortcut,
    pub(crate) clipboard: Shortcut,
    pub(crate) emoji: Shortcut,
    pub(crate) screenshot: Shortcut,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            search: Shortcut {
                keycode: 49,
                mods: MOD_CMD,
            },
            clipboard: Shortcut {
                keycode: 9,
                mods: MOD_CMD | MOD_CTRL,
            },
            emoji: Shortcut {
                keycode: 41,
                mods: MOD_CMD | MOD_SHIFT,
            },
            screenshot: Shortcut {
                keycode: 1,
                mods: MOD_CMD | MOD_CTRL,
            },
        }
    }
}

impl Shortcuts {
    pub(crate) fn get(&self, slot: usize) -> Shortcut {
        match slot {
            0 => self.search,
            1 => self.clipboard,
            2 => self.emoji,
            _ => self.screenshot,
        }
    }

    pub(crate) fn set(&mut self, slot: usize, sc: Shortcut) {
        match slot {
            0 => self.search = sc,
            1 => self.clipboard = sc,
            2 => self.emoji = sc,
            _ => self.screenshot = sc,
        }
    }
}

pub(crate) fn load_shortcuts() -> Shortcuts {
    let mut sc = Shortcuts::default();
    let defaults = NSUserDefaults::standardUserDefaults();
    for (slot, key) in [
        (0, "shortcut.search"),
        (1, "shortcut.clipboard"),
        (2, "shortcut.emoji"),
        (3, "shortcut.screenshot"),
    ] {
        let key_s = NSString::from_str(key);
        if let Some(s) = defaults.stringForKey(&key_s) {
            let text = s.to_string();
            if let Some((k, m)) = text.split_once(':') {
                if let (Ok(keycode), Ok(mods)) = (k.parse::<u16>(), m.parse::<u64>()) {
                    sc.set(
                        slot,
                        Shortcut {
                            keycode,
                            mods,
                        },
                    );
                }
            }
        }
    }
    sc
}

pub(crate) fn save_shortcut(slot: usize, sc: Shortcut) {
    let key = match slot {
        0 => "shortcut.search",
        1 => "shortcut.clipboard",
        2 => "shortcut.emoji",
        _ => "shortcut.screenshot",
    };
    let defaults = NSUserDefaults::standardUserDefaults();
    let value = NSString::from_str(&format!("{}:{}", sc.keycode, sc.mods));
    unsafe { defaults.setObject_forKey(Some(&value), &NSString::from_str(key)) };
}

// ---------------------------------------------------------------------------
