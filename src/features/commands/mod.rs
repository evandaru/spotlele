//! User-defined custom commands ("Your shortcuts"): named website
//! links, files/folders, or scripts that appear in search results
//! (above Applications, like system actions) and can carry a global
//! hotkey. Managed from Settings → Commands (a table + editor) and
//! persisted in NSUserDefaults as escaped lines.

use std::path::PathBuf;
use std::process::Command;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSButton, NSColor, NSFont, NSFontWeightSemibold, NSImage, NSLineBreakMode, NSOpenPanel, NSTableColumn,
    NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{
    NSInteger, NSIndexSet, NSPoint, NSRect, NSSize, NSString, NSUserDefaults,
};

use crate::core::config::Shortcut;
use crate::core::controller::SpotController;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CmdKind {
    Website = 0,
    File = 1,
    Script = 2,
}

impl CmdKind {
    pub(crate) fn from_id(id: usize) -> Self {
        match id {
            1 => CmdKind::File,
            2 => CmdKind::Script,
            _ => CmdKind::Website,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            CmdKind::Website => "Website",
            CmdKind::File => "File",
            CmdKind::Script => "Script",
        }
    }
}

#[derive(Clone)]
pub(crate) struct CustomCommand {
    pub(crate) name: String,
    pub(crate) kind: CmdKind,
    pub(crate) target: String,
    pub(crate) hotkey: Option<Shortcut>,
}

const STORE_KEY: &str = "commands.custom.v1";

fn esc(s: &str) -> String {
    s.replace('%', "%25")
        .replace('\t', "%09")
        .replace('\n', "%0A")
        .replace('\r', "%0D")
}

fn unesc(s: &str) -> String {
    s.replace("%09", "\t")
        .replace("%0A", "\n")
        .replace("%0D", "\r")
        .replace("%25", "%")
}

pub(crate) fn expand_home(path: &str) -> PathBuf {
    if path == "~" {
        std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(path))
    } else if let Some(rest) = path.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(path))
    } else {
        PathBuf::from(path)
    }
}

/// Dispatch a command target: websites open in the browser, files
/// and folders open with the default app, scripts run via bash.
pub(crate) fn run_target(cmd: &CustomCommand) {
    match cmd.kind {
        CmdKind::Website => {
            let url = if cmd.target.contains("://") {
                cmd.target.clone()
            } else {
                format!("https://{}", cmd.target)
            };
            let _ = Command::new("/usr/bin/open").arg(url).spawn();
        }
        CmdKind::File => {
            let _ = Command::new("/usr/bin/open")
                .arg(expand_home(&cmd.target))
                .spawn();
        }
        CmdKind::Script => {
            let _ = Command::new("/bin/bash")
                .arg(expand_home(&cmd.target))
                .spawn();
        }
    }
}

impl SpotController {
    pub(crate) fn load_custom_commands(&self) {
        let mut out: Vec<CustomCommand> = Vec::new();
        let defaults = NSUserDefaults::standardUserDefaults();
        if let Some(s) = defaults.stringForKey(&NSString::from_str(STORE_KEY)) {
            for line in s.to_string().lines() {
                let f: Vec<&str> = line.split('\t').collect();
                if f.len() < 4 {
                    continue;
                }
                let kind = CmdKind::from_id(f[0].parse::<usize>().unwrap_or(0));
                let hotkey = if f[3] == "-" {
                    None
                } else {
                    f[3].split_once(':').and_then(|(k, m)| {
                        Some(Shortcut {
                            keycode: k.parse::<u16>().ok()?,
                            mods: m.parse::<u64>().ok()?,
                        })
                    })
                };
                out.push(CustomCommand {
                    name: unesc(f[1]),
                    kind,
                    target: unesc(f[2]),
                    hotkey,
                });
            }
        }
        *self.ivars().custom_commands.borrow_mut() = out;
    }

    pub(crate) fn save_custom_commands(&self) {
        let text = self
            .ivars()
            .custom_commands
            .borrow()
            .iter()
            .map(|c| {
                let hk = c
                    .hotkey
                    .map(|h| format!("{}:{}", h.keycode, h.mods))
                    .unwrap_or_else(|| "-".to_string());
                format!("{}\t{}\t{}\t{}", c.kind as usize, esc(&c.name), esc(&c.target), hk)
            })
            .collect::<Vec<_>>()
            .join("\n");
        unsafe {
            NSUserDefaults::standardUserDefaults().setObject_forKey(
                Some(&NSString::from_str(&text)),
                &NSString::from_str(STORE_KEY),
            )
        };
    }

    pub(crate) fn run_custom_command(&self, idx: usize) {
        let Some(cmd) = self.ivars().custom_commands.borrow().get(idx).cloned() else {
            return;
        };
        self.hide_and_clear_query();
        run_target(&cmd);
    }

    pub(crate) fn custom_hotkey_index(&self, keycode: u16, mods: u64) -> Option<usize> {
        self.ivars()
            .custom_commands
            .borrow()
            .iter()
            .position(|c| c.hotkey.map(|h| h.matches(keycode, mods)).unwrap_or(false))
    }

    // -- Settings editor -------------------------------------------------------

    fn cmd_title_button(&self) {
        if let Some(btn) = self.ivars().cmd_hotkey_btn.get() {
            let title = if self.ivars().cmd_recording.get() {
                "Press keys…".to_string()
            } else {
                match *self.ivars().cmd_edit_hotkey.borrow() {
                    Some(h) => h.display(),
                    None => "Record hotkey".to_string(),
                }
            };
            btn.setTitle(&NSString::from_str(&title));
        }
    }

    fn cmd_refresh_radios(&self) {
        let kind = self.ivars().cmd_edit_kind.get();
        for (i, b) in self.ivars().cmd_type_btns.borrow().iter().enumerate() {
            b.setState(if i == kind { 1 } else { 0 });
        }
    }

    fn cmd_clear_editor(&self) {
        self.ivars().cmd_editing.set(None);
        self.ivars().cmd_edit_kind.set(0);
        *self.ivars().cmd_edit_hotkey.borrow_mut() = None;
        if let Some(f) = self.ivars().cmd_name_field.get() {
            f.setStringValue(&NSString::from_str(""));
        }
        if let Some(f) = self.ivars().cmd_target_field.get() {
            f.setStringValue(&NSString::from_str(""));
        }
        self.cmd_refresh_radios();
        self.cmd_title_button();
    }

    fn cmd_load_editor(&self, idx: usize) {
        let Some(cmd) = self.ivars().custom_commands.borrow().get(idx).cloned() else {
            return;
        };
        self.ivars().cmd_editing.set(Some(idx));
        self.ivars().cmd_edit_kind.set(cmd.kind as usize);
        *self.ivars().cmd_edit_hotkey.borrow_mut() = cmd.hotkey;
        if let Some(f) = self.ivars().cmd_name_field.get() {
            f.setStringValue(&NSString::from_str(&cmd.name));
        }
        if let Some(f) = self.ivars().cmd_target_field.get() {
            f.setStringValue(&NSString::from_str(&cmd.target));
        }
        self.cmd_refresh_radios();
        self.cmd_title_button();
        if let Some(table) = self.ivars().cmd_table.get() {
            table.selectRowIndexes_byExtendingSelection(
                &NSIndexSet::indexSetWithIndex(idx),
                false,
            );
        }
    }

    pub(crate) fn cmd_load_editor_from_selection(&self) {
        let Some(table) = self.ivars().cmd_table.get() else {
            return;
        };
        let sel = table.selectedRow();
        if sel >= 0 {
            self.cmd_load_editor(sel as usize);
        }
    }

    pub(crate) fn cmd_add(&self) {
        self.cmd_clear_editor();
        if let Some(table) = self.ivars().cmd_table.get() {
            table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSet(), false);
        }
    }

    pub(crate) fn cmd_save(&self) {
        let name = self
            .ivars()
            .cmd_name_field
            .get()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        let target = self
            .ivars()
            .cmd_target_field
            .get()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() || target.is_empty() {
            return;
        }
        let cmd = CustomCommand {
            name,
            kind: CmdKind::from_id(self.ivars().cmd_edit_kind.get()),
            target,
            hotkey: *self.ivars().cmd_edit_hotkey.borrow(),
        };
        let saved_idx = {
            let mut cmds = self.ivars().custom_commands.borrow_mut();
            match self.ivars().cmd_editing.get() {
                Some(i) if i < cmds.len() => {
                    cmds[i] = cmd;
                    i
                }
                _ => {
                    cmds.push(cmd);
                    cmds.len() - 1
                }
            }
        };
        self.save_custom_commands();
        self.ivars().cmd_editing.set(Some(saved_idx));
        if let Some(table) = self.ivars().cmd_table.get() {
            table.reloadData();
            table.selectRowIndexes_byExtendingSelection(
                &NSIndexSet::indexSetWithIndex(saved_idx),
                false,
            );
        }
    }

    pub(crate) fn cmd_delete(&self) {
        let Some(i) = self.ivars().cmd_editing.get() else {
            return;
        };
        {
            let mut cmds = self.ivars().custom_commands.borrow_mut();
            if i < cmds.len() {
                cmds.remove(i);
            }
        }
        self.save_custom_commands();
        self.cmd_clear_editor();
        if let Some(table) = self.ivars().cmd_table.get() {
            table.reloadData();
        }
    }

    pub(crate) fn cmd_type_changed(&self, sender: Option<&AnyObject>) {
        let tag = sender
            .and_then(|s| s.downcast_ref::<NSButton>())
            .map(|b| b.tag())
            .unwrap_or(0);
        if tag >= 0 {
            self.ivars().cmd_edit_kind.set(tag as usize);
        }
        self.cmd_refresh_radios();
    }

    pub(crate) fn cmd_choose(&self) {
        let kind = CmdKind::from_id(self.ivars().cmd_edit_kind.get());
        if kind == CmdKind::Website {
            return;
        }
        let panel = NSOpenPanel::openPanel(self.mtm());
        panel.setAllowsMultipleSelection(false);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(kind == CmdKind::File);
        let resp: NSInteger = unsafe { msg_send![&*panel, runModal] };
        if resp != 1 {
            return;
        }
        let Some(url) = panel.URLs().firstObject() else {
            return;
        };
        let Some(path) = url.path() else { return };
        let path_s = path.to_string();
        if let Some(f) = self.ivars().cmd_target_field.get() {
            f.setStringValue(&NSString::from_str(&path_s));
        }
        let name_empty = self
            .ivars()
            .cmd_name_field
            .get()
            .map(|f| f.stringValue().to_string().trim().is_empty())
            .unwrap_or(true);
        if name_empty {
            if let Some(base) = PathBuf::from(&path_s).file_name().map(|n| n.to_string_lossy().into_owned()) {
                if let Some(f) = self.ivars().cmd_name_field.get() {
                    f.setStringValue(&NSString::from_str(&base));
                }
            }
        }
    }

    pub(crate) fn cmd_record_hotkey(&self) {
        self.ivars().cmd_recording.set(true);
        self.cmd_title_button();
    }

    pub(crate) fn cmd_clear_hotkey(&self) {
        *self.ivars().cmd_edit_hotkey.borrow_mut() = None;
        self.cmd_title_button();
    }

    pub(crate) fn cmd_edit_row(&self, sender: Option<&AnyObject>) {
        let tag = sender
            .and_then(|s| s.downcast_ref::<NSButton>())
            .map(|b| b.tag())
            .unwrap_or(-1);
        if tag >= 0 {
            self.cmd_load_editor(tag as usize);
        }
    }

    pub(crate) fn cmd_remove_row(&self, sender: Option<&AnyObject>) {
        let tag = sender
            .and_then(|s| s.downcast_ref::<NSButton>())
            .map(|b| b.tag())
            .unwrap_or(-1);
        if tag < 0 {
            return;
        }
        let idx = tag as usize;
        {
            let mut cmds = self.ivars().custom_commands.borrow_mut();
            if idx < cmds.len() {
                cmds.remove(idx);
            }
        }
        match self.ivars().cmd_editing.get() {
            Some(i) if i == idx => self.cmd_clear_editor(),
            Some(i) if i > idx => self.ivars().cmd_editing.set(Some(i - 1)),
            _ => {}
        }
        self.save_custom_commands();
        if let Some(table) = self.ivars().cmd_table.get() {
            table.reloadData();
        }
    }

    pub(crate) fn refresh_cmd_hotkey_button(&self) {
        self.cmd_title_button();
    }

}

/// One cell of the Settings → Commands table (per-column views).
pub(crate) fn make_command_row(
    ctrl: &SpotController,
    row: NSInteger,
    column: Option<&NSTableColumn>,
) -> Option<Retained<NSView>> {
    let mtm = ctrl.mtm();
    let ivars = ctrl.ivars();
    let cmd = ivars.custom_commands.borrow().get(row as usize).cloned()?;
    let ident = column
        .map(|c| c.identifier().to_string())
        .unwrap_or_default();
    let view = unsafe {
        NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(150.0, 28.0)),
        )
    };
    match ident.as_str() {
        "name" => {
            let label = NSTextField::labelWithString(&NSString::from_str(&cmd.name), mtm);
            label.setFrame(NSRect::new(NSPoint::new(8.0, 7.0), NSSize::new(120.0, 15.0)));
            let font = unsafe { NSFont::systemFontOfSize_weight(13.0, NSFontWeightSemibold) };
            label.setFont(Some(&font));
            label.setMaximumNumberOfLines(1);
            label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            unsafe { view.addSubview(&label) };
        }
        "target" => {
            let label = NSTextField::labelWithString(&NSString::from_str(&cmd.target), mtm);
            label.setFrame(NSRect::new(NSPoint::new(2.0, 7.0), NSSize::new(100.0, 15.0)));
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            label.setMaximumNumberOfLines(1);
            label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            unsafe { view.addSubview(&label) };
        }
        "hotkey" => {
            let text = cmd
                .hotkey
                .map(|h| h.display())
                .unwrap_or_else(|| cmd.kind.label().to_string());
            let label = NSTextField::labelWithString(&NSString::from_str(&text), mtm);
            label.setFrame(NSRect::new(NSPoint::new(2.0, 7.0), NSSize::new(68.0, 15.0)));
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            label.setAlignment(NSTextAlignment::Right);
            label.setMaximumNumberOfLines(1);
            unsafe { view.addSubview(&label) };
        }
        "actions" => {
            for (sym, tip, action, x, w) in [
                ("pencil", "Edit", sel!(cmdEditRow:), 8.0, 40.0),
                ("trash", "Remove", sel!(cmdRemoveRow:), 52.0, 40.0),
            ] {
                let btn = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &NSString::from_str(""),
                        Some(ctrl),
                        Some(action),
                        mtm,
                    )
                };
                if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(sym),
                    None,
                ) {
                    btn.setImage(Some(&img));
                }
                btn.setToolTip(Some(&NSString::from_str(tip)));
                btn.setFrame(NSRect::new(NSPoint::new(x, 3.0), NSSize::new(w, 22.0)));
                btn.setTag(row);
                unsafe { view.addSubview(&btn) };
            }
        }
        _ => {}
    }
    Some(view)
}
