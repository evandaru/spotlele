//! Query filtering, result ordering, selection movement, and row mapping
//! for the context menu / drag-and-drop pasteboard writers.
use super::*;

impl SpotController {
    pub(crate) fn apply_filter(&self) {
        let ivars = self.ivars();
        let query = ivars
            .search
            .get()
            .map(|s| s.stringValue().to_string())
            .unwrap_or_default();
        let query_empty = query.trim().is_empty();
        let mut new_emoji_rows: Vec<EmojiRow> = Vec::new();
         let res: Vec<usize> = match ivars.mode.get() {
            Mode::Apps => {
                ivars.calc_result.set(
                    if query_empty || !ivars.search_cats.borrow().calculator {
                        None
                    } else {
                        eval_calc(&query)
                    },
                );
                if query_empty {
                    Vec::new()
                } else {
                    let apps = ivars.apps.borrow();
                    filter_apps(&apps, &query)
                }
            }
            Mode::Clipboard => {
                let tokens: Vec<String> = query
                    .to_lowercase()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                let clip = ivars.clipboard.borrow();
                clip.iter()
                    .enumerate()
                    .filter(|(_, e)| match &e.kind {
                        ClipKind::Text(t) => {
                            let lower = t.to_lowercase();
                            tokens.iter().all(|t| lower.contains(t.as_str()))
                        }
                        ClipKind::Image(..) => tokens.iter().all(|t| "image".contains(t.as_str())),
                    })
                    .map(|(i, _)| i)
                    .collect()
            }
            Mode::Emoji => {
                if query_empty {
                    // Frequently used (curated head of the table), then the
                    // full list grouped by category.
                    let mut flat: Vec<usize> = (0..EMOJI.len().min(120)).collect();
                    new_emoji_rows.push(EmojiRow::Header("Frequently Used".to_string()));
                    for start in (0..flat.len()).step_by(EMOJI_COLS) {
                        new_emoji_rows.push(EmojiRow::Items(start));
                    }
                    for cat in EMOJI_CATEGORIES {
                        let idxs: Vec<usize> = EMOJI
                            .iter()
                            .enumerate()
                            .filter(|(_, (glyph, _))| {
                                let cp = glyph.chars().next().map(|c| c as u32).unwrap_or(0);
                                emoji_category(cp) == cat
                            })
                            .map(|(i, _)| i)
                            .collect();
                        if idxs.is_empty() {
                            continue;
                        }
                        new_emoji_rows.push(EmojiRow::Header(cat.to_string()));
                        let base = flat.len();
                        flat.extend(idxs.iter().copied());
                        for off in (0..idxs.len()).step_by(EMOJI_COLS) {
                            new_emoji_rows.push(EmojiRow::Items(base + off));
                        }
                    }
                    flat
                } else {
                    let tokens: Vec<String> = query
                        .to_lowercase()
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect();
                    let needle = query.trim();
                    let mut scored: Vec<(i64, usize)> = EMOJI
                        .iter()
                        .enumerate()
                        .filter_map(|(i, (glyph, kw))| {
                            let mut sum: i64 = 0;
                            for t in &tokens {
                                let score = token_score(t, kw)?;
                                // Drop weak subsequence-only matches (noise).
                                if score < 500 && !glyph.contains(t.as_str()) {
                                    return None;
                                }
                                sum += score as i64;
                            }
                            if glyph.contains(needle) {
                                sum += 5000;
                            }
                            Some((sum, i))
                        })
                        .collect();
                    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                    let flat: Vec<usize> = scored.into_iter().map(|(_, i)| i).collect();
                    if !flat.is_empty() {
                        new_emoji_rows.push(EmojiRow::Header("Results".to_string()));
                        for start in (0..flat.len()).step_by(EMOJI_COLS) {
                            new_emoji_rows.push(EmojiRow::Items(start));
                        }
                    }
                    flat
                }
            }
        };
        *ivars.results.borrow_mut() = res;
        if ivars.mode.get() == Mode::Apps {
            let cats = ivars.search_cats.borrow().clone();
            *ivars.sync_extras.borrow_mut() = if query_empty {
                Vec::new()
            } else {
                crate::features::search::sync_extras(&query, &cats)
            };
            // Lazy index: first real file query (2+ chars, a file
            // category on) kicks the background build; the guard makes
            // repeat calls essentially free.
            if !query_empty
                && query.trim().chars().count() >= 2
                && cats.any_worker()
            {
                crate::features::search::files::ensure_index_async();
            }
            // Instant file results are filtered synchronously from the
            // in-memory index and shown in this same keystroke — the
            // table reload below never has to wait for a thread.
            let instant = if query_empty {
                Vec::new()
            } else {
                crate::features::search::files::instant_search(&query, &cats)
            };
            let needs_worker = !query_empty
                && cats.any_worker()
                && crate::features::search::files::needs_mdfind(&query, &cats, &instant);
            let instant_len = instant.len();
            *ivars.extras.borrow_mut() = instant;
            let gen = ivars.search_gen.get() + 1;
            ivars.search_gen.set(gen);
            crate::features::search::SEARCH_GEN.store(gen, std::sync::atomic::Ordering::SeqCst);
            // A new keystroke supersedes any mdfind still running for
            // the previous query: kill it instead of letting it queue.
            crate::features::search::files::kill_active_mdfind();
            if needs_worker {
                crate::features::search::spawn_worker(
                    self as *const SpotController as usize,
                    gen,
                    query.clone(),
                    cats,
                    instant_len,
                );
            }
        } else {
            // Mode switch: any in-flight file search is now stale.
            crate::features::search::invalidate_file_search(self);
            ivars.extras.borrow_mut().clear();
            ivars.sync_extras.borrow_mut().clear();
        }
        if ivars.mode.get() == Mode::Emoji {
            *ivars.emoji_rows.borrow_mut() = new_emoji_rows;
        }
        ivars.selected_emoji.set(0);
        let table = self.table().clone();
        table.setRowHeight(match ivars.mode.get() {
            Mode::Apps => ROW_H,
            Mode::Clipboard => CLIP_ROW_H,
            Mode::Emoji => EMOJI_ROW_H,
        });
        table.setSelectionHighlightStyle(match ivars.mode.get() {
            Mode::Emoji => NSTableViewSelectionHighlightStyle::None,
            _ => NSTableViewSelectionHighlightStyle::Regular,
        });
        table.reloadData();
        let has_rows = !ivars.results.borrow().is_empty()
            || !ivars.extras.borrow().is_empty()
            || !ivars.sync_extras.borrow().is_empty()
            || (ivars.mode.get() == Mode::Apps && ivars.calc_result.get().is_some());
        if has_rows {
            if ivars.mode.get() == Mode::Emoji {
                // Select without scrolling so the category header stays visible.
                let row = self.emoji_table_row(0);
                self.table().selectRowIndexes_byExtendingSelection(
                    &NSIndexSet::indexSetWithIndex(row),
                    false,
                );
            } else {
                self.select_row(0);
            }
        }
        self.resize_panel();
    }

    /// Extra results in display order: documents/media/pictures →
    /// folders → websites. Within a file category, extras are already
    /// score-ordered (instant filter, and the worker merge re-sorts).
    pub(crate) fn ordered_extras(&self) -> Vec<crate::features::search::SearchResult> {
        use crate::features::search::SearchResult;
        let ivars = self.ivars();
        let merged = ivars.extras.borrow();
        let sync = ivars.sync_extras.borrow();
        let mut out = Vec::new();
        // Display order: documents/media/pictures → folders → websites.
        out.extend(
            merged
                .iter()
                .filter(
                    |r| matches!(r, SearchResult::File { category, .. } if *category != "folders"),
                )
                .cloned(),
        );
        out.extend(
            merged
                .iter()
                .filter(
                    |r| matches!(r, SearchResult::File { category, .. } if *category == "folders"),
                )
                .cloned(),
        );
        out.extend(sync.iter().cloned());
        out
    }

    pub(crate) fn select_row(&self, row: usize) {
        let table = self.table();
        table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        table.scrollRowToVisible(row as NSInteger);
    }

    pub(crate) fn move_selection(&self, delta: i32) {
        let ivars = self.ivars();
        if ivars.mode.get() == Mode::Emoji {
            self.move_emoji(delta);
            return;
        }
        let n = match ivars.mode.get() {
            Mode::Apps => {
                ivars.results.borrow().len()
                    + if ivars.calc_result.get().is_some() {
                        1
                    } else {
                        0
                    }
                    + ivars.extras.borrow().len()
                    + ivars.sync_extras.borrow().len()
            }
            _ => ivars.results.borrow().len(),
        };
        if n == 0 {
            return;
        }
        let cur = self.table().selectedRow();
        let next = if cur < 0 {
            if delta < 0 {
                n - 1
            } else {
                0
            }
        } else {
            (cur as i32 + delta).clamp(0, n as i32 - 1) as usize
        };
        self.select_row(next);
    }

    /// What a table row represents (Apps mode), for context menu / drag.
    pub(crate) fn row_kind(&self, row: usize) -> Option<RowKind> {
        let ivars = self.ivars();
        if ivars.mode.get() != Mode::Apps {
            return None;
        }
        // Display order: Applications -> Calculator -> extras.
        let apps_len = ivars.results.borrow().len();
        if row < apps_len {
            let idx = ivars.results.borrow().get(row).copied()?;
            return ivars
                .apps
                .borrow()
                .get(idx)
                .map(|a| RowKind::App(a.path.clone()));
        }
        let calc_off = if ivars.calc_result.get().is_some() {
            1usize
        } else {
            0
        };
        if calc_off == 1 && row == apps_len {
            return ivars.calc_result.get().map(RowKind::Calc);
        }
        self.ordered_extras()
            .get(row - apps_len - calc_off)
            .cloned()
            .map(RowKind::Extra)
    }

    /// Pasteboard writer for dragging a row out (e.g. onto the Dock).
    pub(crate) fn pasteboard_writer_for_row(
        &self,
        row: NSInteger,
    ) -> Option<Retained<ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> {
        use crate::features::search::SearchResult;
        if row < 0 {
            return None;
        }
        match self.row_kind(row as usize)? {
            RowKind::Calc(v) => {
                let s = NSString::from_str(&format_num(v));
                Some(ProtocolObject::from_retained(s))
            }
            RowKind::App(path) => {
                let url = objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(
                    &path.to_string_lossy(),
                ));
                Some(ProtocolObject::from_retained(url))
            }
            RowKind::Extra(SearchResult::File { path, .. }) => {
                let url = objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(
                    &path.to_string_lossy(),
                ));
                Some(ProtocolObject::from_retained(url))
            }
            RowKind::Extra(SearchResult::Web { query: text }) => {
                let s = NSString::from_str(&text);
                Some(ProtocolObject::from_retained(s))
            }
        }
    }
}
