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
    pub(crate) quicklook: Shortcut,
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
                mods: MOD_CMD,
            },
            screenshot: Shortcut {
                keycode: 1,
                mods: MOD_CMD | MOD_CTRL,
            },
            quicklook: Shortcut {
                keycode: 16, // ANSI_Y
                mods: MOD_CMD,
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
            3 => self.screenshot,
            _ => self.quicklook,
        }
    }

    pub(crate) fn set(&mut self, slot: usize, sc: Shortcut) {
        match slot {
            0 => self.search = sc,
            1 => self.clipboard = sc,
            2 => self.emoji = sc,
            3 => self.screenshot = sc,
            _ => self.quicklook = sc,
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
        (4, "shortcut.quicklook"),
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
    // Migrate the previous emoji default (Cmd+Shift+;) to the new
    // one (Cmd+;). Customized shortcuts are left untouched; a fresh
    // install already gets the new default above.
    let old_emoji = Shortcut {
        keycode: 41,
        mods: MOD_CMD | MOD_SHIFT,
    };
    if sc.emoji == old_emoji {
        sc.emoji = Shortcut {
            keycode: 41,
            mods: MOD_CMD,
        };
        save_shortcut(2, sc.emoji);
    }
    sc
}

pub(crate) fn save_shortcut(slot: usize, sc: Shortcut) {
    let key = match slot {
        0 => "shortcut.search",
        1 => "shortcut.clipboard",
        2 => "shortcut.emoji",
        3 => "shortcut.screenshot",
        _ => "shortcut.quicklook",
    };
    let defaults = NSUserDefaults::standardUserDefaults();
    let value = NSString::from_str(&format!("{}:{}", sc.keycode, sc.mods));
    unsafe { defaults.setObject_forKey(Some(&value), &NSString::from_str(key)) };
}

// ---------------------------------------------------------------------------
// Search categories (7 sources; everything else was removed for simplicity)
// ---------------------------------------------------------------------------

/// (id, title) for every toggleable search category, in checklist order.
/// Applications is always on and therefore not part of this list.
pub(crate) const SEARCH_CAT_DEFS: &[(&str, &str)] = &[
    ("calculator", "Calculator"),
    ("documents", "Documents"),
    ("media", "Media"),
    ("pictures", "Pictures"),
    ("folders", "Folders"),
    ("websites", "Websites"),
];

/// System actions live on their own Settings page (they are system
/// controls, not search sources): (id, title) in display order.
pub(crate) const SYSTEM_ACTION_DEFS: &[(&str, &str)] = &[
    ("shutdown", "Shut Down"),
    ("restart", "Restart"),
    ("sleep", "Sleep"),
    ("darkmode", "Dark Mode"),
    ("bluetooth", "Bluetooth"),
    ("wifi", "Wi-Fi"),
    ("mute", "Mute Sound"),
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SearchCats {
    pub calculator: bool,
    pub documents: bool,
    pub media: bool,
    pub pictures: bool,
    pub folders: bool,
    pub websites: bool,
    pub shutdown: bool,
    pub restart: bool,
    pub sleep: bool,
    pub darkmode: bool,
    pub bluetooth: bool,
    pub wifi: bool,
    pub mute: bool,
}

impl SearchCats {
    pub(crate) fn load() -> Self {
        let defaults = NSUserDefaults::standardUserDefaults();
        // Unset keys default to ON: these categories are all on-demand, so
        // enabling them costs nothing while the panel is closed.
        let get = |id: &str| -> bool {
            let key = NSString::from_str(&format!("searchcat.{id}"));
            if defaults.objectForKey(&key).is_none() {
                true
            } else {
                defaults.boolForKey(&key)
            }
        };
        // The three system actions used to share one
        // `searchcat.system` switch; an explicitly-off legacy switch
        // carries over as all-off for its replacements.
        let legacy_system = {
            let key = NSString::from_str("searchcat.system");
            if defaults.objectForKey(&key).is_none() {
                None
            } else {
                Some(defaults.boolForKey(&key))
            }
        };
        let get_system = |id: &str| -> bool {
            let key = NSString::from_str(&format!("searchcat.{id}"));
            if defaults.objectForKey(&key).is_none() {
                legacy_system.unwrap_or(true)
            } else {
                defaults.boolForKey(&key)
            }
        };
        Self {
            calculator: get("calculator"),
            documents: get("documents"),
            media: get("media"),
            pictures: get("pictures"),
            folders: get("folders"),
            websites: get("websites"),
            shutdown: get_system("shutdown"),
            restart: get_system("restart"),
            sleep: get_system("sleep"),
            darkmode: get_system("darkmode"),
            bluetooth: get_system("bluetooth"),
            wifi: get_system("wifi"),
            mute: get_system("mute"),
        }
    }

    pub(crate) fn enabled(&self, id: &str) -> bool {
        match id {
            "calculator" => self.calculator,
            "documents" => self.documents,
            "media" => self.media,
            "pictures" => self.pictures,
            "folders" => self.folders,
            "websites" => self.websites,
            "shutdown" => self.shutdown,
            "restart" => self.restart,
            "sleep" => self.sleep,
            "darkmode" => self.darkmode,
            "bluetooth" => self.bluetooth,
            "wifi" => self.wifi,
            "mute" => self.mute,
            _ => false,
        }
    }

    pub(crate) fn set(&mut self, id: &str, on: bool) {
        match id {
            "calculator" => self.calculator = on,
            "documents" => self.documents = on,
            "media" => self.media = on,
            "pictures" => self.pictures = on,
            "folders" => self.folders = on,
            "websites" => self.websites = on,
            "shutdown" => self.shutdown = on,
            "restart" => self.restart = on,
            "sleep" => self.sleep = on,
            "darkmode" => self.darkmode = on,
            "bluetooth" => self.bluetooth = on,
            "wifi" => self.wifi = on,
            "mute" => self.mute = on,
            _ => {}
        }
        let defaults = NSUserDefaults::standardUserDefaults();
        defaults.setBool_forKey(on, &NSString::from_str(&format!("searchcat.{id}")));
    }

    /// Any category that needs the background worker (mdfind)?
    pub(crate) fn any_worker(&self) -> bool {
        self.documents || self.media || self.pictures || self.folders
    }
}
