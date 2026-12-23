//! Rendering of a single Apps-mode result row (also used for the
//! calculator result row, which sits right after the applications).

use super::*;

pub(crate) fn make_apps_row(ctrl: &SpotController, row: NSInteger) -> Option<Retained<NSView>> {
    let ivars = ctrl.ivars();

            // Top rows: system actions + custom commands come first.
            let sys_off = ctrl.top_row_count();
            if (row as usize) < sys_off {
                if let Some(top) = ctrl.top_result_at(row as usize) {
                    return crate::features::search::make_extra_row(ctrl, &top);
                }
            }
            let calc_offset = if ivars.calc_result.get().is_some() { 1usize } else { 0 };
            let apps_len_early = ivars.results.borrow().len();
            if calc_offset == 1 && row as usize == sys_off + apps_len_early {
                match ivars.calc_result.get() {
                    Some(result) => {
                        let mtm = ctrl.mtm();
                        let view = unsafe {
                            NSView::initWithFrame(
                                NSView::alloc(mtm),
                                NSRect::new(
                                    NSPoint::new(0.0, 0.0),
                                    NSSize::new(ROW_W, ROW_H),
                                ),
                            )
                        };
                        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                            ns_string!("plus.forwardslash.minus"),
                            None,
                        ) {
                            let icon_view = unsafe {
                                NSImageView::initWithFrame(
                                    NSImageView::alloc(mtm),
                                    NSRect::new(
                                        NSPoint::new(18.0 + ROW_SHIFT, 8.0),
                                        NSSize::new(32.0, 32.0),
                                    ),
                                )
                            };
                            icon_view.setImage(Some(&img));
                            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                            unsafe { view.addSubview(&icon_view) };
                        }
                        let main_label = NSTextField::labelWithString(
                            &NSString::from_str(&format!("= {}", format_num(result))),
                            mtm,
                        );
                        main_label.setFrame(NSRect::new(
                            NSPoint::new(64.0 + ROW_SHIFT, ROW_H / 2.0 - 9.0),
                            NSSize::new(ROW_W - 70.0, 22.0),
                        ));
                        main_label.setFont(Some(&NSFont::boldSystemFontOfSize(17.0)));
                        main_label.setMaximumNumberOfLines(1);
                        main_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                        unsafe { view.addSubview(&main_label) };
                        Some(view)
                    }
                    None => None,
                }
            } else {
            let apps_len = ivars.results.borrow().len();
            let extras_start = sys_off + calc_offset + apps_len;
            if (row as usize) >= extras_start {
                let ordered = ctrl.ordered_extras();
                if let Some(e) = ordered.get(row as usize - extras_start) {
                    return crate::features::search::make_extra_row(ctrl, e);
                }
            }
            let owned = ivars
                .results
                .borrow()
                .get(row as usize - sys_off)
                .copied()
                .and_then(|idx| {
                    ivars
                        .apps
                        .borrow()
                        .get(idx)
                        .map(|a| (a.name.clone(), a.path.clone(), a.subtitle.clone()))
                });
            match owned {
                None => None,
                Some((app_name, app_path, app_subtitle)) => {
            let mtm = ctrl.mtm();

            let view = unsafe {
                NSView::initWithFrame(
                    NSView::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ROW_W, ROW_H)),
                )
            };

            let icon = NSWorkspace::sharedWorkspace()
                .iconForFile(&NSString::from_str(app_path.to_str().unwrap_or("")));
            let icon_view = unsafe {
                NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    NSRect::new(NSPoint::new(18.0 + ROW_SHIFT, 8.0), NSSize::new(32.0, 32.0)),
                )
            };
            icon_view.setImage(Some(&icon));
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
            unsafe { view.addSubview(&icon_view) };

            let name_label = NSTextField::labelWithString(
                &NSString::from_str(&app_name),
                mtm,
            );
            name_label.setFrame(NSRect::new(
                NSPoint::new(64.0 + ROW_SHIFT, ROW_H - 22.0),
                NSSize::new(ROW_W - 70.0, 18.0),
            ));
            let name_font =
                unsafe { NSFont::systemFontOfSize_weight(14.5, NSFontWeightMedium) };
            name_label.setFont(Some(&name_font));
            unsafe { view.addSubview(&name_label) };

            let sub_label = NSTextField::labelWithString(
                &NSString::from_str(&app_subtitle),
                mtm,
            );
            sub_label.setFrame(NSRect::new(
                NSPoint::new(64.0 + ROW_SHIFT, 8.0),
                NSSize::new(ROW_W - 70.0, 18.0),
            ));
            sub_label.setFont(Some(&NSFont::systemFontOfSize(11.5)));
            sub_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            unsafe { view.addSubview(&sub_label) };

            Some(view)
                }
            }
            }
}
