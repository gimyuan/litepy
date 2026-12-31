use eframe::egui::{
    self, Align, Align2, Color32, FontId, Id, Margin, Order, Pos2, Rect, RichText, Rounding,
    ScrollArea, Sense, Stroke, Vec2,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::editor::{normalize_path, DocumentTab, EditorState, SyntaxHighlighter};
use crate::intel::CodeIntel;
use crate::types::{
    CompletionItem, DebugState, DefinitionLocation, Diagnostic, DiagnosticSeverity, GitBlameInfo,
    GutterDiffKind, HoverInfo, SymbolKind,
};
use crate::ui::icons::{self, Icon, MascotMood};
use crate::ui::theme::{self, ThemePalette};

#[derive(Debug, Clone)]
pub struct DiffView {
    pub path: String,
    pub staged: bool,
    pub diff_text: String,
}

#[derive(Debug, Clone)]
struct HoverTargetKey {
    tab_idx: usize,
    content_len: usize,
    line: usize,
    start_col: usize,
}

#[derive(Debug, Clone)]
struct HoverCache {
    key: HoverTargetKey,
    since: Instant,
    anchor: Pos2,
    info: Option<HoverInfo>,
}

#[derive(Debug, Clone)]
struct AutocompletePopup {
    tab_idx: usize,
    line: usize,
    replace_start_col: usize,
    replace_end_col: usize,
    items: Vec<CompletionItem>,
    selected: usize,
    anchor: Pos2,
}

#[derive(Debug, Clone)]
struct WrappedLineCache {
    tab_idx: usize,
    content_len: usize,
    wrap_width_px: i32,
    font_size_bits: u32,
    line_ys: Vec<f32>,
    total_galley_h: f32,
}

#[derive(Default)]
pub struct CodeViewState {
    pub find_open: bool,
    pub replace_open: bool,
    pub find_query: String,
    pub replace_query: String,
    pub find_case_sensitive: bool,
    pub find_match_idx: usize,
    pub focus_find_next_frame: bool,
    pub focus_replace_next_frame: bool,
    pub active_diff: Option<DiffView>,
    pub pending_scroll_to_line: Option<usize>,
    pub pending_cursor_char_idx: Option<usize>,
    pub pending_focus_editor: bool,
    pub last_selected_text: String,
    pub tab_context_menu: Option<(usize, Pos2)>,
    hover_cache: Option<HoverCache>,
    last_hover_card_rect: Option<Rect>,
    autocomplete: Option<AutocompletePopup>,
    last_autocomplete_rect: Option<Rect>,
    wrapped_line_ys_cache: Option<WrappedLineCache>,
}

#[derive(Debug, Clone)]
pub enum CodeViewAction {
    SelectTab(usize),
    CloseTab(usize),
    CloseOtherTabs(usize),
    CloseTabsToRight(usize),
    CloseAllTabs,
    CopyTabPath(usize),
    CloseDiff,
    ToggleBreakpoint { file: PathBuf, line: usize },
    EditBreakpointCondition { file: PathBuf, line: usize, pos: Pos2 },
    JumpToDefinition(DefinitionLocation),
    BufferEdited { file: Option<PathBuf>, tab_idx: usize },
    ReloadExternalTab(usize),
    KeepLocalExternalTab(usize),
    OpenSymbolOutline,
    ShowToast(String),
    SaveActive,
    OpenFolder,
    OpenRecentFolder(PathBuf),
    NewFile,
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    editor: &mut EditorState,
    highlighter: &SyntaxHighlighter,
    intel: &mut CodeIntel,
    workspace_root: Option<&Path>,
    recent_folders: &[PathBuf],
    diagnostics: &[Diagnostic],
    gutter_diff: &BTreeMap<usize, GutterDiffKind>,
    blame_info: Option<&GitBlameInfo>,
    debug_state: &DebugState,
    font_size: f32,
    tab_size: usize,
    word_wrap: bool,
    show_indent_guides: bool,
    modals_blocking_hover: bool,
    state: &mut CodeViewState,
    pal: &ThemePalette,
) -> Vec<CodeViewAction> {
    let mut actions = Vec::new();

    let (ctrl_f, ctrl_h) = if !modals_blocking_hover {
        ui.input(|i| {
            (
                i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::F),
                i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::H),
            )
        })
    } else {
        (false, false)
    };
    if ctrl_f && state.active_diff.is_none() && editor.active_doc().is_some() {
        state.find_open = true;
        state.focus_find_next_frame = true;
    } else if ctrl_h && state.active_diff.is_none() && editor.active_doc().is_some() {
        state.find_open = true;
        state.replace_open = true;
        if state.find_query.is_empty() {
            state.focus_find_next_frame = true;
        } else {
            state.focus_replace_next_frame = true;
        }
    }
    if !modals_blocking_hover {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            state.hover_cache = None;
            state.last_hover_card_rect = None;
            if state.autocomplete.is_some() {
                state.autocomplete = None;
                state.last_autocomplete_rect = None;
            } else if state.find_open {
                state.find_open = false;
            }
        }
        if ui.input(|i| i.raw_scroll_delta.y.abs() > 0.1) {
            state.hover_cache = None;
            state.last_hover_card_rect = None;
            let over_ac = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| {
                state
                    .last_autocomplete_rect
                    .is_some_and(|r| r.expand(4.0).contains(p))
            });
            if !over_ac {
                state.autocomplete = None;
                state.last_autocomplete_rect = None;
            }
        }
    }

    if !editor.tabs.is_empty() || state.active_diff.is_some() {
        show_tab_bar(ui, editor, state, pal, &mut actions);
    }

    if state.tab_context_menu.is_some() {
        show_tab_context_menu(ui.ctx(), editor, state, pal, &mut actions);
    }

    if let Some(diff) = state.active_diff.clone() {
        show_diff_view(ui, &diff, font_size, pal, &mut actions);
        return actions;
    }

    let Some(active_idx) = editor.active_tab else {
        state.last_selected_text.clear();
        show_welcome(ui, recent_folders, pal, &mut actions);
        return actions;
    };
    if active_idx >= editor.tabs.len() {
        state.last_selected_text.clear();
        show_welcome(ui, recent_folders, pal, &mut actions);
        return actions;
    }

    // Slim 24px Breadcrumb Bar (relative path segments + clickable enclosing symbol + inline Git Blame)
    if show_breadcrumb_bar(
        ui,
        &editor.tabs[active_idx],
        workspace_root,
        intel,
        blame_info,
        pal,
    ) {
        actions.push(CodeViewAction::OpenSymbolOutline);
    }

    // Inline warning banner if dirty file was modified externally on disk
    if editor.tabs[active_idx].external_change_detected {
        show_external_change_banner(ui, active_idx, pal, &mut actions);
    }

    if state.find_open {
        show_find_bar(ui, editor, active_idx, state, pal, &mut actions);
    }

    let current_file = editor.tabs[active_idx].path.clone();
    let paused_line = match debug_state {
        DebugState::Paused {
            file: Some(paused_file),
            line,
            ..
        } => {
            if let Some(cur) = &current_file {
                if normalize_path(paused_file) == normalize_path(cur) {
                    Some(*line)
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };

    // Map of line -> optional condition for gutter rendering (gold ring on conditional BPs!)
    let breakpoints_map: HashMap<usize, Option<String>> = current_file
        .as_deref()
        .map(|p| {
            editor
                .breakpoints_detailed_for_file(p)
                .into_iter()
                .map(|bp| (bp.line, bp.condition))
                .collect()
        })
        .unwrap_or_default();

    let doc = &mut editor.tabs[active_idx];
    let editor_id = Id::new(("litepy_code_editor", active_idx, &doc.title));

    if state.pending_focus_editor {
        ui.ctx().memory_mut(|m| m.request_focus(editor_id));
        state.pending_focus_editor = false;
    }

    let editor_focused = ui.ctx().memory(|m| m.has_focus(editor_id));
    let can_undo_redo =
        !modals_blocking_hover && (editor_focused || !ui.ctx().wants_keyboard_input());

    let (
        ctrl_z,
        ctrl_y,
        ctrl_s,
        ctrl_d,
        ctrl_slash,
        ctrl_space,
        shift_tab,
        alt_up,
        alt_down,
        shift_alt_down,
        ctrl_shift_k,
    ) = if !modals_blocking_hover {
        ui.input(|i| {
            let z = i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z);
            let y = (i.modifiers.ctrl && i.key_pressed(egui::Key::Y))
                || (i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z));
            let s = i.modifiers.ctrl && i.key_pressed(egui::Key::S);
            let d = i.modifiers.ctrl && !i.modifiers.shift && !i.modifiers.alt && i.key_pressed(egui::Key::D);
            let slash = i.modifiers.ctrl && i.key_pressed(egui::Key::Slash);
            let space = i.modifiers.ctrl && i.key_pressed(egui::Key::Space);
            let stab = i.modifiers.shift && !i.modifiers.ctrl && i.key_pressed(egui::Key::Tab);
            let a_up = i.modifiers.alt
                && !i.modifiers.shift
                && !i.modifiers.ctrl
                && i.key_pressed(egui::Key::ArrowUp);
            let a_dn = i.modifiers.alt
                && !i.modifiers.shift
                && !i.modifiers.ctrl
                && i.key_pressed(egui::Key::ArrowDown);
            let sa_dn = i.modifiers.alt
                && i.modifiers.shift
                && !i.modifiers.ctrl
                && i.key_pressed(egui::Key::ArrowDown);
            let csk =
                i.modifiers.ctrl && i.modifiers.shift && !i.modifiers.alt && i.key_pressed(egui::Key::K);
            (z, y, s, d, slash, space, stab, a_up, a_dn, sa_dn, csk)
        })
    } else {
        (
            false, false, false, false, false, false, false, false, false, false, false,
        )
    };

    if ctrl_s {
        actions.push(CodeViewAction::SaveActive);
    }

    if can_undo_redo && ctrl_z {
        if doc.undo() {
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
            actions.push(CodeViewAction::BufferEdited {
                file: doc.path.clone(),
                tab_idx: active_idx,
            });
        }
    } else if can_undo_redo && ctrl_y && doc.redo() {
        state.autocomplete = None;
        state.last_autocomplete_rect = None;
        actions.push(CodeViewAction::BufferEdited {
            file: doc.path.clone(),
            tab_idx: active_idx,
        });
    }

    // Apply any pending cursor jump (from Go-to-Line, Find, or clicked completion) before reading selection
    if let Some(char_idx) = state.pending_cursor_char_idx.take() {
        if let Some(mut text_state) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
            let ccursor = egui::text::CCursor::new(char_idx);
            text_state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(ccursor)));
            text_state.store(ui.ctx(), editor_id);
        }
    }

    // Handle active autocomplete keyboard navigation (ArrowUp/ArrowDown/Tab/Enter) before TextEdit
    let mut accepted_completion: Option<(usize, usize, usize, String)> = None;
    let mut ac_nav_consumed = false;
    let mut ac_nav_moved = false;
    if let Some(ac) = state.autocomplete.as_mut() {
        let dismiss_nav = ui.input(|i| {
            i.key_pressed(egui::Key::ArrowLeft)
                || i.key_pressed(egui::Key::ArrowRight)
                || i.key_pressed(egui::Key::Home)
                || i.key_pressed(egui::Key::End)
                || i.key_pressed(egui::Key::PageUp)
                || i.key_pressed(egui::Key::PageDown)
        });
        if ac.tab_idx != active_idx || modals_blocking_hover || dismiss_nav {
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
        } else if !ac.items.is_empty() {
            let (ac_up, ac_down, ac_accept) = ui.input_mut(|i| {
                let up = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                let down = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                let tab = i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                let enter = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                (up, down, tab || enter)
            });
            if ac_up {
                ac.selected = if ac.selected == 0 {
                    ac.items.len() - 1
                } else {
                    ac.selected - 1
                };
                ac_nav_consumed = true;
                ac_nav_moved = true;
            } else if ac_down {
                ac.selected = (ac.selected + 1) % ac.items.len();
                ac_nav_consumed = true;
                ac_nav_moved = true;
            } else if ac_accept {
                let item = &ac.items[ac.selected];
                accepted_completion = Some((
                    ac.line,
                    ac.replace_start_col,
                    ac.replace_end_col,
                    item.insert_text.clone(),
                ));
                ac_nav_consumed = true;
            }
        }
    }
    if let Some((line, start_col, end_col, insert_text)) = accepted_completion {
        let new_cursor = apply_completion_to_doc(doc, line, start_col, end_col, &insert_text);
        state.pending_cursor_char_idx = Some(new_cursor);
        state.autocomplete = None;
        state.last_autocomplete_rect = None;
        actions.push(CodeViewAction::BufferEdited {
            file: doc.path.clone(),
            tab_idx: active_idx,
        });
    }

    // Smart editing shortcuts when editor is focused & no modal/autocomplete consumed the keys
    if editor_focused && !modals_blocking_hover && !ac_nav_consumed {
        // Compute selected line & char range from stored TextEdit cursor range
        let (sel_start_line, sel_end_line, sel_is_multi_line, sel_lo, sel_hi) =
            if let Some(ts) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
                if let Some(cr) = ts.cursor.char_range() {
                    let a = cr.primary.index.min(cr.secondary.index);
                    let b = cr.primary.index.max(cr.secondary.index);
                    let (la, _) = char_index_to_line_col(&doc.content, a);
                    let (lb, _) = char_index_to_line_col(&doc.content, b);
                    (la, lb, lb > la, a, b)
                } else {
                    let idx = doc.char_index_for_line(doc.cursor_line);
                    (doc.cursor_line, doc.cursor_line, false, idx, idx)
                }
            } else {
                let idx = doc.char_index_for_line(doc.cursor_line);
                (doc.cursor_line, doc.cursor_line, false, idx, idx)
            };

        if ctrl_d {
            ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::CTRL, egui::Key::D);
            });
            if let Some((w_start, w_end, word)) = DocumentTab::word_range_at(&doc.content, sel_lo)
            {
                if sel_lo == w_start && sel_hi == w_end {
                    // Word already selected -> open Find bar with word & advance to next match
                    state.find_open = true;
                    state.find_query = word.clone();
                    state.find_case_sensitive = true;
                    let matches = doc.find_matches(&word, true);
                    if !matches.is_empty() {
                        let (cur_l, cur_c0) = char_index_to_line_col(&doc.content, w_end);
                        let next_idx = matches
                            .iter()
                            .position(|&(ml, mc1)| {
                                ml > cur_l || (ml == cur_l && mc1.saturating_sub(1) >= cur_c0)
                            })
                            .unwrap_or(0);
                        state.find_match_idx = next_idx;
                        let (nl, nc1) = matches[next_idx];
                        let ls = doc.char_index_for_line(nl);
                        let ns = ls + nc1.saturating_sub(1);
                        let ne = ns + word.chars().count();
                        set_editor_selection(ui.ctx(), editor_id, ns, ne);
                        state.pending_scroll_to_line = Some(nl);
                        doc.cursor_line = nl;
                    }
                } else {
                    set_editor_selection(ui.ctx(), editor_id, w_start, w_end);
                }
            }
        } else if ctrl_slash {
            ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::CTRL, egui::Key::Slash);
            });
            doc.toggle_line_comment(sel_start_line, sel_end_line);
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
            actions.push(CodeViewAction::BufferEdited {
                file: doc.path.clone(),
                tab_idx: active_idx,
            });
        } else if alt_up {
            ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowUp);
            });
            if let Some((new_start, new_end)) = doc.move_lines_up(sel_start_line, sel_end_line) {
                let start_idx = doc.char_index_for_line(new_start);
                if new_end > new_start {
                    let end_idx = line_end_char_index(&doc.content, new_end);
                    set_editor_selection(ui.ctx(), editor_id, start_idx, end_idx);
                } else {
                    state.pending_cursor_char_idx = Some(start_idx);
                }
                doc.cursor_line = new_start;
                state.pending_scroll_to_line = Some(new_start);
                state.autocomplete = None;
                state.last_autocomplete_rect = None;
                actions.push(CodeViewAction::BufferEdited {
                    file: doc.path.clone(),
                    tab_idx: active_idx,
                });
            }
        } else if alt_down {
            ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowDown);
            });
            if let Some((new_start, new_end)) = doc.move_lines_down(sel_start_line, sel_end_line) {
                let start_idx = doc.char_index_for_line(new_start);
                if new_end > new_start {
                    let end_idx = line_end_char_index(&doc.content, new_end);
                    set_editor_selection(ui.ctx(), editor_id, start_idx, end_idx);
                } else {
                    state.pending_cursor_char_idx = Some(start_idx);
                }
                doc.cursor_line = new_start;
                state.pending_scroll_to_line = Some(new_start);
                state.autocomplete = None;
                state.last_autocomplete_rect = None;
                actions.push(CodeViewAction::BufferEdited {
                    file: doc.path.clone(),
                    tab_idx: active_idx,
                });
            }
        } else if shift_alt_down {
            ui.input_mut(|i| {
                i.consume_key(
                    egui::Modifiers::ALT | egui::Modifiers::SHIFT,
                    egui::Key::ArrowDown,
                );
            });
            let (new_start, new_end) = doc.duplicate_lines(sel_start_line, sel_end_line);
            let start_idx = doc.char_index_for_line(new_start);
            if new_end > new_start {
                let end_idx = line_end_char_index(&doc.content, new_end);
                set_editor_selection(ui.ctx(), editor_id, start_idx, end_idx);
            } else {
                state.pending_cursor_char_idx = Some(start_idx);
            }
            doc.cursor_line = new_start;
            state.pending_scroll_to_line = Some(new_start);
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
            actions.push(CodeViewAction::BufferEdited {
                file: doc.path.clone(),
                tab_idx: active_idx,
            });
        } else if ctrl_shift_k {
            ui.input_mut(|i| {
                i.consume_key(
                    egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                    egui::Key::K,
                );
            });
            let target_line = doc.delete_lines(sel_start_line, sel_end_line);
            let target_idx = doc.char_index_for_line(target_line);
            doc.cursor_line = target_line;
            state.pending_cursor_char_idx = Some(target_idx);
            state.pending_scroll_to_line = Some(target_line);
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
            actions.push(CodeViewAction::BufferEdited {
                file: doc.path.clone(),
                tab_idx: active_idx,
            });
        } else if shift_tab {
            ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab);
            });
            doc.indent_lines(sel_start_line, sel_end_line, tab_size.max(2), true);
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
            actions.push(CodeViewAction::BufferEdited {
                file: doc.path.clone(),
                tab_idx: active_idx,
            });
        } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)) {
            let step = tab_size.max(2);
            if sel_is_multi_line {
                doc.indent_lines(sel_start_line, sel_end_line, step, false);
            } else {
                let prev = doc.content.clone();
                let lo_b = char_to_byte_index(&doc.content, sel_lo);
                let hi_b = char_to_byte_index(&doc.content, sel_hi);
                let spaces = " ".repeat(step);
                doc.content.replace_range(lo_b..hi_b, &spaces);
                doc.push_undo(prev);
                state.pending_cursor_char_idx = Some(sel_lo + step);
            }
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
            actions.push(CodeViewAction::BufferEdited {
                file: doc.path.clone(),
                tab_idx: active_idx,
            });
        } else if !ctrl_space
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            let is_python = doc.extension().eq_ignore_ascii_case("py")
                || doc.extension().eq_ignore_ascii_case("pyi");
            let indent_str = DocumentTab::smart_newline_indent(
                &doc.content,
                sel_lo,
                tab_size.max(2),
                is_python,
            );
            let prev = doc.content.clone();
            let lo_b = char_to_byte_index(&doc.content, sel_lo);
            let hi_b = char_to_byte_index(&doc.content, sel_hi);
            doc.content.replace_range(lo_b..hi_b, &indent_str);
            doc.push_undo(prev);
            let new_char = sel_lo + indent_str.chars().count();
            state.pending_cursor_char_idx = Some(new_char);
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
            actions.push(CodeViewAction::BufferEdited {
                file: doc.path.clone(),
                tab_idx: active_idx,
            });
        }
    }

    // Track single typed character for auto-pair & autocomplete trigger
    let typed_single_char: Option<char> = if editor_focused && !modals_blocking_hover {
        ui.input(|i| {
            i.events.iter().find_map(|ev| match ev {
                egui::Event::Text(t) if t.chars().count() == 1 => t.chars().next(),
                _ => None,
            })
        })
    } else {
        None
    };

    if let Some(char_idx) = state.pending_cursor_char_idx.take() {
        if let Some(mut text_state) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
            let ccursor = egui::text::CCursor::new(char_idx);
            text_state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(ccursor)));
            text_state.store(ui.ctx(), editor_id);
        }
    }

    let has_potential_edit_event = ui.input(|i| {
        i.events.iter().any(|ev| {
            matches!(
                ev,
                egui::Event::Text(_)
                    | egui::Event::Paste(_)
                    | egui::Event::Cut
                    | egui::Event::Key { pressed: true, .. }
            )
        })
    });
    let pre_edit_snapshot = if has_potential_edit_event {
        Some(doc.content.clone())
    } else {
        None
    };

    let line_count = doc.line_count().max(1);
    let ext = doc.extension().to_string();
    let font_id = FontId::monospace(font_size);
    let row_height = ui.fonts(|f| f.row_height(&font_id));
    let top_margin = 6.0_f32;
    let digits = line_count.to_string().len().max(3);
    let gutter_width = 28.0 + (digits as f32) * (font_size * 0.64);
    let avail_editor_w = (ui.available_width() - gutter_width).max(200.0);
    let wrap_text_width = (avail_editor_w - 22.0).max(160.0);
    let wrap_width_px = wrap_text_width.round() as i32;

    let cached_line_ys: Option<Vec<f32>> = if word_wrap {
        state.wrapped_line_ys_cache.as_ref().and_then(|c| {
            if c.tab_idx == active_idx
                && c.content_len == doc.content.len()
                && c.wrap_width_px == wrap_width_px
                && c.font_size_bits == font_size.to_bits()
                && !c.line_ys.is_empty()
            {
                Some(c.line_ys.clone())
            } else {
                None
            }
        })
    } else {
        None
    };

    let total_height = if let Some(c) = state
        .wrapped_line_ys_cache
        .as_ref()
        .filter(|_| word_wrap && cached_line_ys.is_some())
    {
        c.total_galley_h.max((line_count.max(32) as f32) * row_height) + top_margin * 2.0 + 48.0
    } else {
        (line_count.max(32) as f32) * row_height + top_margin * 2.0 + 48.0
    };

    let line_y_offset = |idx0: usize| -> f32 {
        if let Some(ys) = &cached_line_ys {
            ys.get(idx0)
                .copied()
                .unwrap_or((idx0 as f32) * row_height)
        } else {
            (idx0 as f32) * row_height
        }
    };
    let line_height_for = |idx0: usize| -> f32 {
        if let Some(ys) = &cached_line_ys {
            if let (Some(&y0), Some(&y1)) = (ys.get(idx0), ys.get(idx0 + 1)) {
                (y1 - y0).max(row_height)
            } else {
                row_height
            }
        } else {
            row_height
        }
    };
    let rel_y_to_line = |rel_y: f32| -> usize {
        if let Some(ys) = &cached_line_ys {
            let idx = ys.partition_point(|&ly| ly <= rel_y).saturating_sub(1);
            (idx + 1).clamp(1, line_count)
        } else {
            ((rel_y / row_height).floor() as usize + 1).clamp(1, line_count)
        }
    };

    let mut hover_to_render: Option<(HoverInfo, Pos2)> = None;
    let mut diag_hover_to_render: Option<(Diagnostic, Pos2)> = None;
    let diag_lines: HashMap<usize, DiagnosticSeverity> = {
        let mut m = HashMap::new();
        for d in diagnostics {
            m.entry(d.line)
                .and_modify(|sev| {
                    if d.severity == DiagnosticSeverity::Error {
                        *sev = DiagnosticSeverity::Error;
                    }
                })
                .or_insert(d.severity);
        }
        m
    };

    egui::Frame::none()
        .fill(pal.bg_editor)
        .inner_margin(Margin::same(0.0))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt(("code_scroll_v", active_idx))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;

                        let (gutter_rect, gutter_resp) = ui.allocate_exact_size(
                            Vec2::new(gutter_width, total_height),
                            Sense::click(),
                        );

                        let painter = ui.painter_at(gutter_rect);
                        painter.rect_filled(gutter_rect, Rounding::ZERO, pal.bg_editor);
                        painter.line_segment(
                            [gutter_rect.right_top(), gutter_rect.right_bottom()],
                            Stroke::new(1.0_f32, pal.border),
                        );

                        let hover_line = gutter_resp.hover_pos().map(|pos| {
                            let rel_y = (pos.y - (gutter_rect.top() + top_margin)).max(0.0);
                            rel_y_to_line(rel_y)
                        });

                        let clip = ui.clip_rect();
                        let rel_clip_top = (clip.top() - (gutter_rect.top() + top_margin)).max(0.0);
                        let rel_clip_bottom =
                            (clip.bottom() - (gutter_rect.top() + top_margin)).max(0.0);
                        let first_visible = if let Some(ys) = &cached_line_ys {
                            ys.partition_point(|&ly| ly < rel_clip_top).saturating_sub(1)
                        } else {
                            ((rel_clip_top / row_height).floor() as usize).min(line_count)
                        };
                        let end_line = if let Some(ys) = &cached_line_ys {
                            (ys.partition_point(|&ly| ly <= rel_clip_bottom) + 1).min(line_count)
                        } else {
                            ((rel_clip_bottom / row_height).ceil() as usize + 1).min(line_count)
                        };

                        for idx0 in first_visible..end_line {
                            let line_num = idx0 + 1;
                            let y = gutter_rect.top() + top_margin + line_y_offset(idx0);
                            let lh = line_height_for(idx0);
                            let line_rect = Rect::from_min_size(
                                Pos2::new(gutter_rect.left(), y),
                                Vec2::new(gutter_width - 1.0, lh),
                            );

                            if paused_line == Some(line_num) {
                                painter.rect_filled(line_rect, Rounding::ZERO, pal.debug_line_bg);
                            } else if doc.cursor_line == line_num {
                                painter.rect_filled(line_rect, Rounding::ZERO, pal.current_line_bg);
                            }

                            let bp_center =
                                Pos2::new(gutter_rect.left() + 12.0, y + row_height * 0.5);
                            if let Some(cond_opt) = breakpoints_map.get(&line_num) {
                                icons::paint_breakpoint_gem(
                                    &painter,
                                    bp_center,
                                    4.6,
                                    pal.breakpoint_red,
                                );
                                if cond_opt.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                                    painter.circle_stroke(
                                        bp_center,
                                        6.4,
                                        Stroke::new(1.5_f32, pal.warning),
                                    );
                                }
                            } else if hover_line == Some(line_num) && current_file.is_some() {
                                painter.circle_filled(
                                    bp_center,
                                    4.2,
                                    pal.breakpoint_red.gamma_multiply(0.32),
                                );
                            }

                            if paused_line == Some(line_num) {
                                let pill_r = Rect::from_center_size(bp_center, Vec2::new(14.0, 14.0));
                                painter.rect_filled(
                                    pill_r,
                                    Rounding::same(5.0),
                                    pal.folder_soft,
                                );
                                let tri_r = Rect::from_center_size(bp_center, Vec2::splat(10.5));
                                icons::paint_icon(&painter, tri_r, Icon::Play, pal.debug_arrow);
                            }

                            let num_color = if paused_line == Some(line_num) {
                                pal.debug_arrow
                            } else if diag_lines.get(&line_num) == Some(&DiagnosticSeverity::Error) {
                                pal.danger
                            } else if doc.cursor_line == line_num {
                                pal.accent
                            } else {
                                pal.text_muted
                            };

                            if let Some(&sev) = diag_lines.get(&line_num) {
                                if !breakpoints_map.contains_key(&line_num)
                                    && paused_line != Some(line_num)
                                {
                                    let dot_c = if sev == DiagnosticSeverity::Error {
                                        pal.danger
                                    } else {
                                        pal.warning
                                    };
                                    painter.circle_filled(
                                        Pos2::new(gutter_rect.left() + 12.0, y + row_height * 0.5),
                                        3.2,
                                        dot_c,
                                    );
                                }
                            }

                            // Crisp 2.5px vertical Git Gutter Diff indicator along the right edge
                            if let Some(&diff_kind) = gutter_diff.get(&line_num) {
                                match diff_kind {
                                    GutterDiffKind::Added => {
                                        let bar = Rect::from_min_max(
                                            Pos2::new(gutter_rect.right() - 4.0, y + 1.0),
                                            Pos2::new(gutter_rect.right() - 1.5, y + lh - 1.0),
                                        );
                                        painter.rect_filled(bar, Rounding::same(1.0), pal.success);
                                    }
                                    GutterDiffKind::Modified => {
                                        let bar = Rect::from_min_max(
                                            Pos2::new(gutter_rect.right() - 4.0, y + 1.0),
                                            Pos2::new(gutter_rect.right() - 1.5, y + lh - 1.0),
                                        );
                                        painter.rect_filled(bar, Rounding::same(1.0), pal.warning);
                                    }
                                    GutterDiffKind::Deleted => {
                                        let ty = y + lh - 2.0;
                                        let tx = gutter_rect.right() - 1.5;
                                        painter.add(egui::Shape::convex_polygon(
                                            vec![
                                                Pos2::new(tx - 5.0, ty),
                                                Pos2::new(tx, ty - 3.5),
                                                Pos2::new(tx, ty + 3.5),
                                            ],
                                            pal.danger,
                                            Stroke::NONE,
                                        ));
                                    }
                                }
                            }

                            painter.text(
                                Pos2::new(gutter_rect.right() - 10.0, y + row_height * 0.5),
                                Align2::RIGHT_CENTER,
                                line_num.to_string(),
                                font_id.clone(),
                                num_color,
                            );
                        }

                        if gutter_resp.secondary_clicked() {
                            if let Some(pos) = gutter_resp.interact_pointer_pos() {
                                let rel_y = (pos.y - (gutter_rect.top() + top_margin)).max(0.0);
                                let clicked_line = rel_y_to_line(rel_y);
                                if let Some(file) = &current_file {
                                    actions.push(CodeViewAction::EditBreakpointCondition {
                                        file: file.clone(),
                                        line: clicked_line,
                                        pos,
                                    });
                                }
                            }
                        } else if gutter_resp.clicked() {
                            if let Some(pos) = gutter_resp.interact_pointer_pos() {
                                let rel_y = (pos.y - (gutter_rect.top() + top_margin)).max(0.0);
                                let clicked_line = rel_y_to_line(rel_y);
                                if let Some(file) = &current_file {
                                    actions.push(CodeViewAction::ToggleBreakpoint {
                                        file: file.clone(),
                                        line: clicked_line,
                                    });
                                }
                            }
                        }

                        if let Some(target_line) = state.pending_scroll_to_line.take() {
                            let target_idx0 = target_line.saturating_sub(1);
                            let target_y =
                                gutter_rect.top() + top_margin + line_y_offset(target_idx0);
                            let target_rect = Rect::from_min_size(
                                Pos2::new(gutter_rect.left(), target_y),
                                Vec2::new(gutter_width, row_height * 3.0),
                            );
                            ui.scroll_to_rect(target_rect, Some(Align::Center));
                        }

                        ScrollArea::horizontal()
                            .id_salt(("code_scroll_h", active_idx))
                            .enable_scrolling(!word_wrap)
                            .scroll_bar_visibility(if word_wrap {
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden
                            } else {
                                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
                            })
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let min_width = if word_wrap {
                                    wrap_text_width
                                } else {
                                    ui.available_width().max(400.0)
                                };

                                let canvas_origin = ui.cursor().min;
                                let band_w = if word_wrap {
                                    avail_editor_w
                                } else {
                                    min_width.max(2400.0)
                                };
                                if let Some(pl) = paused_line {
                                    let idx0 = pl.saturating_sub(1);
                                    let y = canvas_origin.y + top_margin + line_y_offset(idx0);
                                    let band = Rect::from_min_size(
                                        Pos2::new(canvas_origin.x, y),
                                        Vec2::new(band_w, line_height_for(idx0)),
                                    );
                                    ui.painter().rect_filled(band, Rounding::ZERO, pal.debug_line_bg);
                                } else {
                                    let idx0 = doc.cursor_line.saturating_sub(1);
                                    let y = canvas_origin.y + top_margin + line_y_offset(idx0);
                                    let band = Rect::from_min_size(
                                        Pos2::new(canvas_origin.x, y),
                                        Vec2::new(band_w, line_height_for(idx0)),
                                    );
                                    ui.painter().rect_filled(
                                        band,
                                        Rounding::ZERO,
                                        pal.current_line_bg,
                                    );
                                }

                                let mut layouter =
                                    |ui: &egui::Ui, string: &str, wrap_width: f32| {
                                        let mut layout_job = highlighter.highlight_to_layout_job(
                                            string,
                                            &ext,
                                            font_size,
                                            paused_line,
                                        );
                                        if word_wrap {
                                            layout_job.wrap.max_width = wrap_width.max(120.0);
                                        }
                                        ui.fonts(|f| f.layout_job(layout_job))
                                    };

                                let output = egui::TextEdit::multiline(&mut doc.content)
                                    .id(editor_id)
                                    .font(font_id.clone())
                                    .frame(false)
                                    .margin(Margin::symmetric(10.0, top_margin))
                                    .code_editor()
                                    .lock_focus(true)
                                    .desired_width(min_width)
                                    .desired_rows(line_count.max(32))
                                    .layouter(&mut layouter)
                                    .show(ui);

                                if word_wrap {
                                    let mut line_ys = Vec::with_capacity(line_count);
                                    if output.galley.rows.is_empty() {
                                        line_ys.push(0.0);
                                    } else {
                                        line_ys.push(output.galley.rows[0].rect.top());
                                        for (ri, row) in output.galley.rows.iter().enumerate() {
                                            if row.ends_with_newline {
                                                if let Some(next_row) =
                                                    output.galley.rows.get(ri + 1)
                                                {
                                                    line_ys.push(next_row.rect.top());
                                                } else {
                                                    line_ys.push(row.rect.bottom());
                                                }
                                            }
                                        }
                                    }
                                    let new_cache = WrappedLineCache {
                                        tab_idx: active_idx,
                                        content_len: doc.content.len(),
                                        wrap_width_px,
                                        font_size_bits: font_size.to_bits(),
                                        line_ys,
                                        total_galley_h: output.galley.size().y,
                                    };
                                    let needs_repaint =
                                        state.wrapped_line_ys_cache.as_ref().is_none_or(|old| {
                                            old.tab_idx != new_cache.tab_idx
                                                || old.content_len != new_cache.content_len
                                                || old.wrap_width_px != new_cache.wrap_width_px
                                                || old.font_size_bits != new_cache.font_size_bits
                                                || (old.total_galley_h - new_cache.total_galley_h)
                                                    .abs()
                                                    > 1.0
                                        });
                                    state.wrapped_line_ys_cache = Some(new_cache);
                                    if needs_repaint {
                                        ui.ctx().request_repaint();
                                    }
                                } else {
                                    state.wrapped_line_ys_cache = None;
                                }

                                if output.response.changed() {
                                    state.hover_cache = None;
                                    let mut auto_paired = false;
                                    if let (Some(ch), Some(cr)) =
                                        (typed_single_char, output.cursor_range)
                                    {
                                        if let Some(close_ch) = DocumentTab::auto_pair_closing(ch) {
                                            let idx = cr.primary.ccursor.index;
                                            let byte_pos = char_to_byte_index(&doc.content, idx);
                                            let next_ch = doc.content[byte_pos..].chars().next();
                                            let should_pair = next_ch.is_none_or(|n| {
                                                n.is_whitespace()
                                                    || matches!(n, ')' | ']' | '}' | ',' | ':' | ';')
                                            });
                                            if should_pair {
                                                doc.content.insert(byte_pos, close_ch);
                                                state.pending_cursor_char_idx = Some(idx);
                                                auto_paired = true;
                                            }
                                        }
                                    }

                                    if let Some(prev) = pre_edit_snapshot {
                                        if !auto_paired
                                            && tab_size > 0
                                            && doc.content.contains('\t')
                                            && !prev.contains('\t')
                                        {
                                            let spaces = " ".repeat(tab_size);
                                            doc.content = doc.content.replace('\t', &spaces);
                                        }
                                        doc.push_undo_coalesced(prev);
                                    } else {
                                        doc.is_dirty = true;
                                    }
                                    actions.push(CodeViewAction::BufferEdited {
                                        file: doc.path.clone(),
                                        tab_idx: active_idx,
                                    });

                                    // Auto-trigger autocomplete on '.' or identifier prefix >= 2 chars (or backspace while open)
                                    if let Some(cr) = output.cursor_range {
                                        let c_idx = cr.primary.ccursor.index;
                                        let (cl, cc) = char_index_to_line_col(&doc.content, c_idx);
                                        let trigger = typed_single_char == Some('.')
                                            || typed_single_char
                                                .is_some_and(|c| c.is_alphanumeric() || c == '_')
                                            || (state.autocomplete.is_some()
                                                && ui.input(|i| {
                                                    i.key_pressed(egui::Key::Backspace)
                                                }));
                                        if trigger {
                                            let prev_is_dot = c_idx > 0
                                                && doc.content[..char_to_byte_index(
                                                    &doc.content,
                                                    c_idx,
                                                )]
                                                    .ends_with('.');
                                            if let Some((rs, re, items)) = intel.complete(
                                                doc.path.as_deref(),
                                                &doc.content,
                                                cl,
                                                cc,
                                            ) {
                                                let prefix_len = re.saturating_sub(rs);
                                                if !items.is_empty()
                                                    && (typed_single_char == Some('.')
                                                        || prev_is_dot
                                                        || prefix_len >= 2)
                                                {
                                                    let caret_rect = output
                                                        .galley
                                                        .pos_from_ccursor(cr.primary.ccursor);
                                                    let anchor = Pos2::new(
                                                        output.galley_pos.x + caret_rect.min.x,
                                                        output.galley_pos.y + caret_rect.max.y + 4.0,
                                                    );
                                                    state.autocomplete = Some(AutocompletePopup {
                                                        tab_idx: active_idx,
                                                        line: cl,
                                                        replace_start_col: rs,
                                                        replace_end_col: re,
                                                        items,
                                                        selected: 0,
                                                        anchor,
                                                    });
                                                } else {
                                                    state.autocomplete = None;
                                                    state.last_autocomplete_rect = None;
                                                }
                                            } else {
                                                state.autocomplete = None;
                                                state.last_autocomplete_rect = None;
                                            }
                                        } else {
                                            state.autocomplete = None;
                                            state.last_autocomplete_rect = None;
                                        }
                                    }
                                } else if ctrl_space && output.response.has_focus() {
                                    if let Some(cr) = output.cursor_range {
                                        let c_idx = cr.primary.ccursor.index;
                                        let (cl, cc) = char_index_to_line_col(&doc.content, c_idx);
                                        if let Some((rs, re, items)) = intel.complete(
                                            doc.path.as_deref(),
                                            &doc.content,
                                            cl,
                                            cc,
                                        ) {
                                            if !items.is_empty() {
                                                let caret_rect = output
                                                    .galley
                                                    .pos_from_ccursor(cr.primary.ccursor);
                                                let anchor = Pos2::new(
                                                    output.galley_pos.x + caret_rect.min.x,
                                                    output.galley_pos.y + caret_rect.max.y + 4.0,
                                                );
                                                state.autocomplete = Some(AutocompletePopup {
                                                    tab_idx: active_idx,
                                                    line: cl,
                                                    replace_start_col: rs,
                                                    replace_end_col: re,
                                                    items,
                                                    selected: 0,
                                                    anchor,
                                                });
                                            }
                                        }
                                    }
                                }

                                // Crisp 1px vertical Indent Guides for visible indented lines
                                if show_indent_guides && tab_size >= 2 {
                                    let char_w = ui.fonts(|f| f.glyph_width(&font_id, ' '));
                                    let step_px = (tab_size as f32) * char_w;
                                    let text_left = output.galley_pos.x;
                                    let text_top = output.galley_pos.y;
                                    let clip_v = ui.clip_rect();
                                    let active_indent_spaces = doc
                                        .content
                                        .split('\n')
                                        .nth(doc.cursor_line.saturating_sub(1))
                                        .map(|l| count_leading_spaces(l, tab_size))
                                        .unwrap_or(0);
                                    let active_level = active_indent_spaces / tab_size;

                                    for (idx0, raw_line) in doc.content.split('\n').enumerate() {
                                        let y0 = text_top + line_y_offset(idx0);
                                        let lh = line_height_for(idx0);
                                        if y0 + lh < clip_v.top() {
                                            continue;
                                        }
                                        if y0 > clip_v.bottom() {
                                            break;
                                        }
                                        let spaces = count_leading_spaces(raw_line, tab_size);
                                        let levels = spaces / tab_size;
                                        for lvl in 1..=levels {
                                            let gx = (text_left + (lvl as f32) * step_px).round() + 0.5;
                                            let is_active_lvl =
                                                idx0 + 1 == doc.cursor_line && lvl == active_level;
                                            let col = if is_active_lvl {
                                                pal.accent.gamma_multiply(0.45)
                                            } else {
                                                pal.border.gamma_multiply(0.85)
                                            };
                                            ui.painter().line_segment(
                                                [Pos2::new(gx, y0), Pos2::new(gx, y0 + lh)],
                                                Stroke::new(1.0_f32, col),
                                            );
                                        }
                                    }
                                }

                                if let Some(cr) = output.cursor_range {
                                    let c_idx = cr.primary.ccursor.index;
                                    let sel_lo = cr.primary.ccursor.index.min(cr.secondary.ccursor.index);
                                    let sel_hi = cr.primary.ccursor.index.max(cr.secondary.ccursor.index);
                                    if sel_hi > sel_lo {
                                        let b0 = char_to_byte_index(&doc.content, sel_lo);
                                        let b1 = char_to_byte_index(&doc.content, sel_hi);
                                        state.last_selected_text = doc.content[b0..b1].to_string();
                                    } else {
                                        state.last_selected_text.clear();
                                    }
                                    doc.update_cursor_from_char_index(c_idx);

                                    // Same-identifier occurrence highlighting
                                    if let Some((ws, we, word)) =
                                        DocumentTab::word_range_at(&doc.content, c_idx)
                                    {
                                        let sel_matches_word =
                                            sel_lo == sel_hi || (sel_lo == ws && sel_hi == we);
                                        if sel_matches_word && word.chars().count() >= 2 {
                                            let occs = DocumentTab::find_word_occurrences(
                                                &doc.content,
                                                &word,
                                                160,
                                            );
                                            if occs.len() > 1 {
                                                let occ_fill = pal.secondary.gamma_multiply(
                                                    if pal.is_dark { 0.22 } else { 0.16 },
                                                );
                                                let occ_stroke = Stroke::new(
                                                    1.0_f32,
                                                    pal.secondary.gamma_multiply(0.38),
                                                );
                                                for (os, oe) in occs {
                                                    if os == ws && oe == we {
                                                        continue;
                                                    }
                                                    let r0 = output.galley.pos_from_ccursor(
                                                        egui::text::CCursor::new(os),
                                                    );
                                                    let r1 = output.galley.pos_from_ccursor(
                                                        egui::text::CCursor::new(oe),
                                                    );
                                                    if (r1.min.y - r0.min.y).abs() < 2.0
                                                        && r1.min.x > r0.min.x
                                                    {
                                                        let rect = Rect::from_min_max(
                                                            output.galley_pos + r0.min.to_vec2(),
                                                            Pos2::new(
                                                                output.galley_pos.x + r1.min.x,
                                                                output.galley_pos.y
                                                                    + r0.max.y.max(r0.min.y + row_height),
                                                            ),
                                                        );
                                                        ui.painter().rect_filled(
                                                            rect,
                                                            Rounding::same(3.0),
                                                            occ_fill,
                                                        );
                                                        ui.painter().rect_stroke(
                                                            rect,
                                                            Rounding::same(3.0),
                                                            occ_stroke,
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    if let Some((b1, b2)) =
                                        DocumentTab::find_matching_bracket(&doc.content, c_idx)
                                    {
                                        let fill = pal
                                            .accent
                                            .gamma_multiply(if pal.is_dark { 0.28 } else { 0.22 });
                                        let stroke =
                                            Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.65));
                                        for bi in [b1, b2] {
                                            let r0 = output
                                                .galley
                                                .pos_from_ccursor(egui::text::CCursor::new(bi));
                                            let r1 = output
                                                .galley
                                                .pos_from_ccursor(egui::text::CCursor::new(bi + 1));
                                            let char_w = if (r1.min.y - r0.min.y).abs() < 1.0
                                                && r1.min.x > r0.min.x
                                            {
                                                r1.min.x - r0.min.x
                                            } else {
                                                font_size * 0.62
                                            };
                                            let br = Rect::from_min_size(
                                                output.galley_pos + r0.min.to_vec2(),
                                                Vec2::new(char_w, r0.height().max(row_height)),
                                            )
                                            .expand2(Vec2::new(1.0, 0.0));
                                            ui.painter().rect_filled(br, Rounding::same(3.0), fill);
                                            ui.painter()
                                                .rect_stroke(br, Rounding::same(3.0), stroke);
                                        }
                                    }
                                }

                                // Wavy coral-red squiggly underlines for live Python syntax diagnostics
                                for diag in diagnostics {
                                    if diag.line == 0 || diag.line > line_count {
                                        continue;
                                    }
                                    let line_start = doc.char_index_for_line(diag.line);
                                    let line_text = doc
                                        .content
                                        .split('\n')
                                        .nth(diag.line - 1)
                                        .unwrap_or("");
                                    let line_chars = line_text.chars().count();
                                    let (start_col, end_col) = if diag.end_col > diag.col {
                                        (
                                            diag.col.min(line_chars),
                                            diag.end_col.min(line_chars.max(1)),
                                        )
                                    } else {
                                        let lead = line_text
                                            .chars()
                                            .take_while(|c| c.is_whitespace())
                                            .count();
                                        let end = line_text.trim_end().chars().count();
                                        if end > lead {
                                            (lead, end)
                                        } else {
                                            (0, line_chars.max(1))
                                        }
                                    };
                                    let r0 = output.galley.pos_from_ccursor(
                                        egui::text::CCursor::new(line_start + start_col),
                                    );
                                    let r1 = output.galley.pos_from_ccursor(
                                        egui::text::CCursor::new(
                                            line_start + end_col.max(start_col + 1),
                                        ),
                                    );
                                    let x0 = output.galley_pos.x + r0.min.x;
                                    let x1 = if (r1.min.y - r0.min.y).abs() < 2.0
                                        && r1.min.x > r0.min.x + 2.0
                                    {
                                        output.galley_pos.x + r1.min.x
                                    } else {
                                        x0 + (font_size * 0.62 * 3.0).max(16.0)
                                    };
                                    let wave_y = output.galley_pos.y + r0.max.y - 1.5;
                                    let wave_col = if diag.severity == DiagnosticSeverity::Error {
                                        pal.danger
                                    } else {
                                        pal.warning
                                    };
                                    draw_wavy_underline(ui.painter(), x0, x1, wave_y, wave_col);
                                }

                                // Ctrl+Click Go-to-Definition & Hover Tooltip resolution
                                let hover_blocked = modals_blocking_hover
                                    || state.tab_context_menu.is_some()
                                    || state.autocomplete.is_some()
                                    || ui.input(|i| {
                                        i.pointer.any_down() && !i.pointer.primary_clicked()
                                    });

                                if hover_blocked {
                                    state.hover_cache = None;
                                    state.last_hover_card_rect = None;
                                } else {
                                    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                                    let over_card = pointer_pos.is_some_and(|p| {
                                        state
                                            .last_hover_card_rect
                                            .is_some_and(|r| r.expand(4.0).contains(p))
                                    });
                                    let ctrl_held =
                                        ui.input(|i| i.modifiers.ctrl || i.modifiers.command);

                                    if let Some(p_pos) = pointer_pos {
                                        if output.response.rect.contains(p_pos) && !over_card {
                                            let local = p_pos - output.galley_pos;
                                            let cursor = output.galley.cursor_from_pos(local);
                                            let (h_line, h_col) = char_index_to_line_col(
                                                &doc.content,
                                                cursor.ccursor.index,
                                            );
                                            if let Some(d) = diagnostics
                                                .iter()
                                                .find(|d| d.line == h_line)
                                            {
                                                let caret_r = output
                                                    .galley
                                                    .pos_from_ccursor(cursor.ccursor);
                                                diag_hover_to_render = Some((
                                                    d.clone(),
                                                    output.galley_pos + caret_r.min.to_vec2(),
                                                ));
                                            }

                                            if let Some(tok) =
                                                CodeIntel::token_at(&doc.content, h_line, h_col)
                                            {
                                                let line_start =
                                                    doc.char_index_for_line(tok.line);
                                                let start_idx = line_start + tok.start_col;
                                                let end_idx = line_start + tok.end_col;
                                                let start_pos = output.galley_pos
                                                    + output
                                                        .galley
                                                        .pos_from_ccursor(
                                                            egui::text::CCursor::new(start_idx),
                                                        )
                                                        .min
                                                        .to_vec2();
                                                let end_rect = output.galley.pos_from_ccursor(
                                                    egui::text::CCursor::new(end_idx),
                                                );
                                                let end_x =
                                                    output.galley_pos.x + end_rect.max.x;
                                                let underline_y =
                                                    output.galley_pos.y + end_rect.max.y - 1.0;

                                                // Check cache or resolve hover info once per hovered token
                                                let key = HoverTargetKey {
                                                    tab_idx: active_idx,
                                                    content_len: doc.content.len(),
                                                    line: tok.line,
                                                    start_col: tok.start_col,
                                                };
                                                let same_target = state
                                                    .hover_cache
                                                    .as_ref()
                                                    .is_some_and(|c| {
                                                        c.key.tab_idx == key.tab_idx
                                                            && c.key.content_len == key.content_len
                                                            && c.key.line == key.line
                                                            && c.key.start_col == key.start_col
                                                    });
                                                if !same_target {
                                                    let info = intel.resolve_hover(
                                                        doc.path.as_deref(),
                                                        &doc.content,
                                                        tok.line,
                                                        tok.start_col,
                                                    );
                                                    state.hover_cache = Some(HoverCache {
                                                        key,
                                                        since: Instant::now(),
                                                        anchor: Pos2::new(
                                                            start_pos.x,
                                                            start_pos.y,
                                                        ),
                                                        info,
                                                    });
                                                }

                                                // Ctrl+Hover underline + Ctrl+Click jump
                                                if ctrl_held {
                                                    let def_loc = state
                                                        .hover_cache
                                                        .as_ref()
                                                        .and_then(|c| c.info.as_ref())
                                                        .and_then(|i| i.location.clone())
                                                        .or_else(|| {
                                                            intel.resolve_definition(
                                                                doc.path.as_deref(),
                                                                &doc.content,
                                                                tok.line,
                                                                tok.start_col,
                                                            )
                                                        });
                                                    if let Some(def_loc) = def_loc {
                                                        ui.ctx().set_cursor_icon(
                                                            egui::CursorIcon::PointingHand,
                                                        );
                                                        ui.painter().line_segment(
                                                            [
                                                                Pos2::new(start_pos.x, underline_y),
                                                                Pos2::new(end_x, underline_y),
                                                            ],
                                                            Stroke::new(1.6_f32, pal.accent),
                                                        );
                                                        if ui.input(|i| {
                                                            i.pointer.primary_clicked()
                                                        }) {
                                                            state.hover_cache = None;
                                                            state.last_hover_card_rect = None;
                                                            actions.push(
                                                                CodeViewAction::JumpToDefinition(
                                                                    def_loc,
                                                                ),
                                                            );
                                                        }
                                                    }
                                                }

                                                // Show hover card after ~220ms rest, or immediately while Ctrl is held
                                                if let Some(cache) = &state.hover_cache {
                                                    if let Some(info) = &cache.info {
                                                        let elapsed = cache.since.elapsed();
                                                        if ctrl_held
                                                            || elapsed
                                                                >= Duration::from_millis(220)
                                                        {
                                                            hover_to_render =
                                                                Some((info.clone(), cache.anchor));
                                                        } else {
                                                            let remain =
                                                                Duration::from_millis(230)
                                                                    .saturating_sub(elapsed);
                                                            ui.ctx().request_repaint_after(remain);
                                                        }
                                                    }
                                                }
                                            } else {
                                                state.hover_cache = None;
                                                state.last_hover_card_rect = None;
                                            }
                                        } else if over_card {
                                            if let Some(cache) = &state.hover_cache {
                                                if let Some(info) = &cache.info {
                                                    hover_to_render =
                                                        Some((info.clone(), cache.anchor));
                                                }
                                            }
                                        } else {
                                            state.hover_cache = None;
                                            state.last_hover_card_rect = None;
                                        }
                                    }
                                }
                            });
                    });
                });
        });

    // Render Autocomplete popup if active (takes priority over hover card)
    if let Some(ac) = state.autocomplete.clone() {
        if ac.tab_idx == active_idx && !modals_blocking_hover {
            let (clicked_idx, pop_rect) =
                show_autocomplete_popup(ui.ctx(), &ac, ac_nav_moved, pal);
            state.last_autocomplete_rect = Some(pop_rect);
            if let Some(clicked_idx) = clicked_idx {
                if let Some(item) = ac.items.get(clicked_idx) {
                    let doc = &mut editor.tabs[active_idx];
                    let new_cursor = apply_completion_to_doc(
                        doc,
                        ac.line,
                        ac.replace_start_col,
                        ac.replace_end_col,
                        &item.insert_text,
                    );
                    state.pending_cursor_char_idx = Some(new_cursor);
                    state.pending_focus_editor = true;
                    actions.push(CodeViewAction::BufferEdited {
                        file: doc.path.clone(),
                        tab_idx: active_idx,
                    });
                }
                state.autocomplete = None;
                state.last_autocomplete_rect = None;
            } else if ui.ctx().input(|i| i.pointer.any_pressed()) {
                if let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos()) {
                    if !pop_rect.contains(pos) {
                        state.autocomplete = None;
                        state.last_autocomplete_rect = None;
                    }
                }
            }
        } else {
            state.autocomplete = None;
            state.last_autocomplete_rect = None;
        }
    } else if let Some((info, anchor)) = hover_to_render {
        state.last_autocomplete_rect = None;
        let line_diag = diag_hover_to_render.as_ref().map(|(d, _)| d);
        state.last_hover_card_rect = Some(show_hover_tooltip_card(
            ui.ctx(),
            &info,
            line_diag,
            anchor,
            row_height,
            pal,
        ));
    } else if let Some((diag, anchor)) = diag_hover_to_render {
        state.last_autocomplete_rect = None;
        state.last_hover_card_rect = Some(show_diagnostic_hover_card(
            ui.ctx(),
            &diag,
            anchor,
            row_height,
            pal,
        ));
    } else {
        state.last_autocomplete_rect = None;
        state.last_hover_card_rect = None;
    }

    actions
}

fn count_leading_spaces(line: &str, tab_size: usize) -> usize {
    let mut n = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => n += 1,
            '\t' => n += tab_size.max(1),
            _ => break,
        }
    }
    n
}

fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn line_end_char_index(content: &str, line_1based: usize) -> usize {
    let mut cur_line = 1usize;
    for (idx, ch) in content.chars().enumerate() {
        if ch == '\n' {
            if cur_line == line_1based {
                return idx;
            }
            cur_line += 1;
        }
    }
    content.chars().count()
}

fn set_editor_selection(ctx: &egui::Context, editor_id: Id, start_char: usize, end_char: usize) {
    if let Some(mut text_state) = egui::TextEdit::load_state(ctx, editor_id) {
        text_state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(start_char),
                egui::text::CCursor::new(end_char),
            )));
        text_state.store(ctx, editor_id);
    }
}

fn draw_wavy_underline(painter: &egui::Painter, x0: f32, x1: f32, base_y: f32, color: Color32) {
    let end_x = x1.max(x0 + 8.0);
    let step = 3.5_f32;
    let amp = 1.8_f32;
    let mut pts = Vec::new();
    let mut x = x0;
    let mut up = true;
    while x < end_x {
        pts.push(Pos2::new(x, if up { base_y - amp } else { base_y + amp }));
        x += step;
        up = !up;
    }
    pts.push(Pos2::new(
        end_x,
        if up { base_y - amp } else { base_y + amp },
    ));
    if pts.len() >= 2 {
        painter.add(egui::Shape::line(pts, Stroke::new(1.3_f32, color)));
    }
}

fn apply_completion_to_doc(
    doc: &mut DocumentTab,
    line_1based: usize,
    start_col: usize,
    end_col: usize,
    insert_text: &str,
) -> usize {
    let line_start = doc.char_index_for_line(line_1based);
    let replace_start_char = line_start + start_col;
    let replace_end_char = line_start + end_col;
    let start_b = char_to_byte_index(&doc.content, replace_start_char);
    let end_b = char_to_byte_index(&doc.content, replace_end_char);
    let prev = doc.content.clone();
    doc.content.replace_range(start_b..end_b, insert_text);
    doc.push_undo(prev);
    replace_start_char + insert_text.chars().count()
}

fn show_autocomplete_popup(
    ctx: &egui::Context,
    ac: &AutocompletePopup,
    scroll_selected_into_view: bool,
    pal: &ThemePalette,
) -> (Option<usize>, Rect) {
    if ac.items.is_empty() {
        return (None, Rect::NOTHING);
    }
    let screen = ctx.screen_rect();
    let pop_w = 310.0_f32.min(screen.width() - 24.0);
    let visible_rows = ac.items.len().min(8);
    let pop_h = (visible_rows as f32) * 26.0 + 16.0;
    let x = ac
        .anchor
        .x
        .clamp(12.0, (screen.right() - pop_w - 12.0).max(12.0));
    let y = if ac.anchor.y + pop_h <= screen.bottom() - 12.0 {
        ac.anchor.y
    } else {
        (ac.anchor.y - pop_h - 24.0).max(12.0)
    };

    let mut clicked_idx = None;

    let area_resp = egui::Area::new(Id::new("litepy_autocomplete_popup"))
        .order(Order::Tooltip)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(12.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 8.0),
                    blur: 20.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 130 } else { 38 }),
                })
                .inner_margin(Margin::same(6.0))
                .show(ui, |ui| {
                    ui.set_width(pop_w - 12.0);
                    ScrollArea::vertical()
                        .id_salt("autocomplete_items_scroll")
                        .max_height(212.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (idx, item) in ac.items.iter().enumerate() {
                                let selected = idx == ac.selected;
                                let (rr, r_resp) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 24.0),
                                    Sense::click(),
                                );
                                if selected {
                                    ui.painter().rect_filled(
                                        rr,
                                        Rounding::same(7.0),
                                        pal.accent_soft,
                                    );
                                } else if r_resp.hovered() {
                                    ui.painter().rect_filled(
                                        rr,
                                        Rounding::same(7.0),
                                        pal.bg_hover,
                                    );
                                }

                                let (k_fg, k_bg) = symbol_kind_colors(item.kind, pal);
                                let badge_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        item.kind.badge().to_string(),
                                        FontId::monospace(9.5),
                                        k_fg,
                                    )
                                });
                                let bw = (badge_g.size().x + 8.0).clamp(28.0, 48.0);
                                let br = Rect::from_center_size(
                                    Pos2::new(rr.left() + 4.0 + bw * 0.5, rr.center().y),
                                    Vec2::new(bw, 17.0),
                                );
                                ui.painter()
                                    .rect_filled(br, Rounding::same(5.0), k_bg);
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    br.center(),
                                    badge_g,
                                    k_fg,
                                );

                                let lbl_fg = if selected {
                                    pal.accent
                                } else {
                                    pal.text_primary
                                };
                                let lbl_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        item.label.clone(),
                                        FontId::monospace(11.5),
                                        lbl_fg,
                                    )
                                });
                                let lbl_x = br.right() + 7.0;
                                let lbl_w = lbl_g.size().x;
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    lbl_x,
                                    rr.center().y,
                                    lbl_g,
                                    lbl_fg,
                                );

                                if !item.detail.is_empty() && lbl_x + lbl_w + 16.0 < rr.right() - 6.0
                                {
                                    let det_x = lbl_x + lbl_w + 8.0;
                                    let det_g = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            item.detail.clone(),
                                            FontId::proportional(10.5),
                                            pal.text_muted,
                                        )
                                    });
                                    let clip = Rect::from_min_max(
                                        Pos2::new(det_x, rr.top()),
                                        Pos2::new(rr.right() - 6.0, rr.bottom()),
                                    );
                                    theme::paint_galley_left_centered(
                                        &ui.painter().with_clip_rect(clip),
                                        det_x,
                                        rr.center().y,
                                        det_g,
                                        pal.text_muted,
                                    );
                                }

                                if selected && scroll_selected_into_view {
                                    r_resp.scroll_to_me(None);
                                }
                                if r_resp.clicked() {
                                    clicked_idx = Some(idx);
                                }
                            }
                        });
                });
        });

    (clicked_idx, area_resp.response.rect)
}

fn char_index_to_line_col(content: &str, char_index: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut col = 0usize;
    for (i, ch) in content.chars().enumerate() {
        if i >= char_index {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn symbol_kind_colors(kind: SymbolKind, pal: &ThemePalette) -> (Color32, Color32) {
    match kind {
        SymbolKind::Function => (pal.accent, pal.accent_soft),
        SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Trait => {
            (pal.warning, pal.folder_soft)
        }
        SymbolKind::Method => (pal.cyan, pal.cyan_soft),
        SymbolKind::Variable | SymbolKind::Parameter | SymbolKind::Const => {
            (pal.secondary, pal.secondary_soft)
        }
        SymbolKind::Module => (pal.success, pal.success_soft),
        SymbolKind::Builtin => (pal.accent, pal.accent_soft),
        SymbolKind::Import => (pal.danger, pal.diff_del_bg),
    }
}

fn show_hover_tooltip_card(
    ctx: &egui::Context,
    info: &HoverInfo,
    line_diag: Option<&Diagnostic>,
    anchor: Pos2,
    row_height: f32,
    pal: &ThemePalette,
) -> Rect {
    let screen = ctx.screen_rect();
    let max_w = 420.0_f32.min(screen.width() - 24.0).max(240.0);
    let est_h = if info.docs.is_some() { 132.0 } else { 78.0 }
        + if line_diag.is_some() { 44.0 } else { 0.0 };
    let x = anchor.x.clamp(12.0, (screen.right() - max_w - 12.0).max(12.0));
    let y = if anchor.y - est_h - 10.0 > screen.top() + 46.0 {
        anchor.y - est_h - 8.0
    } else {
        (anchor.y + row_height + 8.0).min((screen.bottom() - est_h - 12.0).max(12.0))
    };

    let (kind_fg, kind_bg) = symbol_kind_colors(info.kind, pal);

    let resp = egui::Area::new(Id::new("litepy_hover_tooltip"))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(14.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 8.0),
                    blur: 22.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 135 } else { 38 }),
                })
                .inner_margin(Margin::symmetric(12.0, 10.0))
                .show(ui, |ui| {
                    ui.set_max_width(max_w - 24.0);
                    ui.spacing_mut().item_spacing.y = 7.0;

                    if let Some(diag) = line_diag {
                        let (dfg, dbg) = if diag.severity == DiagnosticSeverity::Error {
                            (pal.danger, pal.diff_del_bg)
                        } else {
                            (pal.warning, pal.folder_soft)
                        };
                        egui::Frame::none()
                            .fill(dbg)
                            .stroke(Stroke::new(1.0_f32, dfg.gamma_multiply(0.45)))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(8.0, 5.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(&diag.message)
                                        .monospace()
                                        .size(11.5)
                                        .color(dfg),
                                );
                            });
                    }

                    // Header row: kind badge pill + monospace signature
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        let badge_text = info.kind.badge();
                        let bg_g = ui.fonts(|f| {
                            f.layout_no_wrap(
                                badge_text.to_string(),
                                FontId::monospace(10.5),
                                kind_fg,
                            )
                        });
                        let (br, _) = ui.allocate_exact_size(
                            Vec2::new((bg_g.size().x + 12.0).ceil(), 19.0),
                            Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(br, Rounding::same(6.0), kind_bg);
                        theme::paint_galley_centered(ui.painter(), br.center(), bg_g, kind_fg);

                        ui.label(
                            RichText::new(&info.signature)
                                .monospace()
                                .size(12.0)
                                .color(pal.text_primary),
                        );
                    });

                    // Optional docstring prose (capped at ~7 lines)
                    if let Some(docs) = &info.docs {
                        let clipped: String = docs
                            .lines()
                            .take(7)
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !clipped.trim().is_empty() {
                            egui::Frame::none()
                                .fill(pal.bg_editor)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .rounding(Rounding::same(9.0))
                                .inner_margin(Margin::symmetric(9.0, 6.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(clipped)
                                            .size(11.5)
                                            .color(pal.text_secondary),
                                    );
                                });
                        }
                    }

                    // Subtle hairline footer: source_label + Ctrl+点击 跳转 hint pill
                    let (div_r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 1.0),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(div_r, Rounding::ZERO, pal.border);

                    ui.horizontal(|ui| {
                        let src_g = ui.fonts(|f| {
                            f.layout_no_wrap(
                                info.source_label.clone(),
                                FontId::proportional(10.5),
                                pal.text_muted,
                            )
                        });
                        let (sr, _) = ui.allocate_exact_size(
                            Vec2::new(src_g.size().x.ceil(), 18.0),
                            Sense::hover(),
                        );
                        theme::paint_galley_left_centered(
                            ui.painter(),
                            sr.left(),
                            sr.center().y,
                            src_g,
                            pal.text_muted,
                        );

                        if info.location.is_some() {
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                let hint_g = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        "Ctrl+点击 跳转".to_string(),
                                        FontId::proportional(10.5),
                                        pal.accent,
                                    )
                                });
                                let (hr, _) = ui.allocate_exact_size(
                                    Vec2::new((hint_g.size().x + 12.0).ceil(), 18.0),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    hr,
                                    Rounding::same(6.0),
                                    pal.accent_soft,
                                );
                                theme::paint_galley_centered(
                                    ui.painter(),
                                    hr.center(),
                                    hint_g,
                                    pal.accent,
                                );
                            });
                        }
                    });
                });
        });

    resp.response.rect
}

fn show_diagnostic_hover_card(
    ctx: &egui::Context,
    diag: &Diagnostic,
    anchor: Pos2,
    row_height: f32,
    pal: &ThemePalette,
) -> Rect {
    let screen = ctx.screen_rect();
    let max_w = 400.0_f32.min(screen.width() - 24.0).max(220.0);
    let est_h = 64.0;
    let x = anchor.x.clamp(12.0, (screen.right() - max_w - 12.0).max(12.0));
    let y = if anchor.y - est_h - 8.0 > screen.top() + 46.0 {
        anchor.y - est_h - 6.0
    } else {
        (anchor.y + row_height + 6.0).min((screen.bottom() - est_h - 12.0).max(12.0))
    };
    let (sev_label, sev_fg, sev_bg) = if diag.severity == DiagnosticSeverity::Error {
        ("语法错误", pal.danger, pal.diff_del_bg)
    } else {
        ("警告", pal.warning, pal.folder_soft)
    };

    let resp = egui::Area::new(Id::new("litepy_diag_hover_card"))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, sev_fg.gamma_multiply(0.6)))
                .rounding(Rounding::same(12.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 8.0),
                    blur: 20.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 130 } else { 38 }),
                })
                .inner_margin(Margin::symmetric(11.0, 8.0))
                .show(ui, |ui| {
                    ui.set_max_width(max_w - 22.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        theme::badge(ui, sev_label, sev_fg, sev_bg);
                        ui.label(
                            RichText::new(&diag.message)
                                .monospace()
                                .size(11.5)
                                .color(pal.text_primary),
                        );
                    });
                });
        });
    resp.response.rect
}

fn show_tab_bar(
    ui: &mut egui::Ui,
    editor: &EditorState,
    state: &mut CodeViewState,
    pal: &ThemePalette,
    actions: &mut Vec<CodeViewAction>,
) {
    let diff_active = state.active_diff.is_some();

    egui::Frame::none()
        .fill(pal.bg_panel)
        .inner_margin(Margin {
            left: 8.0,
            right: 8.0,
            top: 4.0,
            bottom: 0.0,
        })
        .show(ui, |ui| {
            ui.set_height(34.0);
            let bar_rect = ui.max_rect();
            ui.painter().line_segment(
                [bar_rect.left_bottom(), bar_rect.right_bottom()],
                Stroke::new(1.0_f32, pal.border),
            );

            ScrollArea::horizontal()
                .id_salt("editor_tab_bar_scroll")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        let tab_rounding = Rounding {
                            nw: 10.0,
                            ne: 10.0,
                            sw: 0.0,
                            se: 0.0,
                        };

                        for (idx, tab) in editor.tabs.iter().enumerate() {
                            let is_active = !diff_active && editor.active_tab == Some(idx);
                            let fg = if is_active {
                                pal.text_primary
                            } else {
                                pal.text_secondary
                            };
                            let title_galley = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    tab.title.clone(),
                                    FontId::proportional(12.5),
                                    fg,
                                )
                            });
                            let tab_w = (title_galley.size().x + 60.0).clamp(104.0, 224.0);
                            let (tab_rect, tab_resp) =
                                ui.allocate_exact_size(Vec2::new(tab_w, 30.0), Sense::click());
                            let hovered = tab_resp.hovered() || ui.rect_contains_pointer(tab_rect);

                            if is_active {
                                let merged = Rect::from_min_max(
                                    tab_rect.min,
                                    Pos2::new(tab_rect.max.x, tab_rect.max.y + 1.5),
                                );
                                ui.painter()
                                    .rect_filled(merged, tab_rounding, pal.bg_editor);
                                ui.painter().rect_stroke(
                                    tab_rect,
                                    tab_rounding,
                                    Stroke::new(1.0_f32, pal.border_strong),
                                );
                                // Erase bottom border of active tab to merge cleanly with editor canvas
                                ui.painter().line_segment(
                                    [
                                        Pos2::new(tab_rect.left() + 1.0, tab_rect.bottom()),
                                        Pos2::new(tab_rect.right() - 1.0, tab_rect.bottom()),
                                    ],
                                    Stroke::new(2.0_f32, pal.bg_editor),
                                );
                                // Cute pastel top highlight pill
                                let top_pill = Rect::from_min_size(
                                    Pos2::new(tab_rect.left() + 12.0, tab_rect.top() + 1.0),
                                    Vec2::new((tab_rect.width() - 24.0).max(12.0), 2.5),
                                );
                                ui.painter()
                                    .rect_filled(top_pill, Rounding::same(2.0), pal.accent);
                            } else if hovered {
                                ui.painter().rect_filled(
                                    tab_rect,
                                    tab_rounding,
                                    pal.bg_hover,
                                );
                            }

                            // Colorful Q-style language file icon
                            let icon_r = Rect::from_center_size(
                                Pos2::new(tab_rect.left() + 16.0, tab_rect.center().y),
                                Vec2::splat(13.5),
                            );
                            icons::paint_colored_file_icon(ui.painter(), icon_r, &tab.title, pal);

                            let title_x = tab_rect.left() + 28.0;
                            let title_clip = Rect::from_min_max(
                                Pos2::new(title_x, tab_rect.top()),
                                Pos2::new(tab_rect.right() - 26.0, tab_rect.bottom()),
                            );
                            theme::paint_galley_left_centered(
                                &ui.painter().with_clip_rect(title_clip),
                                title_x,
                                tab_rect.center().y,
                                title_galley,
                                fg,
                            );

                            let close_center =
                                Pos2::new(tab_rect.right() - 14.0, tab_rect.center().y);
                            let mut closed = false;
                            if hovered || is_active {
                                let close_rect =
                                    Rect::from_center_size(close_center, Vec2::splat(18.0));
                                ui.allocate_new_ui(
                                    egui::UiBuilder::new().max_rect(close_rect),
                                    |ui| {
                                        if icons::icon_button(
                                            ui,
                                            Vec2::splat(18.0),
                                            Icon::Close,
                                            "关闭标签",
                                            false,
                                            pal.text_muted,
                                            pal,
                                        )
                                        .clicked()
                                        {
                                            actions.push(CodeViewAction::CloseTab(idx));
                                            closed = true;
                                        }
                                    },
                                );
                            }
                            if tab.is_dirty && !hovered {
                                ui.painter().circle_filled(close_center, 3.8, pal.warning);
                            }

                            if !closed {
                                let r = if let Some(p) = &tab.path {
                                    tab_resp.on_hover_text(p.display().to_string())
                                } else {
                                    tab_resp
                                };
                                if r.secondary_clicked() {
                                    let pos = r
                                        .interact_pointer_pos()
                                        .unwrap_or_else(|| tab_rect.left_bottom());
                                    state.tab_context_menu = Some((idx, pos));
                                } else if r.clicked() {
                                    state.tab_context_menu = None;
                                    actions.push(CodeViewAction::SelectTab(idx));
                                }
                            }
                        }

                        if let Some(diff) = &state.active_diff {
                            let label = if let Some(hash) = diff.path.strip_prefix("commit:") {
                                format!("提交 {}", hash)
                            } else {
                                let file_name = Path::new(&diff.path)
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(&diff.path);
                                let tag = if diff.staged { "已暂存" } else { "差异" };
                                format!("{} ({})", file_name, tag)
                            };
                            let galley = ui.fonts(|f| {
                                f.layout_no_wrap(label, FontId::proportional(12.5), pal.secondary)
                            });
                            let tab_w = (galley.size().x + 54.0).clamp(112.0, 250.0);
                            let (tab_rect, _) =
                                ui.allocate_exact_size(Vec2::new(tab_w, 30.0), Sense::hover());

                            let merged = Rect::from_min_max(
                                tab_rect.min,
                                Pos2::new(tab_rect.max.x, tab_rect.max.y + 1.5),
                            );
                            ui.painter()
                                .rect_filled(merged, tab_rounding, pal.bg_editor);
                            ui.painter().rect_stroke(
                                tab_rect,
                                tab_rounding,
                                Stroke::new(1.0_f32, pal.border_strong),
                            );
                            let top_pill = Rect::from_min_size(
                                Pos2::new(tab_rect.left() + 12.0, tab_rect.top() + 1.0),
                                Vec2::new((tab_rect.width() - 24.0).max(12.0), 2.5),
                            );
                            ui.painter()
                                .rect_filled(top_pill, Rounding::same(2.0), pal.secondary);

                            let icon_r = Rect::from_center_size(
                                Pos2::new(tab_rect.left() + 15.0, tab_rect.center().y),
                                Vec2::splat(13.0),
                            );
                            icons::paint_icon(ui.painter(), icon_r, Icon::GitBranch, pal.secondary);

                            theme::paint_galley_left_centered(
                                ui.painter(),
                                tab_rect.left() + 26.0,
                                tab_rect.center().y,
                                galley,
                                pal.secondary,
                            );

                            let close_rect = Rect::from_center_size(
                                Pos2::new(tab_rect.right() - 14.0, tab_rect.center().y),
                                Vec2::splat(18.0),
                            );
                            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(close_rect), |ui| {
                                if icons::icon_button(
                                    ui,
                                    Vec2::splat(18.0),
                                    Icon::Close,
                                    "关闭差异视图",
                                    false,
                                    pal.text_muted,
                                    pal,
                                )
                                .clicked()
                                {
                                    actions.push(CodeViewAction::CloseDiff);
                                }
                            });
                        }
                    });
                });
        });
}

fn show_tab_context_menu(
    ctx: &egui::Context,
    editor: &EditorState,
    state: &mut CodeViewState,
    pal: &ThemePalette,
    actions: &mut Vec<CodeViewAction>,
) {
    let Some((tab_idx, raw_pos)) = state.tab_context_menu else {
        return;
    };
    if tab_idx >= editor.tabs.len() {
        state.tab_context_menu = None;
        return;
    }

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.tab_context_menu = None;
        return;
    }

    let tab_count = editor.tabs.len();
    let can_close_others = tab_count > 1;
    let can_close_right = tab_idx + 1 < tab_count;
    let can_copy_path = editor.tabs[tab_idx].path.is_some();

    let menu_w = 188.0;
    let menu_h = 192.0;
    let screen = ctx.screen_rect();
    let x = raw_pos.x.clamp(8.0, (screen.right() - menu_w - 8.0).max(8.0));
    let y = raw_pos.y.clamp(8.0, (screen.bottom() - menu_h - 8.0).max(8.0));

    let mut chosen: Option<CodeViewAction> = None;

    let area_resp = egui::Area::new(Id::new("litepy_tab_context_menu"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(14.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 8.0),
                    blur: 22.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 125 } else { 38 }),
                })
                .inner_margin(Margin::same(6.0))
                .show(ui, |ui| {
                    ui.set_width(menu_w - 12.0);
                    ui.spacing_mut().item_spacing.y = 2.0;

                    if paint_context_menu_item(ui, "关闭当前标签", true, false, pal) {
                        chosen = Some(CodeViewAction::CloseTab(tab_idx));
                    }
                    if paint_context_menu_item(ui, "关闭其他标签", can_close_others, true, pal) {
                        chosen = Some(CodeViewAction::CloseOtherTabs(tab_idx));
                    }
                    if paint_context_menu_item(ui, "关闭右侧标签", can_close_right, false, pal) {
                        chosen = Some(CodeViewAction::CloseTabsToRight(tab_idx));
                    }
                    if paint_context_menu_item(ui, "关闭全部标签", true, false, pal) {
                        chosen = Some(CodeViewAction::CloseAllTabs);
                    }

                    // Subtle 1px horizontal divider
                    ui.add_space(3.0);
                    let (div_r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 1.0),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(div_r, Rounding::ZERO, pal.border);
                    ui.add_space(3.0);

                    if paint_context_menu_item(ui, "复制文件路径", can_copy_path, false, pal) {
                        chosen = Some(CodeViewAction::CopyTabPath(tab_idx));
                    }
                });
        });

    if let Some(act) = chosen {
        actions.push(act);
        state.tab_context_menu = None;
        return;
    }

    if ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            if !area_resp.response.rect.contains(pos) {
                state.tab_context_menu = None;
            }
        }
    }
}

fn paint_context_menu_item(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    highlight: bool,
    pal: &ThemePalette,
) -> bool {
    let w = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), sense);

    if enabled && resp.hovered() {
        ui.painter().rect_filled(
            r,
            Rounding::same(8.0),
            if highlight {
                pal.accent_soft
            } else {
                pal.bg_hover
            },
        );
    }

    let fg = if !enabled {
        pal.text_muted.gamma_multiply(0.55)
    } else if highlight && resp.hovered() {
        pal.accent
    } else {
        pal.text_primary
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_string(), FontId::proportional(12.0), fg));
    theme::paint_galley_left_centered(ui.painter(), r.left() + 10.0, r.center().y, galley, fg);

    enabled && resp.clicked()
}

fn show_breadcrumb_bar(
    ui: &mut egui::Ui,
    doc: &DocumentTab,
    workspace_root: Option<&Path>,
    intel: &CodeIntel,
    blame_info: Option<&GitBlameInfo>,
    pal: &ThemePalette,
) -> bool {
    let mut open_outline = false;
    let mut folder_segments: Vec<String> = Vec::new();
    let file_name = if let Some(path) = &doc.path {
        let norm_path = normalize_path(path);
        let stripped = workspace_root
            .map(normalize_path)
            .and_then(|root| norm_path.strip_prefix(&root).ok().map(Path::to_path_buf));
        let display_path = stripped.as_deref().unwrap_or(norm_path.as_path());
        if let Some(parent) = display_path.parent() {
            for comp in parent.components() {
                if let std::path::Component::Normal(os) = comp {
                    let s = os.to_string_lossy();
                    if !s.is_empty() {
                        folder_segments.push(s.into_owned());
                    }
                }
            }
        }
        if stripped.is_none() && folder_segments.len() > 2 {
            folder_segments = folder_segments[folder_segments.len() - 2..].to_vec();
        }
        display_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&doc.title)
            .to_string()
    } else {
        doc.title.clone()
    };

    let enclosing = intel.enclosing_symbol(doc.path.as_deref(), &doc.content, doc.cursor_line);

    egui::Frame::none()
        .fill(pal.bg_editor)
        .inner_margin(Margin::symmetric(12.0, 0.0))
        .show(ui, |ui| {
            let (bar_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
            ui.painter().line_segment(
                [bar_r.left_bottom(), bar_r.right_bottom()],
                Stroke::new(1.0_f32, pal.border.gamma_multiply(0.65)),
            );

            // Reserve right side for inline Git Blame chip (never overlaps code lines!)
            let mut left_max_x = bar_r.right();
            if let Some(blame) = blame_info {
                let summary_short: String = blame.summary.chars().take(36).collect();
                let summary_disp = if blame.summary.chars().count() > 36 {
                    format!("{}…", summary_short)
                } else {
                    summary_short
                };
                let blame_text = if blame.is_uncommitted {
                    format!("{} · {}", blame.author, blame.relative_time)
                } else {
                    format!(
                        "{} · {} · {}",
                        blame.author, blame.relative_time, summary_disp
                    )
                };
                let blame_fg = pal.text_muted;
                let blame_g = ui.fonts(|f| {
                    f.layout_no_wrap(blame_text, FontId::proportional(10.5), blame_fg)
                });
                let max_blame_w = (bar_r.width() * 0.44).max(120.0);
                let bw = (blame_g.size().x + 16.0).min(max_blame_w);
                let blame_r = Rect::from_center_size(
                    Pos2::new(bar_r.right() - bw * 0.5, bar_r.center().y),
                    Vec2::new(bw, 18.0),
                );
                let blame_resp =
                    ui.interact(blame_r, ui.id().with("breadcrumb_git_blame"), Sense::hover());
                ui.painter().rect_filled(
                    blame_r,
                    Rounding::same(6.0),
                    if blame_resp.hovered() {
                        pal.bg_hover
                    } else {
                        pal.bg_rail
                    },
                );
                let clip_b = blame_r.shrink2(Vec2::new(7.0, 0.0));
                theme::paint_galley_left_centered(
                    &ui.painter().with_clip_rect(clip_b),
                    clip_b.left(),
                    blame_r.center().y,
                    blame_g,
                    blame_fg,
                );
                let tip = if blame.is_uncommitted {
                    format!("{}\n{}", blame.author, blame.summary)
                } else {
                    format!(
                        "{} · {} ({})\n{}",
                        blame.hash, blame.author, blame.relative_time, blame.summary
                    )
                };
                blame_resp.on_hover_text(tip);
                left_max_x = (blame_r.left() - 10.0).max(bar_r.left());
            }

            let left_clip = Rect::from_min_max(bar_r.min, Pos2::new(left_max_x, bar_r.bottom()));
            let painter = ui.painter().with_clip_rect(left_clip);
            let cy = bar_r.center().y;
            let mut x = bar_r.left();
            let sep_color = pal.text_muted.gamma_multiply(0.75);

            for seg in &folder_segments {
                let g = ui.fonts(|f| {
                    f.layout_no_wrap(seg.clone(), FontId::proportional(11.0), pal.text_muted)
                });
                let gw = g.size().x;
                theme::paint_galley_left_centered(&painter, x, cy, g, pal.text_muted);
                x += gw + 5.0;

                let sg = ui.fonts(|f| {
                    f.layout_no_wrap("›".to_string(), FontId::proportional(11.5), sep_color)
                });
                let sw = sg.size().x;
                theme::paint_galley_left_centered(&painter, x, cy, sg, sep_color);
                x += sw + 5.0;
            }

            let icon_r = Rect::from_center_size(Pos2::new(x + 6.0, cy), Vec2::splat(12.0));
            icons::paint_colored_file_icon(&painter, icon_r, &file_name, pal);
            x += 16.0;

            let fn_g = ui.fonts(|f| {
                f.layout_no_wrap(file_name.clone(), FontId::proportional(11.5), pal.text_primary)
            });
            let fn_w = fn_g.size().x;
            theme::paint_galley_left_centered(&painter, x, cy, fn_g, pal.text_primary);
            x += fn_w + 6.0;

            let sg = ui.fonts(|f| {
                f.layout_no_wrap("›".to_string(), FontId::proportional(11.5), sep_color)
            });
            let sw = sg.size().x;
            theme::paint_galley_left_centered(&painter, x, cy, sg, sep_color);
            x += sw + 6.0;

            if x + 20.0 < left_max_x {
                if let Some((kind, sym_name)) = enclosing {
                    let (k_fg, k_bg) = symbol_kind_colors(kind, pal);
                    let badge_g = ui.fonts(|f| {
                        f.layout_no_wrap(kind.badge().to_string(), FontId::monospace(9.5), k_fg)
                    });
                    let sym_g = ui.fonts(|f| {
                        f.layout_no_wrap(sym_name, FontId::monospace(11.0), k_fg)
                    });
                    let bw = (badge_g.size().x + 8.0).ceil();
                    let pill_w =
                        (bw + 5.0 + sym_g.size().x + 10.0).min((left_max_x - x).max(24.0));
                    let pill_r = Rect::from_min_max(
                        Pos2::new(x - 3.0, bar_r.top() + 3.0),
                        Pos2::new((x - 3.0 + pill_w).min(left_max_x), bar_r.bottom() - 3.0),
                    );
                    let p_resp = ui.interact(
                        pill_r,
                        ui.id().with("breadcrumb_symbol_outline_btn"),
                        Sense::click(),
                    );
                    if p_resp.hovered() {
                        painter.rect_filled(pill_r, Rounding::same(6.0), pal.bg_hover);
                    }

                    let br =
                        Rect::from_center_size(Pos2::new(x + bw * 0.5, cy), Vec2::new(bw, 16.0));
                    painter.rect_filled(br, Rounding::same(5.0), k_bg);
                    theme::paint_galley_centered(&painter, br.center(), badge_g, k_fg);
                    theme::paint_galley_left_centered(&painter, br.right() + 5.0, cy, sym_g, k_fg);

                    if p_resp
                        .on_hover_text("点击打开文件符号大纲 (Ctrl+Shift+O)")
                        .clicked()
                    {
                        open_outline = true;
                    }
                } else {
                    let outline_g = ui.fonts(|f| {
                        f.layout_no_wrap(
                            "符号大纲".to_string(),
                            FontId::proportional(10.5),
                            pal.text_muted,
                        )
                    });
                    let txt_w = outline_g.size().x;
                    let ow = (txt_w + 22.0).ceil();
                    let pill_r = Rect::from_min_max(
                        Pos2::new(x, bar_r.top() + 3.0),
                        Pos2::new((x + ow).min(left_max_x), bar_r.bottom() - 3.0),
                    );
                    let p_resp = ui.interact(
                        pill_r,
                        ui.id().with("breadcrumb_symbol_outline_btn"),
                        Sense::click(),
                    );
                    if p_resp.hovered() {
                        painter.rect_filled(pill_r, Rounding::same(6.0), pal.bg_hover);
                    }
                    let fg = if p_resp.hovered() {
                        pal.accent
                    } else {
                        pal.text_muted
                    };
                    theme::paint_galley_left_centered(
                        &painter,
                        pill_r.left() + 5.0,
                        cy,
                        outline_g,
                        fg,
                    );
                    let ch_r = Rect::from_center_size(
                        Pos2::new(pill_r.left() + 5.0 + txt_w + 8.0, cy),
                        Vec2::splat(9.0),
                    );
                    icons::paint_icon(&painter, ch_r, Icon::ChevronDown, fg);
                    if p_resp
                        .on_hover_text("点击打开文件符号大纲 (Ctrl+Shift+O)")
                        .clicked()
                    {
                        open_outline = true;
                    }
                }
            }
        });

    open_outline
}

fn show_external_change_banner(
    ui: &mut egui::Ui,
    active_idx: usize,
    pal: &ThemePalette,
    actions: &mut Vec<CodeViewAction>,
) {
    egui::Frame::none()
        .fill(pal.bg_editor)
        .inner_margin(Margin::symmetric(12.0, 5.0))
        .show(ui, |ui| {
            egui::Frame::none()
                .fill(pal.folder_soft)
                .stroke(Stroke::new(1.2_f32, pal.warning.gamma_multiply(0.55)))
                .rounding(Rounding::same(10.0))
                .inner_margin(Margin::symmetric(10.0, 5.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (dot_r, _) =
                            ui.allocate_exact_size(Vec2::new(8.0, 22.0), Sense::hover());
                        ui.painter()
                            .circle_filled(dot_r.center(), 4.0, pal.warning);

                        let msg_g = ui.fonts(|f| {
                            f.layout_no_wrap(
                                "此文件已在外部被修改，请选择同步方式：".to_string(),
                                FontId::proportional(11.5),
                                pal.text_primary,
                            )
                        });
                        let (mr, _) = ui.allocate_exact_size(
                            Vec2::new(msg_g.size().x.ceil(), 22.0),
                            Sense::hover(),
                        );
                        theme::paint_galley_left_centered(
                            ui.painter(),
                            mr.left(),
                            mr.center().y,
                            msg_g,
                            pal.text_primary,
                        );

                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;

                            // Keep local pill
                            let (kr, k_resp) =
                                ui.allocate_exact_size(Vec2::new(66.0, 22.0), Sense::click());
                            ui.painter().rect_filled(
                                kr,
                                Rounding::same(7.0),
                                if k_resp.hovered() {
                                    pal.bg_hover
                                } else {
                                    pal.bg_surface
                                },
                            );
                            ui.painter().rect_stroke(
                                kr,
                                Rounding::same(7.0),
                                Stroke::new(1.0_f32, pal.border_strong),
                            );
                            let kg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "保留本地".to_string(),
                                    FontId::proportional(11.0),
                                    pal.text_secondary,
                                )
                            });
                            theme::paint_galley_centered(
                                ui.painter(),
                                kr.center(),
                                kg,
                                pal.text_secondary,
                            );
                            if k_resp.clicked() {
                                actions.push(CodeViewAction::KeepLocalExternalTab(active_idx));
                            }

                            // Reload (discard local) pill
                            let (rr, r_resp) =
                                ui.allocate_exact_size(Vec2::new(124.0, 22.0), Sense::click());
                            ui.painter().rect_filled(
                                rr,
                                Rounding::same(7.0),
                                if r_resp.hovered() {
                                    pal.warning.gamma_multiply(0.9)
                                } else {
                                    pal.warning
                                },
                            );
                            let rg = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "重新加载 (放弃本地)".to_string(),
                                    FontId::proportional(11.0),
                                    Color32::WHITE,
                                )
                            });
                            theme::paint_galley_centered(
                                ui.painter(),
                                rr.center(),
                                rg,
                                Color32::WHITE,
                            );
                            if r_resp.clicked() {
                                actions.push(CodeViewAction::ReloadExternalTab(active_idx));
                            }
                        });
                    });
                });
        });
}

fn show_find_bar(
    ui: &mut egui::Ui,
    editor: &mut EditorState,
    active_idx: usize,
    state: &mut CodeViewState,
    pal: &ThemePalette,
    actions: &mut Vec<CodeViewAction>,
) {
    let matches =
        editor.tabs[active_idx].find_matches(&state.find_query, state.find_case_sensitive);
    if !matches.is_empty() && state.find_match_idx >= matches.len() {
        state.find_match_idx = 0;
    }

    egui::Frame::none()
        .fill(pal.bg_editor)
        .inner_margin(Margin::symmetric(12.0, 6.0))
        .show(ui, |ui| {
            egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(12.0))
                .shadow(egui::Shadow {
                    offset: egui::vec2(0.0, 4.0),
                    blur: 12.0,
                    spread: 0.0,
                    color: Color32::from_black_alpha(if pal.is_dark { 85 } else { 22 }),
                })
                .inner_margin(Margin::symmetric(10.0, 6.0))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;

                    // Row 1: Find bar + chevron toggle for Replace
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        if icons::icon_button(
                            ui,
                            Vec2::splat(22.0),
                            if state.replace_open {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            },
                            "展开 / 收起替换栏 (Ctrl+H)",
                            state.replace_open,
                            if state.replace_open {
                                pal.accent
                            } else {
                                pal.text_muted
                            },
                            pal,
                        )
                        .clicked()
                        {
                            state.replace_open = !state.replace_open;
                            if state.replace_open {
                                state.focus_replace_next_frame = true;
                            }
                        }

                        let resp = egui::Frame::none()
                            .fill(pal.bg_editor)
                            .stroke(Stroke::new(1.0_f32, pal.border_strong))
                            .rounding(Rounding::same(9.0))
                            .inner_margin(Margin::symmetric(8.0, 4.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                                    icons::paint_icon(ui.painter(), r, Icon::Search, pal.cyan);
                                    ui.add(
                                        egui::TextEdit::singleline(&mut state.find_query)
                                            .frame(false)
                                            .hint_text(
                                                RichText::new("在当前文件中查找…")
                                                    .color(pal.text_muted),
                                            )
                                            .desired_width(210.0),
                                    )
                                })
                                .inner
                            })
                            .inner;

                        if state.focus_find_next_frame {
                            resp.request_focus();
                            state.focus_find_next_frame = false;
                        }

                        // Direct-painted Q-style `Aa` toggle pill
                        let (aa_r, aa_resp) =
                            ui.allocate_exact_size(Vec2::new(28.0, 24.0), Sense::click());
                        let (aa_bg, aa_fg) = if state.find_case_sensitive {
                            (pal.accent, Color32::WHITE)
                        } else if aa_resp.hovered() {
                            (pal.bg_hover, pal.text_primary)
                        } else {
                            (pal.bg_surface, pal.text_secondary)
                        };
                        ui.painter()
                            .rect_filled(aa_r, Rounding::same(8.0), aa_bg);
                        let aa_g = ui.fonts(|f| {
                            f.layout_no_wrap("Aa".to_string(), FontId::proportional(11.5), aa_fg)
                        });
                        theme::paint_galley_centered(ui.painter(), aa_r.center(), aa_g, aa_fg);
                        if aa_resp.on_hover_text("区分大小写").clicked() {
                            state.find_case_sensitive = !state.find_case_sensitive;
                            state.find_match_idx = 0;
                        }

                        // Pastel match counter pill
                        if !state.find_query.is_empty() {
                            let (counter, fg, bg) = if matches.is_empty() {
                                ("0 / 0".to_string(), pal.danger, pal.diff_del_bg)
                            } else {
                                (
                                    format!("{} / {}", state.find_match_idx + 1, matches.len()),
                                    pal.cyan,
                                    pal.cyan_soft,
                                )
                            };
                            theme::badge(ui, &counter, fg, bg);
                        }

                        let enter_next = resp.has_focus()
                            && ui.input(|i| !i.modifiers.shift && i.key_pressed(egui::Key::Enter));
                        let enter_prev = resp.has_focus()
                            && ui.input(|i| i.modifiers.shift && i.key_pressed(egui::Key::Enter));

                        let mut jump = false;
                        if (icons::icon_button(
                            ui,
                            Vec2::splat(24.0),
                            Icon::ArrowUp,
                            "上一个匹配 (Shift+Enter)",
                            false,
                            pal.text_secondary,
                            pal,
                        )
                        .clicked()
                            || enter_prev)
                            && !matches.is_empty()
                        {
                            state.find_match_idx = if state.find_match_idx == 0 {
                                matches.len() - 1
                            } else {
                                state.find_match_idx - 1
                            };
                            jump = true;
                        }
                        if (icons::icon_button(
                            ui,
                            Vec2::splat(24.0),
                            Icon::ArrowDown,
                            "下一个匹配 (Enter)",
                            false,
                            pal.text_secondary,
                            pal,
                        )
                        .clicked()
                            || enter_next)
                            && !matches.is_empty()
                        {
                            state.find_match_idx = (state.find_match_idx + 1) % matches.len();
                            jump = true;
                        }
                        if resp.changed() && !matches.is_empty() {
                            state.find_match_idx = 0;
                            jump = true;
                        }

                        if jump {
                            if let Some(&(line, col)) = matches.get(state.find_match_idx) {
                                let line_start =
                                    editor.tabs[active_idx].char_index_for_line(line);
                                state.pending_scroll_to_line = Some(line);
                                state.pending_cursor_char_idx =
                                    Some(line_start + col.saturating_sub(1));
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if icons::icon_button(
                                ui,
                                Vec2::splat(24.0),
                                Icon::Close,
                                "关闭查找 (Esc)",
                                false,
                                pal.text_muted,
                                pal,
                            )
                            .clicked()
                            {
                                state.find_open = false;
                            }
                        });
                    });

                    // Row 2: Collapsible Q-style Replace row (Ctrl+H)
                    if state.replace_open {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.add_space(22.0);

                            let rep_resp = egui::Frame::none()
                                .fill(pal.bg_editor)
                                .stroke(Stroke::new(1.0_f32, pal.border_strong))
                                .rounding(Rounding::same(9.0))
                                .inner_margin(Margin::symmetric(8.0, 4.0))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut state.replace_query)
                                            .frame(false)
                                            .hint_text(
                                                RichText::new("替换为…").color(pal.text_muted),
                                            )
                                            .desired_width(229.0),
                                    )
                                })
                                .inner;

                            if state.focus_replace_next_frame {
                                rep_resp.request_focus();
                                state.focus_replace_next_frame = false;
                            }

                            let can_replace = !state.find_query.is_empty() && !matches.is_empty();
                            let enter_replace = can_replace
                                && rep_resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));

                            // `替换` pill
                            let (r1, resp1) = ui.allocate_exact_size(
                                Vec2::new(50.0, 24.0),
                                if can_replace {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                },
                            );
                            let (bg1, fg1) = if can_replace {
                                if resp1.hovered() {
                                    (pal.accent, Color32::WHITE)
                                } else {
                                    (pal.accent_soft, pal.accent)
                                }
                            } else {
                                (pal.bg_surface, pal.text_muted)
                            };
                            ui.painter().rect_filled(r1, Rounding::same(8.0), bg1);
                            let g1 = ui.fonts(|f| {
                                f.layout_no_wrap("替换".to_string(), FontId::proportional(11.5), fg1)
                            });
                            theme::paint_galley_centered(ui.painter(), r1.center(), g1, fg1);

                            // `全部替换` pill
                            let (r2, resp2) = ui.allocate_exact_size(
                                Vec2::new(68.0, 24.0),
                                if can_replace {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                },
                            );
                            let (bg2, fg2) = if can_replace {
                                if resp2.hovered() {
                                    (pal.secondary, Color32::WHITE)
                                } else {
                                    (pal.secondary_soft, pal.secondary)
                                }
                            } else {
                                (pal.bg_surface, pal.text_muted)
                            };
                            ui.painter().rect_filled(r2, Rounding::same(8.0), bg2);
                            let g2 = ui.fonts(|f| {
                                f.layout_no_wrap(
                                    "全部替换".to_string(),
                                    FontId::proportional(11.5),
                                    fg2,
                                )
                            });
                            theme::paint_galley_centered(ui.painter(), r2.center(), g2, fg2);

                            if can_replace && (resp1.clicked() || enter_replace) {
                                if let Some(&(line, col_1based)) =
                                    matches.get(state.find_match_idx)
                                {
                                    let char_len = state.find_query.chars().count();
                                    if editor.tabs[active_idx].replace_match_at(
                                        line,
                                        col_1based.saturating_sub(1),
                                        char_len,
                                        &state.replace_query,
                                    ) {
                                        actions.push(CodeViewAction::BufferEdited {
                                            file: editor.tabs[active_idx].path.clone(),
                                            tab_idx: active_idx,
                                        });
                                        let next_matches = editor.tabs[active_idx].find_matches(
                                            &state.find_query,
                                            state.find_case_sensitive,
                                        );
                                        if !next_matches.is_empty() {
                                            let rep_end_col =
                                                col_1based + state.replace_query.chars().count();
                                            let next_idx = next_matches
                                                .iter()
                                                .position(|&(nl, nc)| {
                                                    nl > line || (nl == line && nc >= rep_end_col)
                                                })
                                                .unwrap_or(0);
                                            state.find_match_idx = next_idx;
                                            let (nl, nc) = next_matches[state.find_match_idx];
                                            let ls =
                                                editor.tabs[active_idx].char_index_for_line(nl);
                                            state.pending_scroll_to_line = Some(nl);
                                            state.pending_cursor_char_idx =
                                                Some(ls + nc.saturating_sub(1));
                                        } else {
                                            state.find_match_idx = 0;
                                        }
                                    }
                                }
                                if enter_replace {
                                    rep_resp.request_focus();
                                }
                            } else if can_replace && resp2.clicked() {
                                let count = editor.tabs[active_idx].replace_all(
                                    &state.find_query,
                                    &state.replace_query,
                                    state.find_case_sensitive,
                                );
                                if count > 0 {
                                    state.find_match_idx = 0;
                                    actions.push(CodeViewAction::BufferEdited {
                                        file: editor.tabs[active_idx].path.clone(),
                                        tab_idx: active_idx,
                                    });
                                    actions.push(CodeViewAction::ShowToast(format!(
                                        "已替换 {} 处",
                                        count
                                    )));
                                }
                            }
                        });
                    }
                });
        });
}

fn show_diff_view(
    ui: &mut egui::Ui,
    diff: &DiffView,
    font_size: f32,
    pal: &ThemePalette,
    actions: &mut Vec<CodeViewAction>,
) {
    egui::Frame::none()
        .fill(pal.bg_panel)
        .inner_margin(Margin::symmetric(14.0, 8.0))
        .show(ui, |ui| {
            let r = ui.max_rect();
            ui.painter().line_segment(
                [r.left_bottom(), r.right_bottom()],
                Stroke::new(1.0_f32, pal.border),
            );
            ui.horizontal(|ui| {
                let is_commit = diff.path.starts_with("commit:");
                let (badge_txt, badge_fg, badge_bg) = if is_commit {
                    ("提交差异", pal.accent, pal.accent_soft)
                } else if diff.staged {
                    ("已暂存差异", pal.success, pal.success_soft)
                } else {
                    ("工作区差异", pal.warning, pal.debug_line_bg)
                };
                theme::badge(ui, badge_txt, badge_fg, badge_bg);
                let display_path = diff.path.strip_prefix("commit:").unwrap_or(&diff.path);
                ui.label(
                    RichText::new(display_path)
                        .monospace()
                        .size(12.5)
                        .color(pal.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("返回编辑器")
                                    .size(12.0)
                                    .color(pal.text_primary),
                            )
                            .fill(pal.bg_surface)
                            .rounding(Rounding::same(5.0)),
                        )
                        .clicked()
                    {
                        actions.push(CodeViewAction::CloseDiff);
                    }
                });
            });
        });

    egui::Frame::none()
        .fill(pal.bg_editor)
        .inner_margin(Margin::symmetric(0.0, 6.0))
        .show(ui, |ui| {
            if diff.diff_text.trim().is_empty() {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("没有可显示的文本差异。")
                            .size(13.0)
                            .color(pal.text_muted),
                    );
                });
                return;
            }
            ScrollArea::both()
                .id_salt("git_diff_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mono = FontId::monospace(font_size);
                    for (idx, line) in diff.diff_text.lines().enumerate() {
                        let (fg, bg) = if line.starts_with("+++")
                            || line.starts_with("---")
                            || line.starts_with("diff --git")
                            || line.starts_with("index ")
                        {
                            (pal.text_muted, Color32::TRANSPARENT)
                        } else if line.starts_with("@@") {
                            (pal.accent, pal.diff_hunk_bg)
                        } else if line.starts_with('+') {
                            (pal.success, pal.diff_add_bg)
                        } else if line.starts_with('-') {
                            (pal.danger, pal.diff_del_bg)
                        } else {
                            (pal.text_primary, Color32::TRANSPARENT)
                        };

                        egui::Frame::none()
                            .fill(bg)
                            .inner_margin(Margin::symmetric(14.0, 1.5))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("{:>4}", idx + 1))
                                            .font(FontId::monospace((font_size - 1.5).max(10.0)))
                                            .color(pal.text_muted),
                                    );
                                    ui.add_space(8.0);
                                    ui.label(RichText::new(line).font(mono.clone()).color(fg));
                                });
                            });
                    }
                });
        });
}

fn show_welcome(
    ui: &mut egui::Ui,
    recent_folders: &[PathBuf],
    pal: &ThemePalette,
    actions: &mut Vec<CodeViewAction>,
) {
    egui::Frame::none().fill(pal.bg_editor).show(ui, |ui| {
        let avail = ui.available_size();
        let card_w = 468.0_f32.min(avail.x - 32.0).max(280.0);
        let est_card_h = if recent_folders.is_empty() {
            380.0
        } else {
            380.0 + (recent_folders.len().min(4) as f32) * 32.0 + 36.0
        };
        let top_pad = ((avail.y - est_card_h) * 0.36).max(16.0);

        ScrollArea::vertical()
            .id_salt("welcome_screen_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(top_pad);

            let card_resp = egui::Frame::none()
                .fill(pal.bg_panel)
                .stroke(Stroke::new(1.5_f32, pal.border_strong))
                .rounding(Rounding::same(18.0))
                .inner_margin(Margin::same(28.0))
                .show(ui, |ui| {
                    ui.set_width(card_w);
                    ui.vertical_centered(|ui| {
                        // Adorable 76x76 centered Q-style Chibi Mascot!
                        let (mascot_r, _) =
                            ui.allocate_exact_size(Vec2::splat(76.0), Sense::hover());
                        ui.painter()
                            .circle_filled(mascot_r.center(), 38.0, pal.accent_soft);
                        icons::draw_chibi_mascot(
                            ui.painter(),
                            mascot_r.shrink(4.0),
                            MascotMood::Happy,
                            pal,
                        );

                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("欢迎来到 LitePy ~")
                                .size(23.0)
                                .strong()
                                .color(pal.text_primary),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("轻量原生 · 轻松看代码 · 开心写 Python")
                                .size(12.5)
                                .color(pal.text_secondary),
                        );

                        ui.add_space(20.0);

                        ui.horizontal(|ui| {
                            let btn_w = 144.0;
                            let gap = 14.0;
                            let offset = ((card_w - (btn_w * 2.0 + gap)) * 0.5).max(0.0);
                            ui.add_space(offset);

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("打开文件夹")
                                            .size(13.0)
                                            .color(Color32::WHITE)
                                            .strong(),
                                    )
                                    .fill(pal.accent)
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(14.0))
                                    .min_size(Vec2::new(btn_w, 36.0)),
                                )
                                .clicked()
                            {
                                actions.push(CodeViewAction::OpenFolder);
                            }

                            ui.add_space(gap);

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("新建文件")
                                            .size(13.0)
                                            .color(pal.secondary)
                                            .strong(),
                                    )
                                    .fill(pal.secondary_soft)
                                    .stroke(Stroke::new(
                                        1.5_f32,
                                        pal.secondary.gamma_multiply(0.55),
                                    ))
                                    .rounding(Rounding::same(14.0))
                                    .min_size(Vec2::new(btn_w, 36.0)),
                                )
                                .clicked()
                            {
                                actions.push(CodeViewAction::NewFile);
                            }
                        });

                        ui.add_space(22.0);

                        egui::Grid::new("welcome_shortcuts")
                            .num_columns(2)
                            .spacing(Vec2::new(28.0, 8.0))
                            .show(ui, |ui| {
                                shortcut_item(ui, "Ctrl+P", "快速打开", pal.accent, pal.accent_soft, pal);
                                shortcut_item(ui, "F5", "调试 / 继续", pal.success, pal.success_soft, pal);
                                ui.end_row();
                                shortcut_item(ui, "Ctrl+F", "页内查找", pal.cyan, pal.cyan_soft, pal);
                                shortcut_item(ui, "F10 / F11", "单步跳过 / 步入", pal.secondary, pal.secondary_soft, pal);
                                ui.end_row();
                                shortcut_item(ui, "Ctrl+G", "跳转行号", pal.warning, pal.folder_soft, pal);
                                shortcut_item(ui, "Ctrl+S", "保存文件", pal.accent, pal.accent_soft, pal);
                                ui.end_row();
                            });

                        if !recent_folders.is_empty() {
                            ui.add_space(16.0);
                            let (div_r, _) = ui.allocate_exact_size(
                                Vec2::new(card_w - 16.0, 1.0),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(div_r, Rounding::ZERO, pal.border);
                            ui.add_space(10.0);

                            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                ui.label(
                                    RichText::new("最近打开")
                                        .size(11.5)
                                        .strong()
                                        .color(pal.text_muted),
                                );
                            });
                            ui.add_space(4.0);

                            for dir in recent_folders.iter().take(4) {
                                let name = dir
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| dir.display().to_string());
                                let parent_str = dir
                                    .parent()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_default();

                                let (rr, r_resp) = ui.allocate_exact_size(
                                    Vec2::new(card_w - 12.0, 28.0),
                                    Sense::click(),
                                );
                                ui.painter().rect_filled(
                                    rr,
                                    Rounding::same(9.0),
                                    if r_resp.hovered() {
                                        pal.bg_hover
                                    } else {
                                        pal.bg_rail
                                    },
                                );
                                let ir = Rect::from_center_size(
                                    Pos2::new(rr.left() + 14.0, rr.center().y),
                                    Vec2::splat(13.0),
                                );
                                icons::paint_icon(ui.painter(), ir, Icon::FolderOpen, pal.folder);

                                let ng = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        name,
                                        FontId::proportional(12.0),
                                        if r_resp.hovered() {
                                            pal.accent
                                        } else {
                                            pal.text_primary
                                        },
                                    )
                                });
                                let nw = ng.size().x;
                                theme::paint_galley_left_centered(
                                    ui.painter(),
                                    rr.left() + 26.0,
                                    rr.center().y,
                                    ng,
                                    if r_resp.hovered() {
                                        pal.accent
                                    } else {
                                        pal.text_primary
                                    },
                                );
                                let px = rr.left() + 26.0 + nw + 10.0;
                                if !parent_str.is_empty() && px + 24.0 < rr.right() - 8.0 {
                                    let pg = ui.fonts(|f| {
                                        f.layout_no_wrap(
                                            parent_str,
                                            FontId::monospace(10.5),
                                            pal.text_muted,
                                        )
                                    });
                                    let clip = Rect::from_min_max(
                                        Pos2::new(px, rr.top()),
                                        Pos2::new(rr.right() - 8.0, rr.bottom()),
                                    );
                                    theme::paint_galley_left_centered(
                                        &ui.painter().with_clip_rect(clip),
                                        px,
                                        rr.center().y,
                                        pg,
                                        pal.text_muted,
                                    );
                                }
                                if r_resp
                                    .on_hover_text(format!("打开项目: {}", dir.display()))
                                    .clicked()
                                {
                                    actions.push(CodeViewAction::OpenRecentFolder(dir.clone()));
                                }
                                ui.add_space(3.0);
                            }
                        }
                    });
                });

            let cr = card_resp.response.rect;
            let ribbon = Rect::from_min_size(
                Pos2::new(cr.left() + 24.0, cr.top() + 3.0),
                Vec2::new((cr.width() - 48.0).max(20.0), 3.5),
            );
            theme::paint_accent_ribbon_rounded(ui.painter(), ribbon, pal);
            ui.add_space(16.0);
        });
        });
    });
}

fn shortcut_item(
    ui: &mut egui::Ui,
    key: &str,
    desc: &str,
    key_color: Color32,
    key_bg: Color32,
    pal: &ThemePalette,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        egui::Frame::none()
            .fill(key_bg)
            .stroke(Stroke::new(1.0_f32, key_color.gamma_multiply(0.35)))
            .rounding(Rounding::same(7.0))
            .inner_margin(Margin::symmetric(7.0, 2.5))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(key)
                        .monospace()
                        .size(11.0)
                        .strong()
                        .color(key_color),
                );
            });
        ui.label(
            RichText::new(desc)
                .size(12.0)
                .color(pal.text_secondary),
        );
    });
}
