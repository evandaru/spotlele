//! Panel show/hide toggling and Enter/double-click activation dispatch.
use std::path::PathBuf;

use super::*;

impl SpotController {
    pub(crate) fn toggle_mode(&self, mode: Mode) {
        let ivars = self.ivars();
        if ivars.visible.get() && ivars.mode.get() == mode {
            self.hide_panel();
        } else {
            self.show_panel_mode(mode);
        }
    }

    /// Focus the search field with the caret at the end and no
    /// selection. Plain becomeFirstResponder() selects all text,
    /// which would make the next typed character replace the whole
    /// (preserved) query.
    fn focus_search_end(&self) {
        let Some(search) = self.ivars().search.get() else {
            return;
        };
        search.becomeFirstResponder();
        let editor: Retained<AnyObject> = unsafe { msg_send![&**search, currentEditor] };
        let len = search.stringValue().len() as usize;
        let _: () = unsafe {
            msg_send![
                &*editor,
                setSelectedRange: NSRange {
                    location: len,
                    length: 0
                }
            ]
        };
    }

    pub(crate) fn show_panel_mode(&self, mode: Mode) {
        let ivars = self.ivars();
        let prev_mode = ivars.mode.get();
        ivars.mode.set(mode);
        // A preview never survives (re)showing the panel in any mode.
        self.close_preview();
        if mode == Mode::Apps {
            self.refresh_apps_if_stale();
        }
        if let Some(search) = ivars.search.get() {
            // Preserve the typed query when reopening the same mode
            // (Esc/dismissal never clears it; only switching modes or
            // an activation via hide_and_clear_query does).
            if prev_mode != mode {
                search.setStringValue(ns_string!(""));
            }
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
        self.focus_search_end();
        // Permission may have been granted while we were running: retry.
        if TAP_PORT.load(Ordering::Relaxed).is_null() && ax_trusted() {
            install_tap(self);
        }
    }

    /// The shared QuickLook preview panel (created lazily, retained
    /// for the app's lifetime like every other window here).
    fn preview_panel(&self) -> Option<Retained<QLPreviewPanel>> {
        let ivars = self.ivars();
        if let Some(panel) = ivars.preview_panel.get() {
            return Some(panel.clone());
        }
        let panel = unsafe { QLPreviewPanel::sharedPreviewPanel(self.mtm()) }?;
        let _ = ivars.preview_panel.set(panel.clone());
        Some(panel)
    }

    /// Close the QuickLook preview panel if it is showing, handing
    /// key status and first-responder back to the search field.
    pub(crate) fn close_preview(&self) {
        let ivars = self.ivars();
        ivars.preview_item.borrow_mut().take();
        if let Some(panel) = ivars.preview_panel.get() {
            panel.orderOut(None);
        }
        if ivars.visible.get() {
            if let Some(panel) = ivars.panel.get() {
                panel.makeKeyAndOrderFront(None);
            }
            self.focus_search_end();
        }
    }

    /// True while the QuickLook preview panel is on screen with an item.
    pub(crate) fn preview_is_open(&self) -> bool {
        let ivars = self.ivars();
        if ivars.preview_item.borrow().is_none() {
            return false;
        }
        ivars
            .preview_panel
            .get()
            .map(|panel| panel.isVisible())
            .unwrap_or(false)
    }

    /// Close the preview if open; returns whether it was open.
    pub(crate) fn close_preview_if_open(&self) -> bool {
        if self.preview_is_open() {
            self.close_preview();
            true
        } else {
            false
        }
    }

    /// Path of the selected row if it is an app or a file (both are
    /// QuickLook-previewable); None for calculator/web/no row.
    fn selected_preview_path(&self) -> Option<PathBuf> {
        let sel = self.table().selectedRow();
        let row = if sel >= 0 { sel as usize } else { 0 };
        match self.row_kind(row) {
            Some(RowKind::App(p)) => Some(p),
            Some(RowKind::Extra(crate::features::search::SearchResult::File {
                path, ..
            })) => Some(path),
            _ => None,
        }
    }

    /// Cmd+Y toggle: opens the preview for the selected app/file, or
    /// closes it if already open. Returns true when the keypress was
    /// consumed. Space is never involved (it stays a literal space).
    pub(crate) fn toggle_preview(&self) -> bool {
        let ivars = self.ivars();
        if self.preview_is_open() {
            self.close_preview();
            return true;
        }
        // Stale item (panel closed via its own Esc/close button):
        // drop it and open fresh for the current selection.
        ivars.preview_item.borrow_mut().take();
        let Some(path) = self.selected_preview_path() else {
            return false;
        };
        let Some(panel) = self.preview_panel() else {
            return false;
        };
        *ivars.preview_item.borrow_mut() = Some(path);
        unsafe {
            panel.setDataSource(Some(ProtocolObject::from_ref(self)));
            panel.setDelegate(Some(self));
        }
        unsafe { panel.reloadData() };
        ivars.preview_expect_resign.set(true);
        panel.makeKeyAndOrderFront(None);
        true
    }

    /// After Up/Down moved the selection while a preview is open:
    /// point the preview at the new row, or close it when the new
    /// row has nothing previewable (calculator/web).
    pub(crate) fn preview_follow_selection(&self) {
        if !self.preview_is_open() {
            return;
        }
        match self.selected_preview_path() {
            Some(path) => {
                *self.ivars().preview_item.borrow_mut() = Some(path);
                if let Some(panel) = self.ivars().preview_panel.get() {
                    unsafe {
                        panel.reloadData();
                        panel.refreshCurrentPreviewItem();
                    }
                }
            }
            None => self.close_preview(),
        }
    }

    /// Rescan /Applications at most once a minute (synchronous scan
    /// on every panel open was work the launcher otherwise never
    /// needs). A newly installed app may appear up to 60 s late.
    pub(crate) fn refresh_apps_if_stale(&self) {
        let ivars = self.ivars();
        let fresh = ivars
            .apps_scanned_at
            .borrow()
            .map(|t| t.elapsed() < std::time::Duration::from_secs(60))
            .unwrap_or(false);
        if !fresh {
            *ivars.apps.borrow_mut() = scan_apps();
            *ivars.apps_scanned_at.borrow_mut() = Some(std::time::Instant::now());
        }
    }

    pub(crate) fn hide_panel(&self) {
        let ivars = self.ivars();
        if !ivars.visible.get() {
            return;
        }
        self.close_preview();
        crate::features::search::invalidate_file_search(self);
        ivars.visible.set(false);
        self.panel().orderOut(None);
    }

    /// Hide the panel after an activation (Enter/click launched the
    /// selection): the next open starts from an empty query. Plain
    /// dismissals via hide_panel preserve the typed query instead.
    pub(crate) fn hide_and_clear_query(&self) {
        if let Some(search) = self.ivars().search.get() {
            search.setStringValue(ns_string!(""));
        }
        self.hide_panel();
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
                        self.hide_and_clear_query();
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
