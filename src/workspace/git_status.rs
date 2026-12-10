//! Clickable Git Status popover anchored above the status bar: detailed breakdown of
//! staged, modified, untracked and conflicted files plus commits pending pull/push.

use gpui::{FontWeight, Hsla, Task};

use super::*;
use crate::{
    components::Kbd,
    git::{self, GitCommit, GitDetails, GitFile, GitStatus},
};

pub(super) struct GitPopover {
    dir: PathBuf,
    terminal: WeakEntity<Terminal>,
    details: Option<GitDetails>,
    error: Option<String>,
    /// Index into the flattened list of openable files (Conflicts -> Staged -> Modified ->
    /// Untracked) for keyboard navigation.
    selected: Option<usize>,
    loading: bool,
    _load: Task<()>,
}

impl GitPopover {
    fn openable_paths(&self) -> Vec<PathBuf> {
        let Some(details) = &self.details else {
            return Vec::new();
        };
        openable_files(details)
    }
}

fn openable_files(details: &GitDetails) -> Vec<PathBuf> {
    details
        .conflicted
        .iter()
        .chain(&details.staged)
        .chain(&details.modified)
        .chain(&details.untracked)
        .filter(|file| file.code != 'D')
        .map(|file| details.repo_root.join(&file.path))
        .collect()
}

fn step_selection(current: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match current {
        Some(ix) => (ix as isize + delta).rem_euclid(len as isize) as usize,
        None if delta >= 0 => 0,
        None => len - 1,
    })
}

impl Workspace {
    pub(super) fn toggle_git_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_popover.is_some() {
            self.dismiss_git_popover(window, cx);
            return;
        }
        let terminal = self.active_terminal(cx);
        let cwd = {
            let shell = terminal.read(cx).shell();
            if shell.remote.is_some() || shell.git.is_none() {
                return;
            }
            shell.cwd.clone()
        };
        let Some(dir) = cwd else {
            return;
        };
        // Don't stack the popover underneath or on top of another modal.
        self.clear_modal(cx);
        self.git_popover_focus.focus(window, cx);
        self.load_git_popover(terminal, dir, cx);
    }

    pub(super) fn refresh_git_popover(&mut self, cx: &mut Context<Self>) {
        if self.git_popover.is_none() {
            return;
        }
        let terminal = self.active_terminal(cx);
        let cwd = {
            let shell = terminal.read(cx).shell();
            if shell.remote.is_some() {
                self.git_popover = None;
                cx.notify();
                return;
            }
            shell.cwd.clone()
        };
        let Some(dir) = cwd else {
            self.git_popover = None;
            cx.notify();
            return;
        };
        self.load_git_popover(terminal, dir, cx);
    }

    fn load_git_popover(
        &mut self,
        terminal: Entity<Terminal>,
        dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let (existing_details, existing_selected) = self
            .git_popover
            .as_ref()
            .filter(|popover| popover.dir == dir)
            .map(|popover| (popover.details.clone(), popover.selected))
            .unwrap_or((None, None));
        let weak_terminal = terminal.downgrade();
        let read_dir = dir.clone();
        let check_dir = dir.clone();
        let read = cx
            .background_executor()
            .spawn(async move { git::read_details(&read_dir) });
        let load = cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(popover) = &mut this.git_popover else {
                    return;
                };
                if popover.dir != check_dir {
                    return;
                }
                match result {
                    Ok(Some(details)) => {
                        let status = details.status.clone();
                        let terminal = popover.terminal.clone();
                        let count = openable_files(&details).len();
                        popover.details = Some(details);
                        popover.error = None;
                        popover.loading = false;
                        popover.selected = popover
                            .selected
                            .filter(|&ix| ix < count)
                            .or_else(|| (count > 0).then_some(0));
                        terminal
                            .update(cx, |t, cx| t.set_git_status(Some(status), cx))
                            .ok();
                    }
                    Ok(None) => {
                        let terminal = popover.terminal.clone();
                        this.git_popover = None;
                        terminal.update(cx, |t, cx| t.set_git_status(None, cx)).ok();
                    }
                    Err(err) => {
                        popover.error = Some(err);
                        popover.loading = false;
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.git_popover = Some(GitPopover {
            dir,
            terminal: weak_terminal,
            details: existing_details,
            error: None,
            selected: existing_selected,
            loading: true,
            _load: load,
        });
        cx.notify();
    }

    fn step_git_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(popover) = &mut self.git_popover else {
            return;
        };
        let len = popover.openable_paths().len();
        popover.selected = step_selection(popover.selected, len, delta);
        cx.notify();
    }

    fn open_selected_git_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.git_popover.as_ref().and_then(|popover| {
            let paths = popover.openable_paths();
            let ix = popover.selected?;
            paths.get(ix).cloned()
        });
        if let Some(path) = path {
            self.open_git_path(path, window, cx);
        }
    }

    pub(super) fn dismiss_git_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_popover.take().is_some() {
            if let Some(tab) = self.tabs.get(self.active) {
                tab.view().focus_handle(cx).focus(window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn clear_git_popover(&mut self) {
        self.git_popover = None;
    }

    fn open_git_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_git_popover(window, cx);
        if path.is_dir() {
            cx.reveal_path(&path);
        } else if path.exists() {
            let file = crate::links::FileLink {
                path,
                line: None,
                column: None,
            };
            self.open_file(&file, window, cx);
        }
    }

    pub(super) fn render_git_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popover = self.git_popover.as_ref()?;
        let terminal = self.active_terminal(cx);
        let terminal_ref = terminal.read(cx);
        if terminal_ref.shell().remote.is_some() {
            return None;
        }
        let cached_status = terminal_ref.shell().git.clone();
        let status: GitStatus = popover
            .details
            .as_ref()
            .map(|d| d.status.clone())
            .or(cached_status)?;

        let tokens = cx.tokens().clone();
        let ui = &tokens.ui;
        let branch_color = tokens.syntax.subcommand;
        let staged_color = tokens.status.success;
        let modified_color = tokens.status.warning;
        let untracked_color = tokens.terminal.ansi.cyan;
        let conflicted_color = tokens.status.error;
        let pull_color = tokens.status.warning;
        let push_color = tokens.ui.accent;
        let selected = popover.selected;
        let has_openable = !popover.openable_paths().is_empty();

        let header = self.render_git_popover_header(&status, popover.loading, cx);

        let body = if let Some(error) = &popover.error {
            v_flex()
                .px(px(14.))
                .py(px(18.))
                .items_center()
                .gap(px(8.))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Custom(conflicted_color)),
                        )
                        .child(
                            Label::new("Couldn't read git status")
                                .size(LabelSize::Small)
                                .weight(FontWeight::MEDIUM),
                        ),
                )
                .child(
                    Label::new(error.clone())
                        .size(LabelSize::XSmall)
                        .color(Color::Muted),
                )
                .child(
                    Button::new("git-popover-retry", "Try Again")
                        .style(ButtonStyle::Outlined)
                        .size(ButtonSize::Compact)
                        .label_size(LabelSize::XSmall)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_git_popover(cx))),
                )
                .into_any_element()
        } else if let Some(details) = &popover.details {
            let mut sections: Vec<AnyElement> = Vec::new();
            let mut next_openable_index = 0usize;
            if status.behind > 0 {
                sections.push(render_commit_section(
                    "Pending Pull",
                    format!("↓{}", status.behind),
                    status.behind as usize,
                    &details.behind_commits,
                    pull_color,
                    ui,
                ));
            }
            if status.ahead > 0 {
                sections.push(render_commit_section(
                    "Pending Push",
                    format!("↑{}", status.ahead),
                    status.ahead as usize,
                    &details.ahead_commits,
                    push_color,
                    ui,
                ));
            }
            if status.conflicted > 0 {
                sections.push(self.render_file_section(
                    "conflicted",
                    "Conflicts",
                    format!("!{}", status.conflicted),
                    status.conflicted as usize,
                    &details.conflicted,
                    &details.repo_root,
                    conflicted_color,
                    selected,
                    &mut next_openable_index,
                    cx,
                ));
            }
            if status.staged > 0 {
                sections.push(self.render_file_section(
                    "staged",
                    "Staged",
                    format!("+{}", status.staged),
                    status.staged as usize,
                    &details.staged,
                    &details.repo_root,
                    staged_color,
                    selected,
                    &mut next_openable_index,
                    cx,
                ));
            }
            if status.modified > 0 {
                sections.push(self.render_file_section(
                    "modified",
                    "Modified",
                    format!("~{}", status.modified),
                    status.modified as usize,
                    &details.modified,
                    &details.repo_root,
                    modified_color,
                    selected,
                    &mut next_openable_index,
                    cx,
                ));
            }
            if status.untracked > 0 {
                sections.push(self.render_file_section(
                    "untracked",
                    "Untracked",
                    format!("?{}", status.untracked),
                    status.untracked as usize,
                    &details.untracked,
                    &details.repo_root,
                    untracked_color,
                    selected,
                    &mut next_openable_index,
                    cx,
                ));
            }
            if sections.is_empty() {
                let subtitle = match &status.upstream {
                    Some(upstream) => format!("In sync with {upstream}"),
                    None => "No upstream tracking branch configured".to_string(),
                };
                v_flex()
                    .px(px(14.))
                    .py(px(20.))
                    .items_center()
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                Icon::new(IconName::Check)
                                    .size(IconSize::Small)
                                    .color(Color::Custom(staged_color)),
                            )
                            .child(
                                Label::new("Working tree clean")
                                    .size(LabelSize::Small)
                                    .weight(FontWeight::MEDIUM),
                            ),
                    )
                    .child(
                        Label::new(subtitle)
                            .size(LabelSize::XSmall)
                            .color(Color::Placeholder),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .id("git-popover-scroll")
                    .overflow_y_scroll()
                    .max_h(px(360.))
                    .p(px(8.))
                    .gap(px(10.))
                    .children(sections)
                    .into_any_element()
            }
        } else {
            h_flex()
                .px(px(14.))
                .py(px(20.))
                .justify_center()
                .child(
                    Label::new("Loading git status…")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element()
        };

        let footer = h_flex()
            .px(px(10.))
            .py(px(6.))
            .justify_between()
            .items_center()
            .gap(px(8.))
            .bg(ui.chrome)
            .border_t_1()
            .border_color(ui.divider)
            .child(
                Button::new("git-popover-switch-branch", "Switch Branch…")
                    .style(ButtonStyle::Subtle)
                    .size(ButtonSize::Compact)
                    .label_size(LabelSize::XSmall)
                    .color(Color::Custom(branch_color))
                    .start_icon(
                        Icon::new(IconName::GitBranch)
                            .size(IconSize::XSmall)
                            .color(Color::Custom(branch_color)),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.clear_git_popover();
                        this.switch_branch(window, cx);
                    })),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .flex_none()
                    .when(has_openable, |this| {
                        this.child(kbd_hint("↑↓", "select"))
                            .child(kbd_hint("⏎", "open"))
                    })
                    .child(kbd_hint("r", "refresh"))
                    .child(kbd_hint("esc", "close")),
            );

        let card = v_flex()
            .id("git-status-popover")
            .key_context("GitStatusPopover")
            .track_focus(&self.git_popover_focus)
            .on_action(cx.listener(|this, _: &menu::Cancel, w, cx| this.dismiss_git_popover(w, cx)))
            .on_action(
                cx.listener(|this, _: &GitStatusPrev, _, cx| this.step_git_selection(-1, cx)),
            )
            .on_action(cx.listener(|this, _: &GitStatusNext, _, cx| this.step_git_selection(1, cx)))
            .on_action(
                cx.listener(|this, _: &GitStatusOpen, w, cx| this.open_selected_git_file(w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GitStatusRefresh, _, cx| this.refresh_git_popover(cx)),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(440.))
            .max_w_full()
            .rounded(metrics::RADIUS_POPUP)
            .bg(ui.surface)
            .border_1()
            .border_color(ui.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .child(header)
            .child(body)
            .child(footer);

        Some(
            div()
                .absolute()
                .top(TAB_BAR_HEIGHT)
                .left_0()
                .right_0()
                .bottom(STATUS_BAR_HEIGHT)
                .flex()
                .items_end()
                .justify_start()
                .pb(px(8.))
                .px(px(14.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.dismiss_git_popover(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn render_git_popover_header(
        &self,
        status: &GitStatus,
        loading: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let ui = &tokens.ui;
        let branch_color = tokens.syntax.subcommand;
        let staged_color = tokens.status.success;
        let modified_color = tokens.status.warning;
        let untracked_color = tokens.terminal.ansi.cyan;
        let conflicted_color = tokens.status.error;
        let pull_color = tokens.status.warning;
        let push_color = tokens.ui.accent;

        let mut badges: Vec<AnyElement> = Vec::new();
        if status.total_changes > 0 {
            let label = if status.total_changes == 1 {
                "1 change".to_string()
            } else {
                format!("{} changes", status.total_changes)
            };
            badges.push(pill(label, ui.text, ui.element_background));
        } else {
            badges.push(pill(
                "✓ Clean".to_string(),
                staged_color,
                tint(staged_color, 0.14),
            ));
        }
        if status.staged > 0 {
            badges.push(pill(
                format!("+{} staged", status.staged),
                staged_color,
                tint(staged_color, 0.14),
            ));
        }
        if status.modified > 0 {
            badges.push(pill(
                format!("~{} modified", status.modified),
                modified_color,
                tint(modified_color, 0.14),
            ));
        }
        if status.untracked > 0 {
            badges.push(pill(
                format!("?{} untracked", status.untracked),
                untracked_color,
                tint(untracked_color, 0.14),
            ));
        }
        if status.conflicted > 0 {
            badges.push(pill(
                format!("!{} conflicted", status.conflicted),
                conflicted_color,
                tint(conflicted_color, 0.14),
            ));
        }
        if status.behind > 0 {
            badges.push(pill(
                format!("↓{} pull", status.behind),
                pull_color,
                tint(pull_color, 0.14),
            ));
        }
        if status.ahead > 0 {
            badges.push(pill(
                format!("↑{} push", status.ahead),
                push_color,
                tint(push_color, 0.14),
            ));
        } else if status.behind == 0 && status.upstream.is_some() {
            badges.push(pill(
                "Up to date".to_string(),
                ui.text_muted,
                ui.element_background,
            ));
        }

        v_flex()
            .px(px(12.))
            .py(px(10.))
            .gap(px(8.))
            .border_b_1()
            .border_color(ui.divider)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                Icon::new(IconName::GitBranch)
                                    .size(IconSize::Small)
                                    .color(Color::Custom(branch_color)),
                            )
                            .child(
                                Label::new(status.display_name())
                                    .size(LabelSize::Small)
                                    .weight(FontWeight::SEMIBOLD)
                                    .color(Color::Custom(branch_color)),
                            )
                            .child(match &status.upstream {
                                Some(upstream) => div()
                                    .min_w_0()
                                    .child(
                                        Label::new(format!("→ {upstream}"))
                                            .size(LabelSize::XSmall)
                                            .color(Color::Muted)
                                            .truncate(),
                                    )
                                    .into_any_element(),
                                None => Label::new("no upstream")
                                    .size(LabelSize::XSmall)
                                    .color(Color::Placeholder)
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap(px(2.))
                            .items_center()
                            .when(loading, |this| {
                                this.child(
                                    Label::new("Refreshing…")
                                        .size(LabelSize::XSmall)
                                        .color(Color::Placeholder),
                                )
                            })
                            .child(
                                IconButton::new("git-popover-refresh", IconName::RotateCw)
                                    .style(ButtonStyle::Subtle)
                                    .size(ButtonSize::Compact)
                                    .icon_size(IconSize::XSmall)
                                    .tooltip(Tooltip::text("Refresh Git Status (r)"))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.refresh_git_popover(cx)),
                                    ),
                            )
                            .child(
                                IconButton::new("git-popover-close", IconName::Close)
                                    .style(ButtonStyle::Subtle)
                                    .size(ButtonSize::Compact)
                                    .icon_size(IconSize::XSmall)
                                    .tooltip(Tooltip::text("Close (Esc)"))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.dismiss_git_popover(w, cx)
                                    })),
                            ),
                    ),
            )
            .child(h_flex().flex_wrap().gap(px(5.)).children(badges))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_file_section(
        &self,
        id_prefix: &'static str,
        title: &'static str,
        badge: String,
        total: usize,
        files: &[GitFile],
        repo_root: &Path,
        color: Hsla,
        selected: Option<usize>,
        next_openable_index: &mut usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = cx.tokens().ui.clone();
        let remaining = total.saturating_sub(files.len());
        let rows: Vec<AnyElement> = files
            .iter()
            .enumerate()
            .map(|(ix, file)| {
                let deleted = file.code == 'D';
                let openable_ix = if deleted {
                    None
                } else {
                    let cur = *next_openable_index;
                    *next_openable_index += 1;
                    Some(cur)
                };
                let is_selected = openable_ix.is_some() && openable_ix == selected;
                let full_path = repo_root.join(&file.path);
                let tooltip_text = match &file.orig_path {
                    Some(orig) => format!("{orig} → {}", file.path),
                    None if deleted => format!("{} (deleted)", file.path),
                    None => file.path.clone(),
                };
                let path_el = render_file_path(file, deleted);
                let code_badge = div()
                    .size(px(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::RADIUS_KBD)
                    .bg(tint(color, 0.14))
                    .text_color(color)
                    .font_family(MONO_FONT_FAMILY)
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(file.code.to_string());

                h_flex()
                    .id((id_prefix, ix))
                    .px(px(6.))
                    .py(px(4.))
                    .gap(px(8.))
                    .rounded(metrics::RADIUS_ROW)
                    .border_1()
                    .border_color(if is_selected {
                        ui.accent
                    } else {
                        tint(ui.border, 0.)
                    })
                    .when(is_selected, |row| row.bg(ui.element_selected))
                    .items_center()
                    .when(!deleted, |row| {
                        row.cursor_pointer()
                            .hover(|style| {
                                style.bg(if is_selected {
                                    ui.element_selected
                                } else {
                                    ui.element_hover
                                })
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_git_path(full_path.clone(), window, cx);
                            }))
                    })
                    .when(deleted, |row| row.cursor_default())
                    .tooltip(Tooltip::text(tooltip_text))
                    .child(code_badge)
                    .child(path_el)
                    .when(deleted, |row| {
                        row.child(
                            Label::new("deleted")
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        v_flex()
            .gap(px(2.))
            .child(section_header(title, badge, color))
            .children(rows)
            .when(remaining > 0, |this| {
                this.child(
                    div().px(px(8.)).py(px(2.)).child(
                        Label::new(format!("+ {remaining} more"))
                            .size(LabelSize::XSmall)
                            .color(Color::Placeholder),
                    ),
                )
            })
            .into_any_element()
    }
}

fn kbd_hint(keys: &'static str, label: &'static str) -> AnyElement {
    h_flex()
        .gap(px(4.))
        .items_center()
        .child(Kbd::new(keys))
        .child(
            Label::new(label)
                .size(LabelSize::XSmall)
                .color(Color::Placeholder),
        )
        .into_any_element()
}

fn render_commit_section(
    title: &'static str,
    badge: String,
    total: usize,
    commits: &[GitCommit],
    color: Hsla,
    ui: &crate::tokens::UiColors,
) -> AnyElement {
    let remaining = total.saturating_sub(commits.len());
    let rows: Vec<AnyElement> = commits
        .iter()
        .enumerate()
        .map(|(ix, commit)| {
            h_flex()
                .id((title, ix))
                .px(px(6.))
                .py(px(4.))
                .gap(px(8.))
                .rounded(metrics::RADIUS_ROW)
                .items_center()
                .hover(|style| style.bg(ui.element_hover))
                .tooltip(Tooltip::text(format!("{} {}", commit.hash, commit.subject)))
                .child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(metrics::RADIUS_KBD)
                        .bg(tint(color, 0.14))
                        .font_family(MONO_FONT_FAMILY)
                        .text_size(px(10.5))
                        .text_color(color)
                        .child(commit.hash.clone()),
                )
                .child(
                    div().min_w_0().flex_1().child(
                        Label::new(commit.subject.clone())
                            .size(LabelSize::Small)
                            .truncate(),
                    ),
                )
                .into_any_element()
        })
        .collect();

    v_flex()
        .gap(px(2.))
        .child(section_header(title, badge, color))
        .when(rows.is_empty(), |this| {
            this.child(
                div().px(px(8.)).py(px(4.)).child(
                    Label::new("Commits could not be listed")
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder),
                ),
            )
        })
        .children(rows)
        .when(remaining > 0 && !commits.is_empty(), |this| {
            this.child(
                div().px(px(8.)).py(px(2.)).child(
                    Label::new(format!("+ {remaining} more commits"))
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder),
                ),
            )
        })
        .into_any_element()
}

fn section_header(title: &'static str, badge: String, color: Hsla) -> AnyElement {
    h_flex()
        .px(px(6.))
        .py(px(3.))
        .justify_between()
        .items_center()
        .child(
            Label::new(title)
                .size(LabelSize::XSmall)
                .weight(FontWeight::SEMIBOLD)
                .color(Color::Muted),
        )
        .child(
            div()
                .font_family(MONO_FONT_FAMILY)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(badge),
        )
        .into_any_element()
}

fn pill(text: String, color: Hsla, bg: Hsla) -> AnyElement {
    div()
        .px(px(6.))
        .py(px(2.))
        .rounded(metrics::RADIUS_KBD)
        .bg(bg)
        .text_color(color)
        .font_family(MONO_FONT_FAMILY)
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .child(text)
        .into_any_element()
}

fn render_file_path(file: &GitFile, deleted: bool) -> AnyElement {
    let text_color = if deleted {
        Color::Muted
    } else {
        Color::Default
    };
    if let Some(orig) = &file.orig_path {
        return div()
            .min_w_0()
            .flex_1()
            .font_family(MONO_FONT_FAMILY)
            .child(
                Label::new(format!("{orig} → {}", file.path))
                    .size(LabelSize::Small)
                    .color(text_color)
                    .truncate(),
            )
            .into_any_element();
    }
    let (dir, name) = split_display_path(&file.path);
    h_flex()
        .min_w_0()
        .flex_1()
        .gap(px(6.))
        .items_baseline()
        .font_family(MONO_FONT_FAMILY)
        .child(
            Label::new(name.to_string())
                .size(LabelSize::Small)
                .color(text_color),
        )
        .when(!dir.is_empty(), |this| {
            this.child(
                div().min_w_0().flex_1().child(
                    Label::new(dir.to_string())
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder)
                        .truncate(),
                ),
            )
        })
        .into_any_element()
}

/// Splits `src/agent_mode/panel.rs` into `("src/agent_mode", "panel.rs")`, keeping a
/// trailing `/` on untracked directories like `anti-slop/`.
fn split_display_path(path: &str) -> (&str, &str) {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    match trimmed.rfind('/') {
        Some(ix) => (&path[..ix], &path[ix + 1..]),
        None => ("", path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_display_paths_cleanly() {
        assert_eq!(
            split_display_path("src/agent_mode/panel.rs"),
            ("src/agent_mode", "panel.rs")
        );
        assert_eq!(split_display_path("README.md"), ("", "README.md"));
        assert_eq!(split_display_path("anti-slop/"), ("", "anti-slop/"));
        assert_eq!(split_display_path("a/b/dir/"), ("a/b", "dir/"));
    }

    #[test]
    fn steps_keyboard_selection_with_wraparound() {
        assert_eq!(step_selection(None, 0, 1), None);
        assert_eq!(step_selection(None, 3, 1), Some(0));
        assert_eq!(step_selection(None, 3, -1), Some(2));
        assert_eq!(step_selection(Some(0), 3, -1), Some(2));
        assert_eq!(step_selection(Some(2), 3, 1), Some(0));
        assert_eq!(step_selection(Some(1), 3, 1), Some(2));
    }

    #[test]
    fn openable_files_skips_deleted_entries_in_display_order() {
        let details = GitDetails {
            repo_root: PathBuf::from("/repo"),
            staged: vec![
                GitFile {
                    code: 'D',
                    path: "gone.rs".into(),
                    orig_path: None,
                },
                GitFile {
                    code: 'M',
                    path: "kept.rs".into(),
                    orig_path: None,
                },
            ],
            untracked: vec![GitFile {
                code: '?',
                path: "new.rs".into(),
                orig_path: None,
            }],
            ..Default::default()
        };
        assert_eq!(
            openable_files(&details),
            vec![
                PathBuf::from("/repo/kept.rs"),
                PathBuf::from("/repo/new.rs")
            ]
        );
    }
}
