# Moth Design Direction

Moth is a native desktop terminal for developers built on Zed's GPUI, named after the moth taped into the Harvard Mark II logbook in 1947. The interface works as a quiet, dense instrument: the terminal grid owns the window, and surrounding chrome stays low-contrast until a command fails, a production SSH host connects, or the user opens an overlay.

Dial: ENERGY 1 / RHYTHM 1 / MOTION 1

## Dials

Moth runs at ENERGY 1 (calm), RHYTHM 1 (uniform), and MOTION 1 (hover and focus states only). The running shell and command output stay the sole focal point of every tab while neutral graphite surfaces hold the chrome. The tab bar (`40px`), terminal pane, and status bar (`28px`) keep predictable, compact proportions across tabs, splits, and popovers so muscle memory holds across sessions. State changes happen immediately on hover, focus, selection, or click with no decorative animations or pulsing loops.

## Palette and Themes

Moth ships two full themes in `assets/themes/`: Graphite (dark default) and Graphite Light. Long terminal sessions sit under bright syntax-highlighted text and ANSI color codes, so a dark neutral ground (`#0C0D10`) cuts glare while keeping ANSI colors readable (R-21). Anyone working in bright light can switch to Graphite Light from the theme picker (`Change Theme…`), and every foreground/background token pair meets WCAG AA (>= 4.5:1) in both modes (R-25, R-34).

Three neutral luminance steps separate hierarchy without heavy borders: `background` for the terminal canvas, `chrome` for the tab bar and status bar, and `surface` for elevated popovers, modals, and agent panels (R-29). Blue (`#82AAFF` dark, `#2756C4` light) serves as the single deliberate accent for active keyboard focus, primary selection, cursor highlight, and commits ready to push.

Green (`status.success`), amber (`status.warning`), and red (`status.error`) mark live system state only: process exit results, git staged/modified/conflicted/pull states, paste protection, and production host warnings. Cyan (`terminal.ansi.cyan`) marks untracked files and file paths, and purple (`syntax.subcommand`) marks git branches and subcommands. When connected to a production SSH host, Moth tints a `30px` strip below the tabs and frames the terminal canvas with a muted host-color border so dangerous targets stand out without obscuring output.

## Typography

UI labels use Geist (`13px`) because its compact neo-grotesk proportions stay crisp in dense status rows, tabs, and picker entries at `11px` to `13px` (R-06). Terminal output and inline code use Geist Mono (`13.5px`, `22px` line height), whose paired metrics align monospace badges, commit hashes, file paths, counts, dimensions, and keycaps with surrounding UI copy while leaving vertical room to scan command output. Moth never uses large monospace headings as decoration.

## Shape, Elevation, and Surfaces

Three radii in `src/tokens.rs` encode containment hierarchy (R-11): `4px` (`RADIUS_KBD`) for keycaps and status badges, `6px` (`RADIUS_ROW`) for interactive rows, and `12px` (`RADIUS_POPUP`) for floating overlays and popovers. Moth does not apply pill shapes uniformly across controls.

Flat chrome surfaces (`chrome`, `background`, tabs, and status bar) carry no shadow; `shadow_lg` appears only on floating overlays (command palette, confirm dialog, find bar, ask-agent panel, and git status popover) to separate them from live terminal text underneath (R-12). Overlays use solid `surface` fills with no glassmorphism blur or decorative glow so terminal text below never bleeds through.

## Motif, Badges, and Icons

Small monospace keycaps (`Kbd`) and fixed `18×18` single-letter tinted badges (`KindBadge` for completions and status letters `A`/`M`/`D`/`R`/`?`/`U` in git status) form Moth's recurring logbook-index motif across overlays. Badges exist only for real runtime state: the `AI` provenance tag on model output, host environment chips, git change and sync counts, and file status letters (R-09). Status dots report live command state (running, succeeded, failed) or SSH host identity color with no glow or endless pulse.

Bundled Zed UI vector icons map one-to-one to concrete actions (R-04): `GitBranch` for branches, `Diff` for git status, `Chat` for ask-agent, `ToolHammer` for fixing failed commands, `ToolTerminal` for agent mode, `Eye` for theme appearance, and `Server` for SSH hosts. Moth does not use generic `Sparkle` glyphs.
