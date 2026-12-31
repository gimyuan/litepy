use eframe::egui::{
    self, Align2, Color32, FontId, Id, Margin, Order, Pos2, Rect, RichText, Rounding, ScrollArea,
    Sense, Stroke, Vec2,
};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use crate::types::{GitRepoSnapshot, SearchMatch};
use crate::ui::git_panel::{self, GitPanelAction, GitPanelState};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::{self, ThemePalette};
use crate::workspace::{FileTreeNode, Workspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarTab {
    #[default]
    Files,
    Search,
    Git,
}

#[derive(Debug, Clone)]
pub struct FileContextTarget {
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_root: bool,
    pub pos: Pos2,
}

#[derive(Debug, Clone)]
pub enum SidebarAction {
    OpenFolder,
    RefreshTree,
    ExpandDir(PathBuf),
    OpenFile(PathBuf),
    OpenFileAtLine { path: PathBuf, line: usize },
    RequestCreateFile { parent_dir: PathBuf },
    RequestCreateFolder { parent_dir: PathBuf },
    RequestRename { path: PathBuf },
    RequestDelete { path: PathBuf, is_dir: bool },
    RevealInExplorer { path: PathBuf, is_dir: bool },
    RunSearch {
        query: String,
        case_sensitive: bool,
        whole_word: bool,
        include_exts: String,
    },
    ReplaceInWorkspace {
        query: String,
        replacement: String,
        case_sensitive: bool,
        whole_word: bool,
        include_exts: String,
    },
    Git(GitPanelAction),
}

pub struct SidebarState {
    pub visible: bool,
    pub active_tab: SidebarTab,
    pub expanded_dirs: HashSet<PathBuf>,
    pub file_context_menu: Option<FileContextTarget>,
    pub search_query: String,
    pub search_replace: String,
    pub search_replace_open: bool,
    pub search_replace_confirm: bool,
    pub search_case_sensitive: bool,
    pub search_whole_word: bool,
    pub search_include_exts: String,
    pub focus_search_next_frame: bool,
    pub search_in_progress: bool,
    pub search_header_label: Option<String>,
    pub search_results: Vec<SearchMatch>,
    pub has_searched: bool,
    pub git: GitPanelState,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            visible: true,
            active_tab: SidebarTab::Files,
            expanded_dirs: HashSet::new(),
            file_context_menu: None,
            search_query: String::new(),
            search_replace: String::new(),
            search_replace_open: false,
            search_replace_confirm: false,
            search_case_sensitive: false,
            search_whole_word: false,
            search_include_exts: String::new(),
            focus_search_next_frame: false,
            search_in_progress: false,
            search_header_label: None,
            search_results: Vec::new(),
            has_searched: false,
            git: GitPanelState::default(),
        }
    }
}

/// Renders the refined 46px Activity Rail with crisp colored vector icons.
pub fn show_activity_rail(
    ui: &mut egui::Ui,
    state: &mut SidebarState,
    git_dirty_count: usize,
    pal: &ThemePalette,
) {
    let rect = ui.max_rect();
    ui.painter().line_segment(
        [rect.right_top(), rect.right_bottom()],
        Stroke::new(1.0_f32, pal.border),
    );

    ui.vertical_centered(|ui| {
        ui.add_space(8.0);
        rail_button(
            ui,
            state,
            SidebarTab::Files,
            Icon::FolderClosed,
            "资源管理器",
            None,
            pal.folder,
            pal,
        );
        ui.add_space(6.0);
        rail_button(
            ui,
            state,
            SidebarTab::Search,
            Icon::Search,
            "全局搜索",
            None,
            pal.cyan,
            pal,
        );
        ui.add_space(6.0);
        let badge = (git_dirty_count > 0).then_some(git_dirty_count);
        rail_button(
            ui,
            state,
            SidebarTab::Git,
            Icon::GitBranch,
            "源代码管理 (Git)",
            badge,
            pal.secondary,
            pal,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn rail_button(
    ui: &mut egui::Ui,
    state: &mut SidebarState,
    tab: SidebarTab,
    icon: Icon,
    tooltip: &str,
    badge_count: Option<usize>,
    active_tint: Color32,
    pal: &ThemePalette,
) {
    let active = state.visible && state.active_tab == tab;
    let size = Vec2::new(34.0, 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());

    if active {
        ui.painter()
            .rect_filled(rect, Rounding::same(10.0), pal.bg_surface);
        ui.painter().rect_stroke(
            rect,
            Rounding::same(10.0),
            Stroke::new(1.5_f32, active_tint),
        );
        let bar = Rect::from_min_size(
            Pos2::new(ui.max_rect().left() + 1.0, rect.top() + 8.0),
            Vec2::new(3.0, rect.height() - 16.0),
        );
        ui.painter()
            .rect_filled(bar, Rounding::same(1.5), active_tint);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, Rounding::same(10.0), pal.bg_hover);
    }

    let icon_color = if active {
        active_tint
    } else if resp.hovered() {
        pal.text_primary
    } else {
        pal.text_secondary
    };
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(19.0));
    icons::paint_icon(ui.painter(), icon_rect, icon, icon_color);

    if let Some(count) = badge_count {
        let badge_pos = Pos2::new(rect.right() - 3.0, rect.top() + 4.0);
        ui.painter().circle_filled(badge_pos, 8.0, pal.danger);
        ui.painter().circle_stroke(
            badge_pos,
            8.0,
            Stroke::new(1.2_f32, pal.bg_rail),
        );
        let text = if count > 9 {
            "9+".to_string()
        } else {
            count.to_string()
        };
        ui.painter().text(
            badge_pos,
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(9.0),
            Color32::WHITE,
        );
    }

    if resp.on_hover_text(tooltip).clicked() {
        if state.visible && state.active_tab == tab {
            state.visible = false;
        } else {
            state.active_tab = tab;
            state.visible = true;
        }
    }
}

/// Renders the resizable sidebar body according to the active tab.
pub fn show_sidebar_content(
    ui: &mut egui::Ui,
    state: &mut SidebarState,
    workspace: Option<&Workspace>,
    active_file: Option<&Path>,
    git_snapshot: &GitRepoSnapshot,
    pal: &ThemePalette,
) -> Option<SidebarAction> {
    let rect = ui.max_rect();
    ui.painter().line_segment(
        [rect.right_top(), rect.right_bottom()],
        Stroke::new(1.0_f32, pal.border),
    );

    let mut action = None;

    egui::Frame::none()
        .fill(pal.bg_panel)
        .inner_margin(Margin::symmetric(10.0, 10.0))
        .show(ui, |ui| match state.active_tab {
            SidebarTab::Files => {
                action = show_files_tab(ui, state, workspace, active_file, pal);
            }
            SidebarTab::Search => {
                action = show_search_tab(ui, state, workspace, pal);
            }
            SidebarTab::Git => {
                if let Some(git_action) = git_panel::show(ui, git_snapshot, &mut state.git, pal) {
                    action = Some(SidebarAction::Git(git_action));
                }
            }
        });

    action
}

fn show_files_tab(
    ui: &mut egui::Ui,
    state: &mut SidebarState,
    workspace: Option<&Workspace>,
    active_file: Option<&Path>,
    pal: &ThemePalette,
) -> Option<SidebarAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("资源管理器")
                .size(11.5)
                .strong()
                .color(pal.text_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icons::icon_button(
                ui,
                Vec2::splat(22.0),
                Icon::FolderOpen,
                "打开文件夹",
                false,
                pal.folder,
                pal,
            )
            .clicked()
            {
                action = Some(SidebarAction::OpenFolder);
            }
            if workspace.is_some()
                && icons::icon_button(
                    ui,
                    Vec2::splat(22.0),
                    Icon::Refresh,
                    "刷新文件树",
                    false,
                    pal.text_secondary,
                    pal,
                )
                .clicked()
            {
                action = Some(SidebarAction::RefreshTree);
            }
        });
    });

    ui.add_space(6.0);

    let Some(ws) = workspace else {
        egui::Frame::none()
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.2_f32, pal.border))
            .rounding(Rounding::same(14.0))
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    let (badge_r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                    ui.painter()
                        .rect_filled(badge_r, Rounding::same(12.0), pal.folder_soft);
                    icons::paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_r.center(), Vec2::splat(20.0)),
                        Icon::FolderOpen,
                        pal.folder,
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("尚未打开项目文件夹")
                            .size(12.5)
                            .strong()
                            .color(pal.text_primary),
                    );
                    ui.add_space(10.0);
                    let (btn_r, btn_resp) =
                        ui.allocate_exact_size(Vec2::new(124.0, 32.0), Sense::click());
                    ui.painter().rect_filled(
                        btn_r,
                        Rounding::same(12.0),
                        if btn_resp.hovered() {
                            pal.accent.gamma_multiply(0.92)
                        } else {
                            pal.accent
                        },
                    );
                    ui.painter().text(
                        btn_r.center(),
                        Align2::CENTER_CENTER,
                        "打开文件夹",
                        FontId::proportional(12.5),
                        Color32::WHITE,
                    );
                    if btn_resp.clicked() {
                        action = Some(SidebarAction::OpenFolder);
                    }
                });
            });
        return action;
    };

    // Project root name bar with warm golden folder icon (right-clickable!)
    let root_row_w = ui.available_width();
    let (root_r, root_resp) = ui.allocate_exact_size(Vec2::new(root_row_w, 26.0), Sense::click());
    if root_resp.hovered() {
        ui.painter()
            .rect_filled(root_r, Rounding::same(7.0), pal.bg_hover);
    }
    let root_icon = Rect::from_center_size(
        Pos2::new(root_r.left() + 11.0, root_r.center().y),
        Vec2::splat(15.0),
    );
    icons::paint_icon(ui.painter(), root_icon, Icon::FolderOpen, pal.folder);
    paint_clipped_label(
        ui,
        &ws.tree.name,
        root_r.left() + 24.0,
        root_r,
        FontId::proportional(12.5),
        pal.text_primary,
    );
    if root_resp.secondary_clicked() {
        let pos = root_resp
            .interact_pointer_pos()
            .unwrap_or_else(|| root_r.left_bottom());
        state.file_context_menu = Some(FileContextTarget {
            path: ws.root().to_path_buf(),
            is_dir: true,
            is_root: true,
            pos,
        });
    }
    ui.add_space(4.0);

    ScrollArea::vertical()
        .id_salt("file_tree_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for child in &ws.tree.children {
                if let Some(a) = render_tree_node(ui, child, 0, state, active_file, pal) {
                    action = Some(a);
                }
            }
        });

    if state.file_context_menu.is_some() {
        if let Some(ctx_action) = show_file_context_menu(ui.ctx(), state, pal) {
            action = Some(ctx_action);
        }
    }

    action
}

fn render_tree_node(
    ui: &mut egui::Ui,
    node: &FileTreeNode,
    depth: usize,
    state: &mut SidebarState,
    active_file: Option<&Path>,
    pal: &ThemePalette,
) -> Option<SidebarAction> {
    let mut action = None;
    let row_h = 26.0;
    let indent_px = 14.0;
    let row_w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());

    let is_active = !node.is_dir && active_file == Some(node.path.as_path());
    if is_active {
        ui.painter()
            .rect_filled(rect, Rounding::same(8.0), pal.bg_active);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, Rounding::same(8.0), pal.bg_hover);
    }

    for d in 0..depth {
        let gx = rect.left() + 8.0 + (d as f32) * indent_px;
        ui.painter().line_segment(
            [Pos2::new(gx, rect.top()), Pos2::new(gx, rect.bottom())],
            Stroke::new(1.0_f32, pal.border),
        );
    }

    let x_base = rect.left() + 6.0 + (depth as f32) * indent_px;
    let cy = rect.center().y;

    if node.is_dir {
        let is_open = state.expanded_dirs.contains(&node.path);
        let chev_rect = Rect::from_center_size(Pos2::new(x_base + 5.0, cy), Vec2::splat(11.0));
        icons::paint_icon(
            ui.painter(),
            chev_rect,
            if is_open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            pal.text_muted,
        );

        // Warm golden-amber folders!
        let folder_rect = Rect::from_center_size(Pos2::new(x_base + 21.0, cy), Vec2::splat(14.0));
        icons::paint_icon(
            ui.painter(),
            folder_rect,
            if is_open {
                Icon::FolderOpen
            } else {
                Icon::FolderClosed
            },
            pal.folder,
        );

        let text_x = x_base + 33.0;
        paint_clipped_label(
            ui,
            &node.name,
            text_x,
            rect,
            FontId::proportional(12.5),
            pal.text_primary,
        );

        if resp.secondary_clicked() {
            let pos = resp
                .interact_pointer_pos()
                .unwrap_or_else(|| rect.left_bottom());
            state.file_context_menu = Some(FileContextTarget {
                path: node.path.clone(),
                is_dir: true,
                is_root: false,
                pos,
            });
        } else if resp.clicked() {
            state.file_context_menu = None;
            if is_open {
                state.expanded_dirs.remove(&node.path);
            } else {
                state.expanded_dirs.insert(node.path.clone());
                if !node.loaded {
                    action = Some(SidebarAction::ExpandDir(node.path.clone()));
                }
            }
        }

        if is_open {
            if !node.loaded {
                action = Some(SidebarAction::ExpandDir(node.path.clone()));
            } else {
                for child in &node.children {
                    if let Some(a) =
                        render_tree_node(ui, child, depth + 1, state, active_file, pal)
                    {
                        action = Some(a);
                    }
                }
            }
        }
    } else {
        // Distinct colorful file icon by extension!
        let file_rect = Rect::from_center_size(Pos2::new(x_base + 18.0, cy), Vec2::splat(14.0));
        icons::paint_colored_file_icon(ui.painter(), file_rect, &node.name, pal);

        let text_x = x_base + 31.0;
        paint_clipped_label(
            ui,
            &node.name,
            text_x,
            rect,
            FontId::proportional(12.5),
            if is_active {
                pal.text_primary
            } else {
                pal.text_secondary
            },
        );

        if resp.secondary_clicked() {
            let pos = resp
                .interact_pointer_pos()
                .unwrap_or_else(|| rect.left_bottom());
            state.file_context_menu = Some(FileContextTarget {
                path: node.path.clone(),
                is_dir: false,
                is_root: false,
                pos,
            });
        } else if resp.clicked() {
            state.file_context_menu = None;
            action = Some(SidebarAction::OpenFile(node.path.clone()));
        }
    }

    action
}

fn show_file_context_menu(
    ctx: &egui::Context,
    state: &mut SidebarState,
    pal: &ThemePalette,
) -> Option<SidebarAction> {
    let target = state.file_context_menu.clone()?;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.file_context_menu = None;
        return None;
    }

    let parent_dir = if target.is_dir {
        target.path.clone()
    } else {
        target
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| target.path.clone())
    };

    let menu_w = 194.0;
    let menu_h = if target.is_root { 126.0 } else { 188.0 };
    let screen = ctx.screen_rect();
    let x = target
        .pos
        .x
        .clamp(8.0, (screen.right() - menu_w - 8.0).max(8.0));
    let y = target
        .pos
        .y
        .clamp(8.0, (screen.bottom() - menu_h - 8.0).max(8.0));

    let mut chosen: Option<SidebarAction> = None;

    let area_resp = egui::Area::new(Id::new("litepy_file_tree_context_menu"))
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

                    if paint_menu_row(ui, "新建文件", false, pal) {
                        chosen = Some(SidebarAction::RequestCreateFile {
                            parent_dir: parent_dir.clone(),
                        });
                    }
                    if paint_menu_row(ui, "新建文件夹", false, pal) {
                        chosen = Some(SidebarAction::RequestCreateFolder {
                            parent_dir: parent_dir.clone(),
                        });
                    }
                    if !target.is_root {
                        if paint_menu_row(ui, "重命名", false, pal) {
                            chosen = Some(SidebarAction::RequestRename {
                                path: target.path.clone(),
                            });
                        }
                        if paint_menu_row(ui, "删除", true, pal) {
                            chosen = Some(SidebarAction::RequestDelete {
                                path: target.path.clone(),
                                is_dir: target.is_dir,
                            });
                        }
                    }

                    ui.add_space(3.0);
                    let (div_r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 1.0),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(div_r, Rounding::ZERO, pal.border);
                    ui.add_space(3.0);

                    if paint_menu_row(ui, "在资源管理器中打开", false, pal) {
                        chosen = Some(SidebarAction::RevealInExplorer {
                            path: target.path.clone(),
                            is_dir: target.is_dir,
                        });
                    }
                });
        });

    if chosen.is_some() {
        state.file_context_menu = None;
        return chosen;
    }

    if ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            if !area_resp.response.rect.contains(pos) {
                state.file_context_menu = None;
            }
        }
    }

    None
}

fn paint_menu_row(ui: &mut egui::Ui, label: &str, is_danger: bool, pal: &ThemePalette) -> bool {
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(
            r,
            Rounding::same(8.0),
            if is_danger {
                pal.diff_del_bg
            } else {
                pal.bg_hover
            },
        );
    }
    let fg = if is_danger {
        pal.danger
    } else if resp.hovered() {
        pal.accent
    } else {
        pal.text_primary
    };
    let g = ui.fonts(|f| f.layout_no_wrap(label.to_string(), FontId::proportional(12.0), fg));
    theme::paint_galley_left_centered(ui.painter(), r.left() + 10.0, r.center().y, g, fg);
    resp.clicked()
}

fn paint_clipped_label(
    ui: &egui::Ui,
    text: &str,
    x: f32,
    row_rect: Rect,
    font_id: FontId,
    color: Color32,
) {
    let galley = ui.fonts(|f| f.layout(text.to_string(), font_id, color, f32::INFINITY));
    let clip = Rect::from_min_max(
        Pos2::new(x, row_rect.top()),
        Pos2::new((row_rect.right() - 6.0).max(x), row_rect.bottom()),
    );
    ui.painter().with_clip_rect(clip).galley(
        Pos2::new(x, row_rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
}

fn show_search_tab(
    ui: &mut egui::Ui,
    state: &mut SidebarState,
    workspace: Option<&Workspace>,
    pal: &ThemePalette,
) -> Option<SidebarAction> {
    let mut action = None;

    ui.label(
        RichText::new("全局搜索")
            .size(11.5)
            .strong()
            .color(pal.text_muted),
    );
    ui.add_space(6.0);

    if workspace.is_none() {
        egui::Frame::none()
            .fill(pal.bg_surface)
            .stroke(Stroke::new(1.2_f32, pal.border))
            .rounding(Rounding::same(14.0))
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    let (badge_r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                    ui.painter()
                        .rect_filled(badge_r, Rounding::same(12.0), pal.cyan_soft);
                    icons::paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_r.center(), Vec2::splat(20.0)),
                        Icon::Search,
                        pal.cyan,
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("打开文件夹后可搜索全项目 ~")
                            .size(12.0)
                            .color(pal.text_secondary),
                    );
                });
            });
        return None;
    }

    let mut trigger_search = false;
    theme::input_frame(pal).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if icons::icon_button(
                ui,
                Vec2::splat(18.0),
                if state.search_replace_open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                "展开 / 收起全局替换",
                state.search_replace_open,
                if state.search_replace_open {
                    pal.accent
                } else {
                    pal.text_muted
                },
                pal,
            )
            .clicked()
            {
                state.search_replace_open = !state.search_replace_open;
                state.search_replace_confirm = false;
            }

            let avail = (ui.available_width() - 56.0).max(50.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.search_query)
                    .frame(false)
                    .hint_text(RichText::new("搜索关键字 (Enter)…").color(pal.text_muted))
                    .desired_width(avail),
            );
            if state.focus_search_next_frame {
                resp.request_focus();
                state.focus_search_next_frame = false;
            }
            if resp.changed() {
                state.search_replace_confirm = false;
                state.search_header_label = None;
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                trigger_search = true;
            }

            // Direct-painted cute Q-style `Aa` (Case) toggle chip
            let (aa_r, aa_resp) = ui.allocate_exact_size(Vec2::new(24.0, 22.0), Sense::click());
            let (aa_bg, aa_fg) = if state.search_case_sensitive {
                (pal.accent, Color32::WHITE)
            } else if aa_resp.hovered() {
                (pal.bg_hover, pal.text_primary)
            } else {
                (pal.bg_rail, pal.text_secondary)
            };
            ui.painter()
                .rect_filled(aa_r, Rounding::same(7.0), aa_bg);
            let aa_g = ui.fonts(|f| {
                f.layout_no_wrap("Aa".to_string(), FontId::proportional(10.5), aa_fg)
            });
            theme::paint_galley_centered(ui.painter(), aa_r.center(), aa_g, aa_fg);
            if aa_resp.on_hover_text("区分大小写").clicked() {
                state.search_case_sensitive = !state.search_case_sensitive;
                state.search_replace_confirm = false;
                if !state.search_query.is_empty() {
                    trigger_search = true;
                }
            }

            // Direct-painted cute Q-style `W` (Whole Word) toggle chip
            let (ww_r, ww_resp) = ui.allocate_exact_size(Vec2::new(22.0, 22.0), Sense::click());
            let (ww_bg, ww_fg) = if state.search_whole_word {
                (pal.secondary, Color32::WHITE)
            } else if ww_resp.hovered() {
                (pal.bg_hover, pal.text_primary)
            } else {
                (pal.bg_rail, pal.text_secondary)
            };
            ui.painter()
                .rect_filled(ww_r, Rounding::same(7.0), ww_bg);
            let ww_g = ui.fonts(|f| {
                f.layout_no_wrap("W".to_string(), FontId::monospace(10.5), ww_fg)
            });
            theme::paint_galley_centered(ui.painter(), ww_r.center(), ww_g, ww_fg);
            if ww_resp.on_hover_text("全词匹配").clicked() {
                state.search_whole_word = !state.search_whole_word;
                state.search_replace_confirm = false;
                if !state.search_query.is_empty() {
                    trigger_search = true;
                }
            }
        });
    });

    ui.add_space(5.0);

    // Compact extension filter pill (`过滤扩展名`, e.g. py,toml)
    egui::Frame::none()
        .fill(pal.bg_editor)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .rounding(Rounding::same(9.0))
        .inner_margin(Margin::symmetric(8.0, 4.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new("扩展名")
                        .size(10.5)
                        .color(pal.text_muted),
                );
                let ext_resp = ui.add(
                    egui::TextEdit::singleline(&mut state.search_include_exts)
                        .frame(false)
                        .font(egui::TextStyle::Monospace)
                        .hint_text(
                            RichText::new("如 py,toml（留空搜全部）")
                                .size(11.0)
                                .color(pal.text_muted),
                        )
                        .desired_width(f32::INFINITY),
                );
                if ext_resp.changed() {
                    state.search_replace_confirm = false;
                }
                if ext_resp.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && !state.search_query.is_empty()
                {
                    trigger_search = true;
                }
            });
        });

    // Collapsible Global Replace row
    if state.search_replace_open {
        ui.add_space(5.0);
        egui::Frame::none()
            .fill(pal.bg_rail)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::same(6.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let can_replace =
                        !state.search_query.trim().is_empty() && !state.search_in_progress;
                    let btn_w = if state.search_replace_confirm {
                        78.0
                    } else {
                        62.0
                    };
                    let in_w = (ui.available_width() - btn_w - 5.0).max(60.0);
                    egui::Frame::none()
                        .fill(pal.bg_editor)
                        .stroke(Stroke::new(1.0_f32, pal.border_strong))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::symmetric(7.0, 3.0))
                        .show(ui, |ui| {
                            ui.set_width(in_w - 16.0);
                            let rep_resp = ui.add(
                                egui::TextEdit::singleline(&mut state.search_replace)
                                    .frame(false)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text(
                                        RichText::new("全局替换为…")
                                            .size(11.0)
                                            .color(pal.text_muted),
                                    )
                                    .desired_width(f32::INFINITY),
                            );
                            if rep_resp.changed() {
                                state.search_replace_confirm = false;
                            }
                        });

                    let (br, b_resp) = ui.allocate_exact_size(
                        Vec2::new(btn_w, 24.0),
                        if can_replace {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
                    let (bg, fg, lbl) = if !can_replace {
                        (pal.bg_surface, pal.text_muted, "全部替换")
                    } else if state.search_replace_confirm {
                        (
                            if b_resp.hovered() {
                                pal.danger.gamma_multiply(0.92)
                            } else {
                                pal.danger
                            },
                            Color32::WHITE,
                            "确认替换",
                        )
                    } else if b_resp.hovered() {
                        (pal.accent, Color32::WHITE, "全部替换")
                    } else {
                        (pal.accent_soft, pal.accent, "全部替换")
                    };
                    ui.painter().rect_filled(br, Rounding::same(8.0), bg);
                    let bg_g = ui.fonts(|f| {
                        f.layout_no_wrap(lbl.to_string(), FontId::proportional(11.0), fg)
                    });
                    theme::paint_galley_centered(ui.painter(), br.center(), bg_g, fg);
                    if can_replace && b_resp.clicked() {
                        if state.search_replace_confirm {
                            state.search_replace_confirm = false;
                            action = Some(SidebarAction::ReplaceInWorkspace {
                                query: state.search_query.clone(),
                                replacement: state.search_replace.clone(),
                                case_sensitive: state.search_case_sensitive,
                                whole_word: state.search_whole_word,
                                include_exts: state.search_include_exts.clone(),
                            });
                        } else {
                            state.search_replace_confirm = true;
                        }
                    }
                });
                if state.search_replace_confirm {
                    ui.add_space(3.0);
                    let hint = if state.has_searched {
                        format!(
                            "将替换当前匹配的 {} 处，再次点击「确认替换」执行",
                            state.search_results.len()
                        )
                    } else {
                        "再次点击「确认替换」将在整个工作区执行替换".to_string()
                    };
                    ui.label(RichText::new(hint).size(10.5).color(pal.danger));
                }
            });
    }

    if trigger_search && !state.search_query.is_empty() {
        state.search_header_label = None;
        state.search_replace_confirm = false;
        action = Some(SidebarAction::RunSearch {
            query: state.search_query.clone(),
            case_sensitive: state.search_case_sensitive,
            whole_word: state.search_whole_word,
            include_exts: state.search_include_exts.clone(),
        });
    }

    ui.add_space(8.0);

    if state.search_in_progress {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(
                RichText::new("后台搜索中…")
                    .size(11.5)
                    .color(pal.text_secondary),
            );
        });
        ui.add_space(4.0);
    }

    if !state.has_searched && !state.search_in_progress {
        egui::Frame::none()
            .fill(pal.bg_rail)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::same(12.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("输入内容按 Enter，支持全词匹配、扩展名过滤与全局替换 (Ctrl+Shift+F) ~")
                        .size(11.5)
                        .color(pal.text_muted),
                );
            });
        return action;
    }

    ui.horizontal(|ui| {
        if let Some(hdr) = &state.search_header_label {
            theme::badge(
                ui,
                &format!("{} ({})", hdr, state.search_results.len()),
                pal.secondary,
                pal.secondary_soft,
            );
        } else {
            theme::badge(
                ui,
                &format!("{} 处匹配", state.search_results.len()),
                pal.cyan,
                pal.cyan_soft,
            );
        }
    });
    ui.add_space(4.0);

    let mut grouped: BTreeMap<PathBuf, Vec<&SearchMatch>> = BTreeMap::new();
    for m in &state.search_results {
        grouped.entry(m.file.clone()).or_default().push(m);
    }

    ScrollArea::vertical()
        .id_salt("search_results_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (file_path, matches) in grouped {
                let rel = workspace
                    .and_then(|ws| ws.relative_path(&file_path))
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| file_path.display().to_string());

                egui::CollapsingHeader::new(
                    RichText::new(format!("{}  ({})", rel, matches.len()))
                        .size(11.5)
                        .strong()
                        .color(pal.text_primary),
                )
                .id_salt(("search_grp", &file_path))
                .default_open(true)
                .show(ui, |ui| {
                    for m in matches {
                        let snippet = m.line_text.trim();
                        let row_w = ui.available_width();
                        let (row_r, row_resp) =
                            ui.allocate_exact_size(Vec2::new(row_w, 22.0), Sense::click());
                        if row_resp.hovered() {
                            ui.painter()
                                .rect_filled(row_r, Rounding::same(4.0), pal.bg_hover);
                        }
                        let line_tag = format!("L{}", m.line);
                        ui.painter().text(
                            Pos2::new(row_r.left() + 6.0, row_r.center().y),
                            Align2::LEFT_CENTER,
                            &line_tag,
                            FontId::monospace(10.5),
                            pal.accent,
                        );
                        paint_clipped_label(
                            ui,
                            snippet,
                            row_r.left() + 36.0,
                            row_r,
                            FontId::monospace(11.0),
                            pal.text_secondary,
                        );
                        if row_resp.clicked() {
                            action = Some(SidebarAction::OpenFileAtLine {
                                path: m.file.clone(),
                                line: m.line,
                            });
                        }
                    }
                });
                ui.add_space(3.0);
            }
        });

    action
}
