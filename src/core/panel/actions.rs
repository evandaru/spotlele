//! Panel show/hide toggling and Enter/double-click activation dispatch.
use super::*;

impl SpotController {
    pub(crate) fn toggle_panel(&self) {
        self.toggle_mode(Mode::Apps);
    }

    pub(crate) fn toggle_mode(&self, mode: Mode) {
        let ivars = self.ivars();
        if ivars.visible.get() && ivars.mode.get() == mode {
            self.hide_panel();
        } else {
            self.show_panel_mode(mode);
        }
    }

    pub(crate) fn show_panel_mode(&self, mode: Mode) {
        let ivars = self.ivars();
        ivars.mode.set(mode);
        if mode == Mode::Apps {
            *ivars.apps.borrow_mut() = scan_apps();
            // Refresh the filename index in the background if stale
            // (>30 s); the live snapshot keeps serving until replaced.
            crate::features::search::files::ensure_index_async();
        }
        if let Some(search) = ivars.search.get() {
            search.setStringValue(ns_string!(""));
            let placeholder = match mode {
                Mode::Apps => "Search applications",
                Mode::Clipboard => "Search clipboard…",
                Mode::Emoji => "Search emoji…",
            };
            search.setPlaceholderString(Some(&NSString::from_str(placeholder)));
        }
        ivars.visible.set(true);
        self.apply_filter();

        let panel = self.panel();
        let h = self.panel_height();
        if let Some(screen) = NSScreen::mainScreen(self.mtm()) {
            let vf = screen.visibleFrame();
            let x = vf.origin.x + (vf.size.width - WIDTH) / 2.0;
            let top = vf.origin.y + vf.size.height - vf.size.height * 0.16;
            panel.setFrame_display(
                NSRect::new(NSPoint::new(x, top - h), NSSize::new(WIDTH, h)),
                false,
            );
        }
        self.layout();
        panel.makeKeyAndOrderFront(None);
        if let Some(search) = ivars.search.get() {
            search.becomeFirstResponder();
        }
        // Permission may have been granted while we were running: retry.
        if TAP_PORT.load(Ordering::Relaxed).is_null() && ax_trusted() {
            install_tap(self);
        }
    }

    pub(crate) fn hide_panel(&self) {
        let ivars = self.ivars();
        if !ivars.visible.get() {
            return;
        }
        ivars.visible.set(false);
        self.panel().orderOut(None);
    }

    /// Enter / double-click: dispatch on the current mode.
    pub(crate) fn launch_selected_row(&self) {
        let ivars = self.ivars();
        match ivars.mode.get() {
            Mode::Apps => {
                let sel = self.table().selectedRow();
                let row = if sel >= 0 { sel as usize } else { 0 };
                match self.row_kind(row) {
                    Some(RowKind::Calc(v)) => self.copy_text_only(&format_num(v)),
                    Some(RowKind::App(path)) => {
                        self.hide_panel();
                        let _ = Command::new("/usr/bin/open").arg(&path).spawn();
                    }
                    Some(RowKind::Extra(extra)) => self.activate_extra(&extra),
                    None => {}
                }
            }
            Mode::Clipboard => {
                let row = self.table().selectedRow();
                let kind = {
                    let results = ivars.results.borrow();
                    let idx = if row >= 0 {
                        results.get(row as usize).copied()
                    } else {
                        results.first().copied()
                    };
                    let Some(idx) = idx else { return };
                    let mut clip = ivars.clipboard.borrow_mut();
                    if idx >= clip.len() {
                        return;
                    }
                    let entry = clip.remove(idx);
                    let kind = entry.kind.clone();
                    clip.insert(0, entry);
                    kind
                };
                match kind {
                    ClipKind::Text(t) => self.copy_and_paste(&t),
                    ClipKind::Image(bytes, ty) => self.copy_image_and_paste(&bytes, &ty),
                }
            }
            Mode::Emoji => {
                let idx = ivars.selected_emoji.get();
                self.activate_emoji_index(idx);
            }
        }
    }
}
