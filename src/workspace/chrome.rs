//! The window's chrome around the panes: tab bar, status bar, the remote session's status bar
//! and production strip, and the screen shown when no terminal could start.

use super::*;

pub(super) fn short_command(command: &str) -> String {
    let words: Vec<&str> = command.split_whitespace().take(3).collect();
    let mut text = words.join(" ");
    if text.chars().count() > 28 {
        text = text.chars().take(27).collect::<String>() + "…";
    }
    text
}

fn dir_name(path: &Path) -> String {
    if state::home_dir().is_some_and(|home| home == path) {
        return "~".into();
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// `~` in place of home and, for long paths, only the last three folders (like the prompt).
pub(super) fn abbreviate_home(path: &Path) -> String {
    let (prefix, rest) = match state::home_dir()
        .and_then(|home| path.strip_prefix(&home).ok().map(Path::to_path_buf))
    {
        Some(rest) if rest.as_os_str().is_empty() => return "~".into(),
        Some(rest) => ("~/", rest),
        None => ("/", path.strip_prefix("/").unwrap_or(path).to_path_buf()),
    };
    let parts: Vec<_> = rest
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    if parts.len() > 3 {
        format!("…/{}", parts[parts.len() - 3..].join("/"))
    } else {
        format!("{prefix}{}", parts.join("/"))
    }
}

impl Workspace {
    /// The running command, else the current folder, else the title set by the shell.
    pub(super) fn tab_title(&self, ix: usize, cx: &App) -> SharedString {
        let terminal = self.tabs[ix].view().read(cx).terminal().read(cx);
        let shell = terminal.shell();
        // Over SSH, the host; if disconnected, still the host (struck through in the tab).
        if let Some(remote) = &shell.remote {
            return remote.target.alias.clone().into();
        }
        if let (Some(disconnected), None) = (&shell.disconnected, &shell.running) {
            return disconnected.target.alias.clone().into();
        }
        if let Some(running) = shell.running.as_ref().filter(|r| !r.text.trim().is_empty()) {
            return short_command(&running.text).into();
        }
        if let Some(cwd) = &shell.cwd {
            return dir_name(cwd).into();
        }
        match terminal.title() {
            Some(title) if !title.trim().is_empty() => title.trim().to_string().into(),
            _ => self.shell_name.clone().into(),
        }
    }

    /// Whether a program in any of the tab's panes says it waits for the user.
    fn is_blocked(&self, ix: usize, cx: &App) -> bool {
        self.tabs[ix].panes.iter().any(|pane| {
            let terminal = pane.view.read(cx).terminal().read(cx);
            !terminal.has_exited() && terminal.shell().programs.is_blocked()
        })
    }

    /// Whether any pane in the tab has a running command.
    fn is_running(&self, ix: usize, cx: &App) -> bool {
        self.tabs[ix].panes.iter().any(|pane| {
            pane.view
                .read(cx)
                .terminal()
                .read(cx)
                .shell()
                .running
                .is_some()
        })
    }

    fn render_tab(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement {
        // A program that waits for the user keeps the tab flagged until it gets its answer.
        let state = if self.tabs[ix].needs_attention || self.is_blocked(ix, cx) {
            TabState::Attention
        } else if self.is_running(ix, cx) {
            TabState::Running
        } else {
            TabState::Idle
        };
        let shell = self.tabs[ix].shell(cx);
        let remote = shell
            .remote
            .as_ref()
            .map(|r| (r.identity.color(cx), r.identity.label.clone()))
            .or_else(|| {
                shell
                    .disconnected
                    .as_ref()
                    .filter(|_| shell.running.is_none())
                    .map(|d| (d.identity.color(cx), d.identity.label.clone()))
            });
        let disconnected =
            shell.remote.is_none() && shell.running.is_none() && shell.disconnected.is_some();
        TabItem::new(("tab", ix), self.tab_title(ix, cx))
            .selected(ix == self.active)
            .state(state)
            .when_some(remote, |tab, (color, label)| {
                tab.remote(color, label.map(Into::into))
            })
            .when(disconnected, |tab| {
                tab.disconnected(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.reconnect_tab(ix, window, cx)
                }))
            })
            .when(ix < 9, |tab| {
                tab.shortcut(shortcuts::label(&format!("cmd-{}", ix + 1)))
            })
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.activate(ix, window, cx)),
            )
            .on_close(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.request_close_tab(ix, window, cx)
            }))
            .on_middle_click(cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                this.request_close_tab(ix, window, cx)
            }))
    }

    /// Draggable region (transparent title bar on macOS).
    fn drag_region(&self, id: &'static str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.should_move = true),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.should_move = false),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.should_move = false))
            .on_mouse_move(cx.listener(|this, _, window, _| {
                if this.should_move {
                    this.should_move = false;
                    window.start_window_move();
                }
            }))
            .on_click(|event, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            })
    }

    pub(super) fn render_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = (0..self.tabs.len())
            .map(|ix| self.render_tab(ix, cx).into_any_element())
            .collect::<Vec<_>>();
        let ui = cx.tokens().ui.clone();
        let border = ui.border;

        h_flex()
            .h(TAB_BAR_HEIGHT)
            .w_full()
            .flex_none()
            .bg(ui.chrome)
            // Room for the macOS traffic lights; elsewhere the system draws the title bar.
            .child(
                self.drag_region("traffic-lights", cx)
                    .w(px(if cfg!(target_os = "macos") { 80. } else { 8. }))
                    .flex_none()
                    .border_b_1()
                    .border_color(border),
            )
            .child(
                h_flex()
                    .id("tabs")
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .children(tabs)
                    .child(
                        h_flex()
                            .h_full()
                            .flex_none()
                            .px(px(6.))
                            .border_b_1()
                            .border_color(border)
                            .child(
                                IconButton::new("new-tab", IconName::Plus)
                                    .icon_size(IconSize::Small)
                                    .size(ButtonSize::Medium)
                                    .tooltip(Tooltip::for_action_title("New Tab", &NewTab))
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(NewTab.boxed_clone(), cx)
                                    }),
                            ),
                    )
                    .child(
                        self.drag_region("tab-bar-drag", cx)
                            .flex_1()
                            .min_w(px(24.))
                            .border_b_1()
                            .border_color(border),
                    ),
            )
            .child(
                h_flex()
                    .h_full()
                    .flex_none()
                    .px(px(10.))
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Button::new("command-palette", "Commands")
                            .style(ButtonStyle::Outlined)
                            .size(ButtonSize::Medium)
                            .label_size(LabelSize::Small)
                            .color(Color::Muted)
                            .start_icon(
                                Icon::new(IconName::MagnifyingGlass)
                                    .size(IconSize::XSmall)
                                    .color(Color::Muted),
                            )
                            .key_binding(ui::KeyBinding::for_action(&ToggleCommandPalette, cx))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(ToggleCommandPalette.boxed_clone(), cx)
                            }),
                    ),
            )
    }

    /// Current branch (click to switch) and color-coded status summary (click for popover).
    fn render_git(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let terminal = self.active_terminal(cx);
        let git = terminal.read(cx).shell().git.clone()?;
        let tokens = cx.tokens().clone();
        let ui = &tokens.ui;
        let branch_color = Color::Custom(tokens.syntax.subcommand);
        let staged_color = tokens.status.success;
        let modified_color = tokens.status.warning;
        let untracked_color = tokens.terminal.ansi.cyan;
        let conflicted_color = tokens.status.error;
        let pull_color = tokens.status.warning;
        let push_color = tokens.ui.accent;
        let popover_open = self.git_popover.is_some();

        let menu = Button::new("branch", git.display_name())
            .style(ButtonStyle::Subtle)
            .size(ButtonSize::Compact)
            .label_size(LabelSize::Small)
            .color(branch_color)
            .start_icon(
                Icon::new(IconName::GitBranch)
                    .size(IconSize::XSmall)
                    .color(branch_color),
            )
            .tooltip(Tooltip::for_action_title("Switch Branch", &SwitchBranch))
            .on_click(|_, window, cx| window.dispatch_action(SwitchBranch.boxed_clone(), cx));

        let tooltip = git_status_tooltip(&git);
        let has_sync = git.behind > 0 || git.ahead > 0;
        let total_label = if git.total_changes == 1 {
            "1 change".to_string()
        } else {
            format!("{} changes", git.total_changes)
        };

        let status_pill = h_flex()
            .id("git-status-button")
            .h(px(20.))
            .px(px(6.))
            .gap(px(5.))
            .items_center()
            .rounded(px(4.))
            .border_1()
            .border_color(if popover_open {
                ui.border_strong
            } else {
                tint(ui.border, 0.)
            })
            .cursor_pointer()
            .when(popover_open, |this| this.bg(ui.element_selected))
            .hover(|style| style.bg(ui.element_hover))
            .active(|style| style.bg(ui.element_selected).border_color(ui.border_strong))
            .tooltip(Tooltip::text(tooltip))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_git_status(window, cx)))
            .when(!git.is_clean(), |this| {
                this.child(
                    Label::new(total_label.clone())
                        .size(LabelSize::Small)
                        .color(Color::Default),
                )
                .child(
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .font_family(MONO_FONT_FAMILY)
                        .when(git.staged > 0, |el| {
                            el.child(
                                Label::new(format!("+{}", git.staged))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Custom(staged_color)),
                            )
                        })
                        .when(git.modified > 0, |el| {
                            el.child(
                                Label::new(format!("~{}", git.modified))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Custom(modified_color)),
                            )
                        })
                        .when(git.untracked > 0, |el| {
                            el.child(
                                Label::new(format!("?{}", git.untracked))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Custom(untracked_color)),
                            )
                        })
                        .when(git.conflicted > 0, |el| {
                            el.child(
                                Label::new(format!("!{}", git.conflicted))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Custom(conflicted_color)),
                            )
                        }),
                )
            })
            .when(git.is_clean(), |this| {
                this.child(
                    Icon::new(IconName::Check)
                        .size(IconSize::XSmall)
                        .color(Color::Custom(staged_color)),
                )
                .when(!has_sync, |el| {
                    el.child(
                        Label::new("clean")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                })
            })
            .when(has_sync, |this| {
                this.child(
                    Label::new("·")
                        .size(LabelSize::Small)
                        .color(Color::Placeholder),
                )
                .child(
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .font_family(MONO_FONT_FAMILY)
                        .when(git.behind > 0, |el| {
                            el.child(
                                Label::new(format!("↓{}", git.behind))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Custom(pull_color)),
                            )
                        })
                        .when(git.ahead > 0, |el| {
                            el.child(
                                Label::new(format!("↑{}", git.ahead))
                                    .size(LabelSize::XSmall)
                                    .color(Color::Custom(push_color)),
                            )
                        }),
                )
            });

        Some(
            h_flex()
                .flex_none()
                .gap(px(4.))
                .items_center()
                .child(menu)
                .child(status_pill)
                .into_any_element(),
        )
    }

    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(remote) = self.render_remote_status_bar(cx) {
            return remote;
        }
        let git = self.render_git(cx);
        let ui = cx.tokens().ui.clone();
        let terminal = self.active_terminal(cx);
        let terminal = terminal.read(cx);
        let size = terminal.size();
        let shell = terminal.shell();
        let tab_count = self.tabs.len();

        let (dot, block) = match (&shell.running, &shell.last) {
            (Some(running), _) => (
                DotState::Attention,
                Some(BlockStatus::Running(running.started.elapsed())),
            ),
            (None, Some(last)) => {
                let exit_code = last.exit_code.unwrap_or(0);
                let dot = if exit_code == 0 {
                    DotState::Success
                } else {
                    DotState::Error
                };
                (
                    dot,
                    Some(BlockStatus::Finished {
                        exit_code,
                        duration: last.duration,
                    }),
                )
            }
            (None, None) => (DotState::Success, None),
        };

        h_flex()
            .h(STATUS_BAR_HEIGHT)
            .flex_none()
            .px(px(14.))
            .gap(metrics::SPACE_4)
            .justify_between()
            .overflow_hidden()
            .bg(ui.chrome)
            .border_t_1()
            .border_color(ui.border)
            .child(
                h_flex()
                    .gap(metrics::SPACE_4)
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .flex_none()
                            .child(StatusDot::new(dot).small())
                            .child(
                                Label::new(self.shell_name.clone())
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                    )
                    .when_some(shell.cwd.as_ref(), |this, cwd| {
                        this.child(
                            div().min_w_0().child(
                                Label::new(abbreviate_home(cwd))
                                    .size(LabelSize::Small)
                                    .color(Color::Placeholder)
                                    .truncate(),
                            ),
                        )
                    })
                    .children(git),
            )
            .child(
                h_flex()
                    .gap(metrics::SPACE_4)
                    .flex_none()
                    .font_family(MONO_FONT_FAMILY)
                    .children(block)
                    .child(
                        Label::new(if tab_count == 1 {
                            "1 tab".to_string()
                        } else {
                            format!("{tab_count} tabs")
                        })
                        .size(LabelSize::XSmall)
                        .color(Color::Placeholder),
                    )
                    .child(
                        Label::new(format!("{}×{}", size.columns, size.lines))
                            .size(LabelSize::XSmall)
                            .color(Color::Placeholder),
                    )
                    .child(updates::status_item(cx)),
            )
            .into_any_element()
    }

    pub(super) fn active_is_production(&self, cx: &App) -> bool {
        self.tabs
            .get(self.active)
            .and_then(|tab| {
                tab.view()
                    .read(cx)
                    .terminal()
                    .read(cx)
                    .shell()
                    .remote
                    .as_ref()
                    .map(|r| r.identity.production)
            })
            .unwrap_or(false)
    }

    /// Banner below the tabs when the active session is a production one.
    pub(super) fn render_production_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let terminal = self.active_terminal(cx);
        let terminal = terminal.read(cx);
        let remote = terminal
            .shell()
            .remote
            .as_ref()
            .filter(|r| r.identity.production)?;
        let color = remote.identity.color(cx);
        let label = remote
            .identity
            .label
            .clone()
            .map(|l| {
                if l.eq_ignore_ascii_case("prod") {
                    "PRODUCTION".to_string()
                } else {
                    l.to_uppercase()
                }
            })
            .unwrap_or_else(|| "PRODUCTION".into());
        let reason = match (&remote.identity.matched, &hosts::rules(cx).source) {
            (Some(pattern), RulesSource::File(_)) => {
                format!("· matches {pattern} in hosts.json")
            }
            (Some(pattern), RulesSource::Defaults) => {
                format!("· matches {pattern} (default rule)")
            }
            (None, _) => String::new(),
        };
        Some(
            h_flex()
                .h(px(30.))
                .flex_none()
                .px(metrics::SPACE_4)
                .gap(px(10.))
                .justify_between()
                .overflow_hidden()
                .bg(tint(color, 0.12))
                .border_b_1()
                .border_color(tint(color, 0.35))
                .child(
                    h_flex()
                        .gap(px(10.))
                        .min_w_0()
                        .child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Custom(color)),
                        )
                        .child(
                            Label::new(label)
                                .size(LabelSize::Small)
                                .weight(gpui::FontWeight::SEMIBOLD)
                                .color(Color::Custom(color)),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT_FAMILY)
                                .child(Label::new(remote.user_at_host()).size(LabelSize::Small)),
                        )
                        .child(
                            Label::new(reason)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                )
                .child(
                    h_flex()
                        .gap(px(6.))
                        .flex_none()
                        .child(
                            Icon::new(IconName::Lock)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            Label::new("Paste protection")
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_remote_status_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ui = cx.tokens().ui.clone();
        let terminal = self.active_terminal(cx);
        let terminal = terminal.read(cx);
        let size = terminal.size();
        let remote = terminal.shell().remote.as_ref()?;
        let color = remote.identity.color(cx);
        let address = remote
            .resolved
            .as_ref()
            .map(|r| format!("{}:{}", r.hostname, r.port));
        let minutes = remote.started.elapsed().as_secs() / 60;
        let connected = if minutes == 0 {
            "connected · just now".to_string()
        } else if minutes < 60 {
            format!("connected · {minutes} min")
        } else {
            format!("connected · {}h {}min", minutes / 60, minutes % 60)
        };
        let tab_count = self.tabs.len();

        Some(
            h_flex()
                .h(STATUS_BAR_HEIGHT)
                .flex_none()
                .px(px(14.))
                .gap(metrics::SPACE_4)
                .justify_between()
                .overflow_hidden()
                .bg(ui.chrome)
                .border_t_1()
                .border_color(ui.border)
                .child(
                    h_flex()
                        .gap(metrics::SPACE_4)
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .flex_none()
                                .child(div().size(px(6.)).rounded_full().bg(color))
                                .child(
                                    Label::new("ssh").size(LabelSize::Small).color(Color::Muted),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .flex_none()
                                .child(
                                    Icon::new(IconName::ArrowRightLeft)
                                        .size(IconSize::XSmall)
                                        .color(Color::Custom(color)),
                                )
                                .child(
                                    div().font_family(MONO_FONT_FAMILY).child(
                                        Label::new(remote.user_at_host())
                                            .size(LabelSize::Small)
                                            .color(Color::Custom(color)),
                                    ),
                                ),
                        )
                        .when_some(address, |this, address| {
                            this.child(
                                div().font_family(MONO_FONT_FAMILY).child(
                                    Label::new(address)
                                        .size(LabelSize::XSmall)
                                        .color(Color::Placeholder),
                                ),
                            )
                        })
                        .when_some(remote.remote_cwd.clone(), |this, cwd| {
                            this.child(
                                div().min_w_0().child(
                                    Label::new(cwd)
                                        .size(LabelSize::Small)
                                        .color(Color::Placeholder)
                                        .truncate(),
                                ),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .gap(metrics::SPACE_4)
                        .flex_none()
                        .font_family(MONO_FONT_FAMILY)
                        .child(
                            Label::new(connected)
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder),
                        )
                        .child(
                            Label::new(if tab_count == 1 {
                                "1 tab".to_string()
                            } else {
                                format!("{tab_count} tabs")
                            })
                            .size(LabelSize::XSmall)
                            .color(Color::Placeholder),
                        )
                        .child(
                            Label::new(format!("{}×{}", size.columns, size.lines))
                                .size(LabelSize::XSmall)
                                .color(Color::Placeholder),
                        ),
                )
                .into_any_element(),
        )
    }

    /// What the window shows when not even one terminal could start: the reason, and ways
    /// to fix the settings and try again. Everything else assumes there's a tab.
    pub(super) fn render_without_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let reason = self
            .command_notice
            .clone()
            .unwrap_or_else(|| "Couldn't open the terminal.".to_string());
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .bg(cx.tokens().ui.background)
            .text_color(cx.tokens().ui.text)
            .font_family(UI_FONT_FAMILY)
            .text_size(UI_FONT_SIZE)
            .child(Label::new(reason))
            .child(
                Label::new("Check \"shell\" in the settings, or see the log for details.")
                    .color(Color::Muted)
                    .size(LabelSize::Small),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("no-tabs-settings", "Open Settings")
                            .style(ButtonStyle::Outlined)
                            .size(ButtonSize::Large)
                            .label_size(LabelSize::Small)
                            .on_click(cx.listener(|this, _, _, cx| match config::ensure_file() {
                                Ok(path) => cx.open_with_system(&path),
                                Err(err) => {
                                    this.command_notice =
                                        Some(format!("Couldn't create config.json: {err}"));
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("no-tabs-retry", "Try Again")
                            .style(ButtonStyle::Filled)
                            .size(ButtonSize::Large)
                            .label_size(LabelSize::Small)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_tab_in(state::last_cwd(), window, cx);
                            })),
                    ),
            )
    }
}

fn git_status_tooltip(git: &crate::git::GitStatus) -> String {
    let mut parts = Vec::new();
    if git.is_clean() {
        parts.push("Working tree clean".to_string());
    } else {
        let mut breakdown = Vec::new();
        if git.staged > 0 {
            breakdown.push(format!("+{} staged", git.staged));
        }
        if git.modified > 0 {
            breakdown.push(format!("~{} modified", git.modified));
        }
        if git.untracked > 0 {
            breakdown.push(format!("?{} untracked", git.untracked));
        }
        if git.conflicted > 0 {
            breakdown.push(format!("!{} conflicted", git.conflicted));
        }
        let header = if git.total_changes == 1 {
            "1 change".to_string()
        } else {
            format!("{} changes", git.total_changes)
        };
        if breakdown.is_empty() {
            parts.push(header);
        } else {
            parts.push(format!("{header} ({})", breakdown.join(", ")));
        }
    }

    if git.behind > 0 || git.ahead > 0 {
        let mut sync = Vec::new();
        if git.behind > 0 {
            sync.push(format!("↓{} to pull", git.behind));
        }
        if git.ahead > 0 {
            sync.push(format!("↑{} to push", git.ahead));
        }
        parts.push(sync.join(", "));
    } else if let Some(upstream) = &git.upstream {
        parts.push(format!("Up to date with {upstream}"));
    } else {
        parts.push("No upstream".to_string());
    }

    format!("{}. Click for details", parts.join(" · "))
}

#[cfg(test)]
mod git_tooltip_tests {
    use super::*;
    use crate::git::GitStatus;

    #[test]
    fn formats_dirty_and_sync_tooltip() {
        let git = GitStatus {
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            ahead: 1,
            behind: 2,
            staged: 3,
            modified: 2,
            untracked: 1,
            conflicted: 0,
            total_changes: 5,
            ..Default::default()
        };
        assert_eq!(
            git_status_tooltip(&git),
            "5 changes (+3 staged, ~2 modified, ?1 untracked) · ↓2 to pull, ↑1 to push. Click for details"
        );
    }

    #[test]
    fn formats_clean_tooltip() {
        let git = GitStatus {
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            ..Default::default()
        };
        assert_eq!(
            git_status_tooltip(&git),
            "Working tree clean · Up to date with origin/main. Click for details"
        );
    }
}
