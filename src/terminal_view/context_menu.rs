//! The terminal's right-click menu: copying the selection or the output of the command under the
//! mouse, pasting, and for a link, what can be done with it. A file opens in the editor or shows
//! in the file manager, a folder opens in a new tab, and any of them can be copied.

use ui::ContextMenu;

use super::*;

/// What an entry does.
#[derive(Clone, Debug, PartialEq)]
enum MenuOp {
    Open(links::FileLink),
    OpenUrl(String),
    Reveal(PathBuf),
    OpenFolderInNewTab(PathBuf),
    Copy(String),
    Cut,
    Paste,
    SelectAll,
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Entry(&'static str, MenuOp),
    Separator,
}

/// The file manager's name in "Show in …".
const SHOW_IN_FILE_MANAGER: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(windows) {
    "Show in File Explorer"
} else {
    "Show in File Manager"
};

/// The entries for a link to `target`. `is_dir` tells a folder from another path that isn't a plain file
/// (an app bundle is a folder too, but opening a tab in it is still fine).
fn link_items(target: &LinkTarget, is_dir: impl Fn(&Path) -> bool) -> Vec<Item> {
    let path_text = |path: &Path| path.display().to_string();
    match target {
        LinkTarget::Url(url) => vec![
            Item::Entry("Open Link", MenuOp::OpenUrl(url.clone())),
            Item::Separator,
            Item::Entry("Copy Link", MenuOp::Copy(url.clone())),
        ],
        LinkTarget::File(file) => {
            let mut items = vec![
                Item::Entry("Open", MenuOp::Open(file.clone())),
                Item::Entry(SHOW_IN_FILE_MANAGER, MenuOp::Reveal(file.path.clone())),
            ];
            if let Some(folder) = file.path.parent() {
                items.push(Item::Entry(
                    "Open Folder in New Tab",
                    MenuOp::OpenFolderInNewTab(folder.to_path_buf()),
                ));
            }
            items.push(Item::Separator);
            items.push(Item::Entry(
                "Copy Path",
                MenuOp::Copy(path_text(&file.path)),
            ));
            if let Some(line) = file.line {
                let position = match file.column {
                    Some(column) => format!("{}:{line}:{column}", path_text(&file.path)),
                    None => format!("{}:{line}", path_text(&file.path)),
                };
                items.push(Item::Entry("Copy Path and Line", MenuOp::Copy(position)));
            }
            items
        }
        LinkTarget::Reveal(path) => {
            let mut items = vec![Item::Entry(
                SHOW_IN_FILE_MANAGER,
                MenuOp::Reveal(path.clone()),
            )];
            if is_dir(path) {
                items.push(Item::Entry(
                    "Open in New Tab",
                    MenuOp::OpenFolderInNewTab(path.clone()),
                ));
            }
            items.push(Item::Separator);
            items.push(Item::Entry("Copy Path", MenuOp::Copy(path_text(path))));
            items
        }
    }
}

/// The entries for the terminal itself. `selected` is the selected text, `cut` whether it can be
/// cut (it's on the command line), and `output` what the command under the mouse printed.
fn terminal_items(selected: Option<String>, cut: bool, output: Option<String>) -> Vec<Item> {
    let mut items = Vec::new();
    if let Some(text) = selected {
        items.push(Item::Entry("Copy", MenuOp::Copy(text)));
        if cut {
            items.push(Item::Entry("Cut", MenuOp::Cut));
        }
    }
    if let Some(text) = output {
        items.push(Item::Entry("Copy Output", MenuOp::Copy(text)));
    }
    if !items.is_empty() {
        items.push(Item::Separator);
    }
    items.push(Item::Entry("Paste", MenuOp::Paste));
    items.push(Item::Entry("Select All", MenuOp::SelectAll));
    items
}

/// The open menu.
pub(super) struct OpenMenu {
    menu: Entity<ContextMenu>,
    position: Point<Pixels>,
    /// The block selected before the menu highlighted the one under the mouse.
    previous_block: Option<blocks::Anchor>,
    _dismissed: Subscription,
}

impl MenuOp {
    fn perform(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Open(file) => window.dispatch_action(
                Box::new(crate::workspace::OpenFile { file: file.clone() }),
                cx,
            ),
            Self::OpenUrl(url) => cx.open_url(url),
            Self::Reveal(path) => cx.reveal_path(path),
            Self::OpenFolderInNewTab(dir) => window.dispatch_action(
                Box::new(crate::workspace::OpenFolderInNewTab { dir: dir.clone() }),
                cx,
            ),
            Self::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text.clone())),
            Self::Cut => window.dispatch_action(Box::new(Cut), cx),
            Self::Paste => window.dispatch_action(Box::new(Paste), cx),
            Self::SelectAll => window.dispatch_action(Box::new(SelectAll), cx),
        }
    }
}

impl TerminalView {
    /// Opens the menu at `position`, with the keyboard on it, and highlights the command whose
    /// output it copies; closing it gives the keyboard back to the terminal.
    pub(super) fn deploy_context_menu(
        &mut self,
        link: Option<&LinkTarget>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_context_menu();
        let previous_block = self.selected_block;
        let output = {
            let term = self.terminal.read(cx).term.clone();
            let term = term.lock();
            self.grid_point(position, &term)
                .and_then(|point| blocks::command_at(&term, point.line))
                .and_then(|block| {
                    let text = blocks::output_text(&term, &block);
                    if text.is_empty() {
                        return None;
                    }
                    self.selected_block = Some(blocks::Anchor::new(block.input, &term));
                    Some(text)
                })
        };
        let mut items = link.map_or_else(Vec::new, |target| {
            let mut items = link_items(target, Path::is_dir);
            items.push(Item::Separator);
            items
        });
        // The texts are taken now: new output could clear the selection with the menu open.
        items.extend(terminal_items(
            self.selected_text(cx),
            self.active_line_selection(cx).is_some(),
            output,
        ));
        let focus = self.focus_handle.clone();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            menu = menu.context(focus.clone());
            for item in items {
                menu = match item {
                    Item::Entry(label, op) => {
                        let focus = focus.clone();
                        menu.entry(label, None, move |window, cx| {
                            // The terminal's actions are dispatched from its own focus.
                            focus.focus(window, cx);
                            op.perform(window, cx)
                        })
                    }
                    Item::Separator => menu.separator(),
                };
            }
            menu
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe_in(
            &menu,
            window,
            |this, menu, _: &gpui::DismissEvent, window, cx| {
                if menu.focus_handle(cx).contains_focused(window, cx) {
                    this.focus_handle.focus(window, cx);
                }
                this.close_context_menu();
                cx.notify();
            },
        );
        self.context_menu = Some(OpenMenu {
            menu,
            position,
            previous_block,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    fn close_context_menu(&mut self) {
        if let Some(open) = self.context_menu.take() {
            self.selected_block = open.previous_block;
        }
    }

    pub(super) fn render_context_menu(&self) -> Option<gpui::AnyElement> {
        let open = self.context_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(open.position)
                    .anchor(gpui::Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(open.menu.clone()),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: &[Item]) -> Vec<&'static str> {
        items
            .iter()
            .map(|item| match item {
                Item::Entry(label, _) => *label,
                Item::Separator => "---",
            })
            .collect()
    }

    fn op<'a>(items: &'a [Item], label: &str) -> &'a MenuOp {
        items
            .iter()
            .find_map(|item| match item {
                Item::Entry(l, op) if *l == label => Some(op),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn a_file_opens_shows_its_folder_and_copies_its_position() {
        let file = links::FileLink {
            path: PathBuf::from("/repo/src/main.rs"),
            line: Some(12),
            column: Some(5),
        };
        let items = link_items(&LinkTarget::File(file.clone()), |_| false);
        assert_eq!(
            labels(&items),
            [
                "Open",
                SHOW_IN_FILE_MANAGER,
                "Open Folder in New Tab",
                "---",
                "Copy Path",
                "Copy Path and Line"
            ]
        );
        assert_eq!(op(&items, "Open"), &MenuOp::Open(file));
        assert_eq!(
            op(&items, "Open Folder in New Tab"),
            &MenuOp::OpenFolderInNewTab(PathBuf::from("/repo/src"))
        );
        let main = PathBuf::from("/repo/src/main.rs").display().to_string();
        assert_eq!(
            op(&items, "Copy Path and Line"),
            &MenuOp::Copy(format!("{main}:12:5"))
        );
    }

    #[test]
    fn a_file_without_a_line_has_no_position_to_copy() {
        let file = links::FileLink {
            path: PathBuf::from("/repo/README.md"),
            line: None,
            column: None,
        };
        let items = link_items(&LinkTarget::File(file), |_| false);
        assert!(!labels(&items).contains(&"Copy Path and Line"));
    }

    #[test]
    fn a_folder_opens_in_a_new_tab_and_a_url_in_the_browser() {
        let folder = PathBuf::from("/repo/target");
        let items_for_folder = link_items(&LinkTarget::Reveal(folder.clone()), |_| true);
        assert_eq!(
            labels(&items_for_folder),
            [SHOW_IN_FILE_MANAGER, "Open in New Tab", "---", "Copy Path"]
        );
        assert_eq!(
            op(&items_for_folder, "Open in New Tab"),
            &MenuOp::OpenFolderInNewTab(folder.clone())
        );
        // Something that exists but isn't a folder (a socket, say): only shown and copied.
        let other = link_items(&LinkTarget::Reveal(folder), |_| false);
        assert_eq!(labels(&other), [SHOW_IN_FILE_MANAGER, "---", "Copy Path"]);
        let url = link_items(&LinkTarget::Url("https://a.dev/x".into()), |_| false);
        assert_eq!(labels(&url), ["Open Link", "---", "Copy Link"]);
        assert_eq!(
            op(&url, "Copy Link"),
            &MenuOp::Copy("https://a.dev/x".into())
        );
    }

    #[test]
    fn copies_the_selection_and_the_output_under_the_mouse() {
        let all = terminal_items(Some("sel".into()), true, Some("out".into()));
        assert_eq!(
            labels(&all),
            ["Copy", "Cut", "Copy Output", "---", "Paste", "Select All"]
        );
        assert_eq!(op(&all, "Copy"), &MenuOp::Copy("sel".into()));
        assert_eq!(op(&all, "Copy Output"), &MenuOp::Copy("out".into()));
        assert_eq!(
            labels(&terminal_items(None, false, None)),
            ["Paste", "Select All"]
        );
    }
}
