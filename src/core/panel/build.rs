//! Main panel UI construction (build_ui): panel, search field, results
//! table, context menu, hint label, status item, and event monitors.
use super::*;

impl SpotController {
    pub(crate) fn build_ui(&self, mtm: MainThreadMarker) {
        let ivars = self.ivars();

        // --- Panel -------------------------------------------------------
        let allocated = SpotPanel::alloc(mtm).set_ivars(SpotPanelIvars::default());
        let panel: Retained<SpotPanel> = unsafe {
            msg_send![super(allocated),
                initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, SEARCH_H)),
                styleMask: NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false]
        };
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setHidesOnDeactivate(false);
        panel.setAcceptsMouseMovedEvents(true);
        panel.setFloatingPanel(true);
        panel.setDelegate(Some(ProtocolObject::from_ref(self)));

        // --- Frosted-glass backdrop ---------------------------------------
        let effect = unsafe {
            NSVisualEffectView::initWithFrame(
                NSVisualEffectView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, SEARCH_H)),
            )
        };
        effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        effect.setWantsLayer(true);
        if let Some(layer) = effect.layer() {
            unsafe {
                let _: () = msg_send![&*layer, setCornerRadius: 14.0f64];
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        // The visual-effect backdrop ignores clipping on its own layer, so
        // host it in a plain container and mask/round the container instead.
        let container = unsafe {
            NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, SEARCH_H)),
            )
        };
        container.setWantsLayer(true);
        if let Some(layer) = container.layer() {
            unsafe {
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        effect.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        unsafe { container.addSubview(&effect) };
        panel.setContentView(Some(&container));

        // --- Magnifier icon -------------------------------------------------
        let magnifier = unsafe {
            NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(18.0, (SEARCH_H - 24.0) / 2.0),
                    NSSize::new(24.0, 24.0),
                ),
            )
        };
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("magnifyingglass"),
            None,
        ) {
            magnifier.setImage(Some(&img));
        }
        magnifier.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        unsafe { container.addSubview(&magnifier) };

        // --- Search field ---------------------------------------------------
        let search = unsafe {
            NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                NSRect::new(
                    NSPoint::new(54.0, (SEARCH_H - 26.0) / 2.0),
                    NSSize::new(WIDTH - 74.0, 26.0),
                ),
            )
        };
        search.setBordered(false);
        search.setDrawsBackground(false);
        search.setFocusRingType(NSFocusRingType::None);
        search.setPlaceholderString(Some(ns_string!("Search applications")));
        search.setFont(Some(&NSFont::systemFontOfSize(21.0)));
        search.setStringValue(ns_string!(""));
        unsafe { search.setDelegate(Some(ProtocolObject::from_ref(self))) };
        unsafe { container.addSubview(&search) };

        // --- Results table ----------------------------------------------------
        let table = unsafe {
            NSTableView::initWithFrame(
                NSTableView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(ROW_W, MAX_ROWS as f64 * ROW_H),
                ),
            )
        };
        let column = unsafe {
            NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), ns_string!("app"))
        };
        column.setWidth(ROW_W);
        column.setResizingMask(NSTableColumnResizingOptions::AutoresizingMask);
        column.setEditable(false);
        unsafe { table.addTableColumn(&column) };
        table.setHeaderView(None);
        table.setRowHeight(ROW_H);
        table.setAllowsMultipleSelection(false);
        table.setAllowsEmptySelection(true);
        table.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::Regular);
        table.setIntercellSpacing(NSSize::new(0.0, 0.0));
        table.setBackgroundColor(&NSColor::clearColor());
        unsafe { table.setDataSource(Some(ProtocolObject::from_ref(self))) };
        unsafe { table.setDelegate(Some(ProtocolObject::from_ref(self))) };
        unsafe { table.setTarget(Some(self)) };
        // Single click activates (Apps/Clipboard); double-click still
        // routes to launchSelected: (used by the Emoji grid).
        unsafe { table.setAction(Some(sel!(launchSelectedSingle:))) };
        unsafe { table.setDoubleAction(Some(sel!(launchSelected:))) };

        let scroll = unsafe {
            NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(ROW_INSET, 12.0),
                    NSSize::new(ROW_W, MAX_ROWS as f64 * ROW_H),
                ),
            )
        };
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setDocumentView(Some(&table));
        unsafe { container.addSubview(&scroll) };

        // Right-click context menu + drag-to-Dock/Finder support.
        let ctx_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!(""));
        ctx_menu.setAutoenablesItems(false);
        for (title, action) in [
            ("Open", sel!(ctxOpen:)),
            ("Show in Finder", sel!(ctxReveal:)),
            ("Copy Path", sel!(ctxCopyPath:)),
        ] {
            let item = unsafe {
                ctx_menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(title),
                    Some(action),
                    ns_string!(""),
                )
            };
            unsafe { item.setTarget(Some(self)) };
        }
        ctx_menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        unsafe { table.setMenu(Some(&ctx_menu)) };
        // Record the right-clicked row before the menu opens (the table's
        // clickedRow is not updated by right mouse-down events).
        {
            let ctrl_ptr = self as *const SpotController as usize;
            let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                let ctrl = unsafe { &*(ctrl_ptr as *const SpotController) };
                if ctrl.ivars().visible.get() {
                    let ev = unsafe { event.as_ref() };
                    let p = ctrl
                        .table()
                        .convertPoint_fromView(ev.locationInWindow(), None);
                    let r = ctrl.table().rowAtPoint(p);
                    ctrl.ivars().context_row.set(r);
                }
                event.as_ptr()
            });
            let ctx_monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::RightMouseDown,
                    &block,
                )
            };
            std::mem::forget(block);
            if let Some(m) = ctx_monitor {
                let _ = ivars.ctx_monitor.set(m);
            }
        }
        // Mouse hover follows the pointer: moving over a result row
        // selects it (Apps/Clipboard only; Emoji selection is
        // keyboard/click driven via its own index).
        {
            let ctrl_ptr = self as *const SpotController as usize;
            let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                let ctrl = unsafe { &*(ctrl_ptr as *const SpotController) };
                let ivars = ctrl.ivars();
                let ev = unsafe { event.as_ref() };
                // MouseMoved events in local monitors carry no
                // associated window (ev.window() is nil), so identify
                // the panel via the CGEvent field for the window
                // under the mouse pointer (91), compared against the
                // panel's window number. Field 0 (synthetic posted
                // events) falls back to accepting.
                let from_panel = match (ivars.panel.get(), ev.CGEvent()) {
                    (Some(panel), Some(cg)) => {
                        let wid = unsafe {
                            CGEventGetIntegerValueField(
                                &*cg as *const _ as *const std::ffi::c_void,
                                91,
                            )
                        };
                        wid == 0 || wid == panel.windowNumber() as i64
                    }
                    _ => false,
                };
                if from_panel
                    && ivars.visible.get()
                    && matches!(ivars.mode.get(), Mode::Apps | Mode::Clipboard)
                {
                    let ev = unsafe { event.as_ref() };
                    let p = ctrl
                        .table()
                        .convertPoint_fromView(ev.locationInWindow(), None);
                    let r = ctrl.table().rowAtPoint(p);
                    if r >= 0 && r != ctrl.table().selectedRow() {
                        ctrl.select_row(r as usize);
                        // Redraw so image thumbnails enlarge on hover
                        // (reloadData drops the selection, re-apply).
                        if ivars.mode.get() == Mode::Clipboard {
                            ctrl.table().reloadData();
                            ctrl.select_row(r as usize);
                            ctrl.resize_panel();
                        }
                    }
                }
                event.as_ptr()
            });
            let hover_monitor = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::MouseMoved,
                    &block,
                )
            };
            std::mem::forget(block);
            if let Some(m) = hover_monitor {
                let _ = ivars.hover_monitor.set(m);
            }
        }
        unsafe {
            table.setDraggingSourceOperationMask_forLocal(
                NSDragOperation::Copy | NSDragOperation::Link | NSDragOperation::Generic,
                false,
            );
            table.setDraggingSourceOperationMask_forLocal(NSDragOperation::Copy, true);
        }

        // --- Empty-state hint -------------------------------------------------
        let hint = NSTextField::labelWithString(ns_string!("No applications found"), mtm);
        hint.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
        hint.setHidden(true);
        unsafe { container.addSubview(&hint) };

        // --- Main menu (Edit) so Cmd+C/X/V/A work in text fields ----------
        {
            let app = NSApplication::sharedApplication(mtm);
            let main_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!(""));
            let edit_item = unsafe {
                main_menu.addItemWithTitle_action_keyEquivalent(
                    ns_string!("Edit"),
                    None,
                    ns_string!(""),
                )
            };
            let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Edit"));
            for (title, action, key) in [
                ("Undo", sel!(undo:), "z"),
                ("Redo", sel!(redo:), "Z"),
                ("Cut", sel!(cut:), "x"),
                ("Copy", sel!(copy:), "c"),
                ("Paste", sel!(paste:), "v"),
                ("Select All", sel!(selectAll:), "a"),
            ] {
                unsafe {
                    edit_menu.addItemWithTitle_action_keyEquivalent(
                        &NSString::from_str(title),
                        Some(action),
                        &NSString::from_str(key),
                    )
                };
            }
            edit_item.setSubmenu(Some(&edit_menu));
            app.setMainMenu(Some(&main_menu));
        }

        // --- Status bar item + menu --------------------------------------------
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Spotlele"));
        let memory_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Memory Usage"),
                None,
                ns_string!(""),
            )
        };
        let memory_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Memory Usage"));
        memory_item.setSubmenu(Some(&memory_menu));
        let _ = ivars.memory_menu.set(memory_menu);
        let ports_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Active Ports"),
                None,
                ns_string!(""),
            )
        };
        let ports_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Active Ports"));
        ports_item.setSubmenu(Some(&ports_menu));
        let _ = ivars.ports_menu.set(ports_menu);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        let _ = ivars.status_menu.set(menu.clone());
        let settings_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Settings…"),
                Some(sel!(openSettings:)),
                ns_string!(","),
            )
        };
        unsafe { settings_item.setTarget(Some(self)) };
        let quit_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Quit Spotlele"),
                Some(sel!(quitSpotlele:)),
                ns_string!(""),
            )
        };
        unsafe { quit_item.setTarget(Some(self)) };

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
        if let Some(button) = item.button(mtm) {
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("magnifyingglass"),
                None,
            ) {
                button.setImage(Some(&img));
            }
        }
        item.setMenu(Some(&menu));

        // --- Keyboard handling while the panel is key --------------------------
        // Up/Down/Tab move, Enter launches, Esc hides, Cmd+Space hides.
        let ctrl_ptr = self as *const SpotController as usize;
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let ctrl = unsafe { &*(ctrl_ptr as *const SpotController) };
            let ivars = ctrl.ivars();
            let ev = unsafe { event.as_ref() };

            // Custom-command hotkey recording (Settings editor).
            if ivars.cmd_recording.get() {
                if ev.keyCode() == 53 {
                    ivars.cmd_recording.set(false);
                    ctrl.refresh_cmd_hotkey_button();
                } else {
                    let mods = mods_of(ev);
                    if mods & (MOD_CMD | MOD_CTRL | MOD_ALT) != 0 {
                        *ivars.cmd_edit_hotkey.borrow_mut() = Some(Shortcut {
                            keycode: ev.keyCode(),
                            mods,
                        });
                        ivars.cmd_recording.set(false);
                        ctrl.refresh_cmd_hotkey_button();
                    }
                }
                return ptr::null_mut();
            }

            // Shortcut recording from the Settings window.
            if let Some(slot) = ivars.recording.get() {
                if ev.keyCode() == 53 {
                    // Esc cancels recording.
                    ivars.recording.set(None);
                    ctrl.refresh_shortcut_buttons();
                } else {
                    let mods = mods_of(ev);
                    if mods & (MOD_CMD | MOD_CTRL | MOD_ALT) != 0 {
                        let sc = Shortcut {
                            keycode: ev.keyCode(),
                            mods,
                        };
                        ivars.shortcuts.borrow_mut().set(slot, sc);
                        save_shortcut(slot, sc);
                        ivars.recording.set(None);
                        ctrl.refresh_shortcut_buttons();
                    }
                }
                return ptr::null_mut();
            }

            if !ivars.visible.get() {
                return event.as_ptr();
            }
            // While a context menu is tracking, keys belong to the
            // menu (arrows navigate it, Enter activates, Esc closes
            // it) — never move the table selection behind it.
            if ivars.menu_tracking.get() {
                return event.as_ptr();
            }
            let mode = ivars.mode.get();
            let kc = ev.keyCode();
            let mods = mods_of(ev);
            let shortcuts = *ivars.shortcuts.borrow();
            if shortcuts.screenshot.matches(kc, mods) {
                ctrl.take_screenshot();
                return ptr::null_mut();
            }
            if shortcuts.search.matches(kc, mods) {
                ctrl.toggle_mode(Mode::Apps);
                return ptr::null_mut();
            }
            if shortcuts.clipboard.matches(kc, mods) {
                ctrl.toggle_mode(Mode::Clipboard);
                return ptr::null_mut();
            }
            if shortcuts.emoji.matches(kc, mods) {
                ctrl.toggle_mode(Mode::Emoji);
                return ptr::null_mut();
            }
            // User-defined command hotkeys (built-ins win conflicts).
            if let Some(idx) = ctrl.custom_hotkey_index(kc, mods) {
                ctrl.run_custom_command(idx);
                return ptr::null_mut();
            }
            // Quick Look preview (customizable, default Cmd+Y). The
            // global shortcuts above were checked first, so they win
            // any conflict. Apps mode + app/file rows only.
            if mode == Mode::Apps && shortcuts.quicklook.matches(kc, mods) {
                if ctrl.toggle_preview() {
                    return ptr::null_mut();
                }
                return event.as_ptr();
            }
            // Clipboard quick-pick: Cmd+1..9 activates that entry.
            if mode == Mode::Clipboard && mods == MOD_CMD {
                let digit = match kc {
                    18 => Some(1usize),
                    19 => Some(2),
                    20 => Some(3),
                    21 => Some(4),
                    23 => Some(5),
                    22 => Some(6),
                    26 => Some(7),
                    28 => Some(8),
                    25 => Some(9),
                    _ => None,
                };
                if let Some(d) = digit {
                    if d <= ivars.results.borrow().len() {
                        ctrl.select_row(d - 1);
                        ctrl.launch_selected_row();
                    }
                    return ptr::null_mut();
                }
            }
            match kc {
                125 | 48 => {
                    ctrl.move_selection(if mode == Mode::Emoji { 10 } else { 1 });
                    if mode == Mode::Apps {
                        ctrl.preview_follow_selection();
                    }
                    ptr::null_mut()
                }
                126 => {
                    ctrl.move_selection(if mode == Mode::Emoji { -10 } else { -1 });
                    if mode == Mode::Apps {
                        ctrl.preview_follow_selection();
                    }
                    ptr::null_mut()
                }
                123 if mode == Mode::Emoji => {
                    ctrl.move_selection(-1);
                    ptr::null_mut()
                }
                124 if mode == Mode::Emoji => {
                    ctrl.move_selection(1);
                    ptr::null_mut()
                }
                53 => {
                    // Esc closes the preview first; only a second Esc
                    // (with no preview open) hides the panel. The typed
                    // query is preserved either way.
                    if !ctrl.close_preview_if_open() {
                        ctrl.hide_panel();
                    }
                    ptr::null_mut()
                }
                36 | 76 => {
                    ctrl.launch_selected_row();
                    ptr::null_mut()
                }
                _ => {
                    // Any other key (typing, Backspace, ...) closes
                    // the preview first — close_preview restores key
                    // status + first responder so this very keystroke
                    // lands in the search field instead of being lost.
                    if ctrl.preview_is_open() {
                        ctrl.close_preview();
                    }
                    event.as_ptr()
                }

            }
        });
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        };
        std::mem::forget(block); // the monitor owns a copy; keep our block alive forever

        // --- Clipboard history polling -------------------------------------------
        let timer_ctrl_ptr = self as *const SpotController as usize;
        let timer_block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            let ctrl = unsafe { &*(timer_ctrl_ptr as *const SpotController) };
            ctrl.poll_clipboard();
        });
        let clip_timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.7, true, &timer_block)
        };

        // --- Store everything ----------------------------------------------------
        let _ = ivars.panel.set(panel);
        let _ = ivars.search.set(search);
        let _ = ivars.magnifier.set(magnifier);
        let _ = ivars.scroll.set(scroll);
        let _ = ivars.hint.set(hint);
        let _ = ivars.table.set(table);
        let _ = ivars.status_item.set(item);
        let _ = ivars.clip_timer.set(clip_timer);
        if let Some(monitor) = monitor {
            let _ = ivars.monitor.set(monitor);
        }

        self.refresh_apps_if_stale();
        self.apply_filter();
        self.apply_appearance();
    }
}
