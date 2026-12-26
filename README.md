# Halo

**Halo** is a fast, flat, keyboard-first terminal multiplexer built on [Rune](https://github.com/anomalyco/rune), Anomaly's GPU-rendered Rust UI framework.

> Early version, used and tested on Windows 11. It compiles for Linux and macOS, but hasn't been tested there yet.

## What it does

- Real shells in real PTYs (`portable-pty`), parsed by a patched [`vt100`](vendor/vt100/HALO.md) and drawn with Rune's terminal grid (`rune::grid` / `GridRow`). Only rows whose contents changed are rebuilt; scrolled rows are moved.
- A binary tiling tree with balanced same-direction splits, directional focus, zoom, equalize, sibling promotion on close, pane restart, and draggable gutters.
- Layout presets (`Ctrl+B Space` cycles `tiled → even-horizontal → even-vertical → main-vertical → main-horizontal`), pane swap (`Ctrl+B {` / `}`), moving the active pane into workspace N (`Ctrl+B m` then `1–9`, creating a workspace when moving past the last one), keyboard divider resize (`Ctrl+B Ctrl+H/J/K/L`, 3 % steps) and break-out into a new workspace — all around the same panes with no restarts.
- Closing is safe: a closed pane or workspace keeps running for 30 seconds and `Ctrl+Shift+Z` brings it back in place. Halo asks before closing something in which a command is running (`confirm_close`).
- Panes can be parked (hidden, still running), floated above the layout, named, and found by name, folder or command (`Ctrl+B w`). Drag a pane's header to split, swap or move it to a tab. New panes open in the folder of the pane they came from.
- Workspaces that each keep their own tile tree and shells. Double-click a workspace's tab or press `Ctrl+B ,` to rename it.
- Workspace tabs across the titlebar or down the side (`tabs = "vertical"`, or `Ctrl+B Ctrl+T`). Side tabs show names, details (the running command or folder, the branch, and a small map of the layout in which a pane that needs you is colored) or every pane; drag their edge to change the width.
- Overview (`Ctrl+Shift+Space` or `Ctrl+B 0`): every workspace as a card with its layout in small, what runs in each pane and the last lines of each terminal as the overview opened. Arrows and `Enter`, a number or a click go to one; `Shift` with an arrow moves it, `Delete` closes it.
- Workspaces change places by dragging their tabs, across the top or down the side, or with `Ctrl+B <` and `Ctrl+B >`.
- Command palette (`Ctrl+Shift+P` or `Ctrl+B :`): a fuzzy-filtered action list with key hints; Up/Down select, Enter runs, Escape closes.
- Config file `halo.toml` (`$HALO_CONFIG`, else `%APPDATA%\halo\halo.toml` or `~/.config/halo/halo.toml`): shell, scrollback, font size and line height, density, bars, bell, leader chord, key presets, workspace names and `[keys]`. Applied as soon as it is saved, and written by the settings page (`Ctrl+,`). Missing file = defaults; bad lines are named in a message.
- Flat and square: OpenCode's dark Rune kit (`rune-theme-opencode`) in black, gray and white, or in the colors of one of seven other themes, with square corners, one-pixel borders and no shadows, gradients or glow. Buttons, tabs, dialogs, lists and the find bar are `rune-kit` components; the terminal's 16 ANSI colors come from the same theme.
- A window of its own: the app draws the titlebar and Windows draws the caption buttons in it, so snapping and dragging work as usual.
- Motion: panes glide to their new places when you split, close, zoom, swap or change layout, and the quake console drops from under the titlebar, on Rune's springs. Everything else is there at once: settings, the palette, menus, lists and the highlight under the mouse. Typing and terminal output never wait for an animation. `reduced_motion = true` (or `toggle-motion`) turns motion off, as does the system's own setting.
- Density: `density = "slim"` tightens headers, padding and the status bar. `show_command_bar = false` hides the workspace tabs and `show_status_rail = false` the status bar. The command palette switches each of them live (`toggle-density`, `toggle-command-bar`, `toggle-tabs`, `toggle-status-rail`).
- Programs keep running: closing the window leaves shells and what runs in them going in the background, and the next window shows them again with their screen and scrollback. See [Closing and coming back](#closing-and-coming-back).
- Sessions: with `persist_sessions = true` (default) Halo saves workspaces, layouts, pane names and folders a few seconds after they change and on quit, and opens them again at the next start. State lives in `$HALO_STATE` or the platform state dir (`%APPDATA%\halo\session`, `~/.local/state/halo/session`); a missing or corrupt file starts a fresh session.
- Mouse drag selection, double-click word, triple-click row, `Ctrl+Shift+C` / `Ctrl+C` copy, paste, scrollback.
- Safe paste: control characters are removed, and a paste that would run line by line (or is over 5,000 characters) asks first, with the text shown and the choice to paste it as one line.
- Long lines wrap again when a pane changes width, in step with ConPTY, so nothing is cut off. The palette can also open the whole scrollback in your editor.
- Find in terminal: a floating find bar with a focused Rune text field, case-insensitive search across the viewport and full scrollback, a wash over every match and a brighter one over the active match, `Enter` / `Shift+Enter` (or `F3`) to jump with scroll-to-match.
- Mouse reporting for TUIs: when an application enables a mouse mode (`vim`, `htop`, `tmux` inside Halo), drags, right clicks and the wheel are forwarded as xterm mouse reports (SGR / X10 / UTF-8) with mode-correct press/release/motion; the pane header says `mouse` and **`Shift`** bypasses capture for local selection or scrollback.
- Bell indicator: `BEL` or the visual bell shows a yellow square and `bell` in the pane header, and a mark on the tab of a workspace that isn't showing, until the pane is focused or typed into (no sound, no timers).
- Hyperlinks: hovering an `http(s)://` or `mailto:` URL — or an explicit OSC 8 hyperlink whose target isn't printed as text — washes it with an underline and a `Ctrl+Click to open …` hint; `Ctrl+Click` opens it in the system browser/mail handler.
- Shell integration without setup: Halo starts PowerShell, bash 5+, zsh and fish with a small script of its own, after your own startup files. The header follows `cd` and shows the running command, then its exit status if it failed or its duration if it was slow. A mark beside each prompt says whether the command worked, and `Alt+Up` / `Alt+Down` jump between prompts. `cmd` reports its folder and prompts only. Other shells that send OSC 7 and OSC 133 work too. `shell_integration = false` turns the scripts off.
- Commands as units: copy a command or its output, select the output, run it again, or fold long output to its first and last lines. Right-click a command, or use the palette. `fold_output = 200` folds long output by itself.
- Notifications: a program's message (OSC 9, 777 and 99), or a command of 10 seconds or more that finished out of sight, goes on a list that `Ctrl+Shift+I` opens and Enter follows. The titlebar shows how many wait. While Halo is in the background they also appear as desktop notifications; clicking one opens its pane. Progress (OSC 9;4) is a thin line under the pane's header.
- Files: `Ctrl+Shift+B` opens a tree that follows the terminal's folder, `Ctrl+Shift+O` opens a file by name, and `Ctrl+Click` on `src/app.rs:120` in output opens that line. The viewer is read only: syntax colors, formatted Markdown, find, live reload. Set `editor` to open files in your own editor instead.
- Git: the branch in every terminal's header, and a pane (`Ctrl+B g`) with changes, diffs, staging by file or hunk, commits and history. Your own `git` does the work, so hooks and signing apply. Nothing in the pane can discard changes.
- Programs (`Ctrl+B t`): what uses the processor and memory, as a list or a tree, all of it or only what this terminal started. `x` ends one after a yes.
- Board (`Ctrl+B b`): the project's `TODO.md` as columns of cards. Headings are columns, `- [ ]` lines are cards, and a change touches only that card's lines.
- Notes and Markdown files (`Ctrl+Shift+N`, or open a `.md`): a page with headings, tables, code, alerts, footnotes, Mermaid diagrams and checklists you can tick. Read and Edit switch in the pane's header. Edit is the same page: Markdown takes its look while you type, its signs only show around the cursor, and what you write is saved as you go.
- Markdown tidies itself: lists go on by themselves, `Tab` moves through a table and lines it up, and a note is put into one consistent style when you stop writing. `Alt+Shift+F` does it at any time. The words and their meaning never change.
- Mermaid files (`.mmd`, `.mermaid`): a diagram with a pane to itself, to zoom and drag, and its text with the drawing below while you write.
- Presets: save a workspace's panes, folders and commands under a name (`Ctrl+B Ctrl+S`) and open them again with `Ctrl+B q`, from the palette or with `halo preset web`. A preset can open by itself for each new workspace in its folder. See [Presets](#presets).
- Themes: Halo, OpenCode, Tokyo Night, Catppuccin, Lumon, Hackerman, Gruvbox and Nord, for the terminal and everything around it. Pick one in the settings or from the palette (`theme`); it changes at once.
- Prompt styles: ten looks for the prompt of your shell, from a short one to a side bar, a tag, a fade, colored blocks and arrows, with the folder, the git branch and whether the last command failed. No program to install. See [Prompts](#configuration).
- Directory explorer (`Ctrl+Shift+X`): files and folders in a pane, with places and drives, sizes and dates, a search through all subfolders, copy, move, rename, new and delete. Any folder in it can become a terminal or a workspace. See [Directory explorer](#directory-explorer).
- Output as a table (`Ctrl+Shift+L`): failed tests, compiler errors, `git status`, diffs, file lists, containers and JSON as rows that fold, filter and open their file. The terminal keeps the plain text.
- Coding agents: Claude Code, Codex and others run as they are. Halo shows which one works, waits for you or is done, goes to the next one waiting, starts one in a new git worktree, and types a selection into one. See [Agents](#agents).
- Command line: `halo split`, `halo run`, `halo wait` and more control the window from a shell inside it. See [Command line](#command-line).
- Focus events: applications that enable DECSET 1004 receive `CSI I` / `CSI O` when their pane or the Halo window gains or loses focus.
- Vector cell art: box drawing, block elements/shades, braille and powerline separators are drawn as pixel-perfect shapes instead of font glyphs (copy still yields the real characters).
- Kitty keyboard protocol: applications that push enhancement flags get disambiguated `CSI u` key encodings (`ctrl+c` → `CSI 99;5u`, `Esc` → `CSI 27u`), report-all-keys + associated text (`shift+a` → `CSI 97;2;65u`), alternate shifted keys, F13–F24 codes and `CSI ? flags u` query replies; main/alternate screens keep independent flag stacks and `kitty` in the pane header shows the active mode.
- IME composition: the terminal cursor anchors the input method; preedit text shows in a floating chip at the cursor, and committed text (CJK, dead keys, emoji picker) is written to the PTY as UTF-8. Apps can also set the clipboard via OSC 52.
- Quake console: `` Ctrl+` `` (or `Ctrl+Alt+backquote` from any app) drops a shell of its own over the window.

## Run

Requirements: Rust **1.99.1** (installed automatically via `rust-toolchain.toml`), Windows MSVC toolchain (or Linux/macOS), network access for the pinned Rune git dependency on first build.

```powershell
cargo run
```

First build compiles Rune from the pinned revision and takes a while; later builds are incremental.

Build files go to `target`. To keep them somewhere else, write `target-dir` under `[build]` in `.cargo/config.toml`; git ignores that file.

### Setup file for Windows

```powershell
pwsh scripts/installer.ps1
```

This makes `installer/halo-windows-x86_64-setup.exe` in the folder for build files, with Rune's own packaging (`rune bundle`). The first run also builds that tool. Opened, the file shows one window: the folder, an icon on the desktop if you want one, and Install. Halo goes to `%LOCALAPPDATA%\Programs\Halo`, for your account only and without asking for an administrator, and into the Start menu. A newer setup file updates it in place. It says so first when Halo is running, because closing it ends what runs in its terminals.

To remove Halo, use Installed apps in Windows' settings. Settings, session, presets and notes in `%APPDATA%\halo` stay.

| Option of the setup file | What it does |
|---|---|
| `--quiet` | Installs without a window, for scripts and package managers |
| `--root <folder>` | Installs there. The folder has to be empty or hold a Halo |
| `--desktop-shortcut` | Puts Halo on the desktop too |
| `--no-launch` | Doesn't open Halo after `--quiet` |

`halo --uninstall --quiet` removes it without a window. The file isn't signed yet, so Windows warns about an unknown publisher. The licenses of everything inside are in `licenses.txt` beside `halo.exe`.

### Headless scenes (no display server, deterministic)

```powershell
cargo run -- --list-scenes
cargo run -- --scene showcase --snap target/showcase.png --size 1440x900 --scale 2
```

Scenes feed ANSI bytes into the same `vt100::Parser` and row builder that live shells use. In headless mode `State::init` uses mock panes, so no shells are spawned.

> Scenes, scripts and snapshots need the `scenes` feature, which is on by default. Leave it out of a release:
>
> ```powershell
> cargo build --release --no-default-features
> ```

### Scripted interaction

```powershell
cargo run -- --scene showcase --script scripts/tiling-demo.json --snap target/tiling-demo.png
```

| Script | What it does |
|--------|--------------|
| `tiling-demo` | Splits, zooms, focuses, equalizes, opens and closes the keys window |
| `drag-demo` | Drags both dividers |
| `select-demo` | Drag-selects five rows and copies them (`copied 215 chars`) |
| `find-demo`, `find-close` | Finds `halo`, steps through the matches; closes the bar |
| `mouse-demo` (use `--scene mouse`) | Drags and wheels over an app that captures the mouse |
| `palette-demo` | Runs `layout` from the palette, cycles the preset, swaps panes |
| `side-tabs-demo` (use `--scene tabs-details`) | Widens the vertical tabs and goes to another workspace |
| `reorder-demo` (use `--scene tabs-details`) | Drags the first workspace's vertical tab to the third place |
| `workspace-demo` | Opens a workspace from the titlebar and renames it |
| `move-demo` | Moves a pane to another workspace |
| `quake-demo` | Opens the quake console |
| `chrome-demo` | Switches density and motion from the palette |
| `session-demo` (set `HALO_STATE`) | Splits panes and quits, writing a session file |

Add `--start 0.32 --frames 12 --every 2 --strip out.png` to see an animation frame by frame.

## Configuration

Live launches read `halo.toml` from `$HALO_CONFIG` if set, else `%APPDATA%\halo\halo.toml` (Windows) or `$XDG_CONFIG_HOME/halo/halo.toml` / `~/.config/halo/halo.toml`. Everything is optional; a missing file means defaults. Headless scenes and tests always use the built-in defaults.

```toml
shell = "pwsh"            # default shell (HALO_SHELL still wins)
scrollback = 4000         # lines kept per pane
font_size = 13.5          # terminal cell font size
line_height = 19.0        # terminal line height (px at scale 1)
bell = true               # mark an unseen bell
prompt = "own"            # own (the shell's) | short | line | two-lines | slashes | bar | tag | fade | blocks | arrows | frame
theme = "halo"            # halo | opencode | tokyo-night | catppuccin | lumon | hackerman | gruvbox | nord
density = "comfortable"   # comfortable (default) | slim
renderer = "processor"    # what draws the window: processor | graphics (the card), at the next start
show_command_bar = true   # workspace tabs
tabs = "horizontal"       # horizontal (in the titlebar) | vertical (down the side)
tabs_show = "details"     # what vertical tabs show: names | details | panes
tabs_width = 208          # width of vertical tabs, 120 to 480
show_status_rail = true   # status bar
reduced_motion = false    # no animation
paste_warning = true      # ask before a paste that would run line by line, or a large one
copy_on_select = false    # copy text as soon as it is selected
program_clipboard = "allow" # programs may set the clipboard: allow | ask | deny
cursor = "block"          # block | bar | underline, until a program picks its own
editor = ""               # opens files, e.g. "code -g {file}:{line}" (empty = system default)
tidy_files = false        # tidy up any Markdown file you wrote in, not only notes
confirm_close = true      # ask before closing something in which a command runs
shell_integration = true  # let shells report folders and commands
notify = true             # list messages and finished commands from panes out of sight
notify_after = 10         # seconds a command must run to be listed
desktop_notifications = true # also show them on the desktop while Halo is in the background
meters = false            # show processor load and memory use in the status bar
git_branch = true         # show the git branch in terminals' headers
control = true            # let shells inside Halo control it with `halo …`
fold_output = 0           # fold finished output longer than this many lines (0 = never)
persist_sessions = true   # reopen workspaces, layouts and folders at the next start
keep_running = true       # let shells go on in the background when the window closes
save_output = 0           # lines of each terminal's output to keep on disk (0 = none)
quake_hotkey = "ctrl+alt+backquote" # shows Halo with its quake console, from any program
quake_window = false      # the console gets a window of its own, over other programs
quake_autohide = true     # and hides when another window gets the keyboard
leader = "ctrl+b"         # leader chord
key_preset = "halo"       # halo | tmux | windows-terminal
workspace_names = ["core"]
agents = ["claude", "codex"] # commands that start coding agents

[keys]                    # keys -> action; these win over the preset and Halo's own
"alt+1" = "layout tiled"
"leader v" = "split-down" # after the leader
"ctrl+shift+k" = "none"   # not a Halo key any more: the terminal gets it
```

**Settings page.** `Ctrl+,` lists, by section, every setting but the two lists (`workspace_names`, `agents`) and `[keys]`. A change applies at once and is saved in `halo.toml` by rewriting that one line; your comments, order and spacing stay. Reset removes the line. The few settings that need a new pane or a restart say so.

**Themes.** `theme` picks the colors of the terminal, the interface, notes and diagrams together. Theme is the first section of the settings and Prompt the second; "Theme: …" and "Prompt: …" in the palette do the same. All but Halo and OpenCode take their colors from the themes of the same name in [Omarchy](https://github.com/basecamp/omarchy) (MIT). Terminal colors too dark to read on their background are made a little lighter, and Lumon and Hackerman get a red of their own for errors and deleting.

**Prompts.** `prompt` picks how a terminal asks for a command, in PowerShell, bash 5, zsh, fish and `cmd`. `own`, the default, leaves it to the shell, and to Oh My Posh or Starship if you use them. The other styles show the folder, the git branch (read from `.git`, without running git) and, once and in red, the exit status of a command that failed (`short` leaves out the branch, and a branch name over 32 characters is cut short). Their colors are the theme's. Open terminals change at their next prompt, and get their own prompt back with `own`; terminals started by an older Halo don't. `cmd` changes in new panes and shows no branch. The styles need `shell_integration`.

**Live reload.** Saving `halo.toml` in any editor applies it to the open panes. A line that can't be read is named in a message, and that setting keeps the value it had.

**Keys.** `F1` or `Ctrl+B ?` shows the keys in groups, those of the pane you are in first, with a search. "Change keys" there, or Keys in the settings, lists every action with its keys. `Enter` records new ones, `Delete` leaves the action without keys, `Ctrl+Delete` goes back to the preset. Keys that already do something else are given away only after you confirm.

**Presets.** `key_preset` adds tmux's or Windows Terminal's keys in front of Halo's own. The leader stays a setting of its own. With tmux's keys, `Ctrl+B d` closes the window and leaves everything running.

Action names for `[keys]` are the palette entries (`split-right`, `zoom`, `cycle-layout`, `layout main-vertical`, `workspace 2`, `move-to-workspace 2`, `find`, `copy`, `paste`, `reopen-closed`, `park-pane`, `float-pane`, `copy-output`, `fold-output`, `needs-you`, `next-agent`, `start-agent`, `send-to-agent`, `settings`, `keys`, `settings-file`, …). Settings of the old look (`[theme]`, `splash`, `corner`, `scanlines`, `cycle-theme`, …) are ignored, with one message naming them.

## Keys

These are Halo's own. Help (`F1`) shows the ones in force.

| Action | Direct | Leader (`Ctrl+B`, then…) |
|--------|--------|--------------------------|
| Split right | `Ctrl+Shift+D` | `\|`, `%`, `v`, `\` |
| Split down | `Ctrl+Shift+E` | `-`, `"`, `s` |
| Close pane | `Ctrl+Shift+W` | `x` |
| Reopen what was closed | `Ctrl+Shift+Z` | `u` |
| Park pane (still running) | — | `a` |
| Float pane, or put it back | — | `i` |
| Go to a pane, parked ones too | — | `w` |
| Rename pane | — | `.` |
| Restart pane | — | `r` |
| Zoom | `Ctrl+Shift+Enter` | `z` |
| Focus | `Ctrl+Shift+Arrows` | `h/j/k/l` or arrows |
| Next pane | — | `o` or `Tab` |
| Equalize | — | `=` |
| Cycle layout preset | — | `Space` |
| Swap pane backward / forward | — | `{` / `}` |
| Move active pane to workspace N | — | `m`, then `1`–`9` |
| Move divider (3 %) | — | `Ctrl+H/J/K/L` |
| Command palette | `Ctrl+Shift+P` | `:` |
| Rename workspace | — | `,` |
| Open a workspace preset | — | `q` |
| Save the workspace as a preset | — | `Ctrl+S` |
| New workspace | `Ctrl+Shift+T` | `c` |
| All workspaces at once | `Ctrl+Shift+Space` | `0` |
| Move workspace back / forward | — | `<` / `>` |
| Workspace tabs across or down the side | — | `Ctrl+T` |
| Next / previous workspace | `Ctrl+Shift+PageDown/PageUp` | `n` / `p` |
| Select workspace 1–9 | — | `1`–`9` |
| Paste | `Ctrl+Shift+V` | — |
| Copy selection | `Ctrl+Shift+C` (or `Ctrl+C` with selection) | — |
| Clear screen and scrollback | `Ctrl+Shift+K` | — |
| Larger / smaller / normal text | `Ctrl+Shift+=` / `Ctrl+Shift+-` / `Ctrl+Shift+0` ¹ | — |
| Find in terminal | `Ctrl+Shift+F` | `f` |
| Find next / previous | `Enter` / `Shift+Enter` or `F3` / `Shift+F3` (bar open) | — |
| Close find bar | `Escape` or `Ctrl+Shift+F` | — |
| Scrollback | `Shift+PageUp/PageDown/Home/End` | — |
| Jump to previous / next prompt | `Alt+Up` / `Alt+Down` ² | — |
| Copy a command's output | — | `y` |
| Fold a command's output, or show it | — | `e` |
| Menu for a pane or command | Right-click | — |
| What needs you | `Ctrl+Shift+I` | — |
| Next agent that waits for you | `Ctrl+Shift+A` | — |
| Start an agent | — | `Enter` |
| Send the selection to an agent | `Ctrl+Shift+S` | — |
| Files pane: open, go to it, close it | `Ctrl+Shift+B` | — |
| Directory explorer: open, go to it, close it | `Ctrl+Shift+X` | `d` |
| Git pane: open, go to it, close it | — | `g` |
| Programs pane | — | `t` |
| Board pane | — | `b` |
| Note pane | `Ctrl+Shift+N` | — |
| Last command's output as a table | `Ctrl+Shift+L` | — |
| Open a file by name (`name:120` for a line) | `Ctrl+Shift+O` | — |
| Tidy up Markdown (in a note) | `Alt+Shift+F` | — |
| Quake console | `` Ctrl+` `` | — |
| Settings | `Ctrl+,` | — |
| Help | `F1` | `?` |
| Quit | `Ctrl+Shift+Q` | — |
| Send the leader key itself to the terminal | — | the leader again |

¹ Where `Shift+0` writes `=`, as on German keyboards, that makes the text larger; set `font-reset` to other keys in `[keys]`.
² A program that has the whole screen, such as an editor, gets these keys itself. With Windows Terminal's keys they move between panes; `previous-prompt` and `next-prompt` can have keys of their own.

Click a pane to focus it; drag across terminal text to select (double-click = word, triple-click = row); drag a gutter to resize tiles; drag a header to move a pane; click a fold to open it; scroll the wheel over a pane to read scrollback (any key returns to live output). While the find bar, command palette or rename card is open, typing goes to its text field and the terminal receives no keys; `Escape` closes it. When a pane's application captures the mouse (`mouse` in its header), drags, right clicks and the wheel go to the application — hold `Shift` while dragging or scrolling to select text or read scrollback locally. Hovering an `http(s)://` or `mailto:` URL — or an OSC 8 link — underlines it and shows where it leads in the status bar; `Ctrl+Click` opens it. The same works for paths to files that exist.

### Files and viewer

These panes have the keys to themselves while they are active; the status bar lists them. `Escape` goes back to the terminal.

| Files | | Viewer | |
|---|---|---|---|
| `Enter` | open folder or file | `/`, `n`, `N` | find, next, previous |
| `Space` | show the file, stay here | `120g`, `g`, `G` | go to line 120, start, end |
| `/` | filter the whole project | `m` | Markdown as a page, or its source |
| `i` | type the path at the prompt | `e` | open in the editor |
| `Ctrl+Enter`, `e` | open in the editor | arrows, `Space`, wheel | scroll |
| `Backspace`, `p` | parent folder, pin or follow | `q` | close |

### Git pane

It follows the terminal's folder and reads again when files change.

| | | | |
|---|---|---|---|
| `Enter`, `Space` | show a file's diff or a commit | `c` | write the message, then `Ctrl+Enter` |
| `s` / `u` | stage / unstage a file, a section, or the hunk you are in | `o`, `e` | open that line in the viewer or editor |
| `Tab` | next file, hunk or commit | `y` | copy the commit's id |

A repository can name programs of its own that even `git status` starts, or lead git to another computer. So Halo reads a repository's settings as text first, and makes sure that git would use the same ones. If they hold anything that isn't known to be harmless, lead to another computer, or came out of a downloaded archive, the header shows only the branch, and the pane asks before git looks at that repository. The pane also says before a commit that it runs the repository's hooks; staging runs none. Nothing in a repository inside the repository is run.

A terminal's header marks a branch with changes in files that git knows. New files show in the pane: to find them, git has to look into every folder.

### Programs, board and note

- **Programs:** `c` / `m` / `n` sort, `t` tree, `p` only this terminal's, `/` filter, `x` or `Delete` end. Read every two seconds while the pane is on screen, and not at all otherwise.
- **Board:** arrows select, `Shift`+arrows or dragging move a card, `Space` ticks, `a` adds, `Enter` changes, `x` removes, `u` undoes. A project without a `TODO.md` gets one with its first card. If somebody else changed the file in the meantime, Halo reads it again and doesn't write over it; a card you were writing is then kept in a second file beside it.
- **Note:** kept in `notes` beside the session file. If another program changed the same note, yours goes into a second file beside it, or into `kept` beside the session file if it can't be written there. An empty note opens for writing, any other for reading.

Notes and Markdown files have the same keys:

| Reading | | Writing | |
|---|---|---|---|
| `Tab`, `Shift+Tab` | next, previous box | `Escape` | read again |
| `Space`, or a click | tick the box | `Ctrl+Z`, `Ctrl+Y` | undo, redo |
| `/`, `n`, `N` | find, next, previous | `Alt+B`, `Alt+I`, `Alt+S` | bold, italic, struck out |
| `e`, `i`, `Enter` | write | `Ctrl+E`, `Ctrl+K` | code, link |
| `d`, or a click | a diagram in the whole pane | `Ctrl+1` … `Ctrl+6` | heading, or none again |
| arrows, `PgUp`, `PgDn`, `g`, `G` | scroll | `Ctrl+L` | a task, or none again |
| | | `Tab`, `Shift+Tab` | deeper, less deep; next, previous table cell |
| | | `Ctrl+Click` | open a link |

`Ctrl+B` and `Ctrl+I` work as well. `Ctrl+B` is also Halo's leader, so there it has to be pressed twice. `*`, `_`, `` ` ``, `~`, `[` or `(` typed over a selection goes around it, and an address pasted over one makes it a link. In files over 64 KB the signs stay in sight and diagrams stay text, so typing keeps up; over 256 KB everything is plain text.

A diagram in the whole pane: `+`, `-` and `0` zoom, arrows or dragging move it, `d` or `Tab` shows the next one, `Escape` goes back.

A code block marked `mermaid` is drawn as a diagram. One that can't be drawn is shown as text, with the reason and the line.

### Directory explorer

`Ctrl+Shift+X` opens it in the terminal's folder. A right-click has everything below as a menu.

| | | | |
|---|---|---|---|
| `Enter`, double-click | open the folder or file | `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | copy, cut, paste files |
| `Backspace` | parent folder | `n` / `N` | new folder, new file |
| `[` / `]` | back, forward | `r`, `F2` | rename |
| `g`, `Ctrl+L` | go to a path | `Delete` | to the recycle bin, after a yes |
| `/`, `Ctrl+F` | search | `y` | copy the path |
| `.` | hidden files | `t` | terminal there, in this block |
| `Space` | show the file, stay here | `T` / `w` | terminal in a new block, new workspace there |
| `Shift`, `Ctrl`, `Ctrl+A` | select several | `o` / `e` | open in its default app, show in Windows Explorer |

**Search.** Click the search field or press `/` and type. What is in this folder comes first, then what is in the folders below, as it is found. The first match is selected, so `Enter` opens it; the arrows choose another, `Ctrl+Enter` goes to its folder, `Tab` goes to the list and `Esc` ends the search. Several words must all fit (`settings ui`), `ui/page` looks for a piece of a path, and `*.rs` for a whole name. Hidden files are found while they are shown (`.`), and links aren't followed. It stops at 1,000 matches.

`t` puts the terminal where the explorer was; `Ctrl+Shift+X` opens another explorer.

Files dropped on it from another window are copied in. Nothing is ever replaced: a copy gets a new name (`notes (2).txt`), and a move or rename onto a name that is taken stops. Copied files go between Halo's own browsers; to other programs the paths go as text.

## Presets

`Ctrl+B Ctrl+S` saves the workspace you are in: its panes, their sizes, their folders, and the command that is running in each terminal. The dialog lets you add or change commands first. `Ctrl+B q` lists the presets: `Enter` opens one, `Ctrl+Enter` changes it, `Delete` removes it.

With **New workspaces in this folder open it** on, a new workspace in that folder starts from the preset, and so does Halo itself when it starts there with nothing to restore. Its commands run without being asked, so switch it on only for commands you want every time.

```powershell
halo preset                        # list them
halo preset web                    # open one; --cwd DIR opens it in another folder
halo preset --save web --auto      # save this workspace; --force replaces one
```

Each preset is a small text file in `presets` beside the session file:

```toml
name = "web"
folder = "C:/code/web"
auto = true
layout = "1 60% | (2 / 3)"

[1]
run = "npm run dev"

[3]
show = "git"
```

### Output as a table

`Ctrl+Shift+L` shows the last command's output, or the one you scrolled to. It's in the right-click menu too. It needs shell integration.

It reads `cargo`, `tsc`, ESLint and gcc-style errors, `git status` / `log` / `diff` / `show`, `ls -l`, `Get-ChildItem`, `docker`, `podman` and `kubectl` lists, and JSON from any command. For other output, pipelines or anything it isn't sure of, Halo says there is no table. `Enter` opens the file at its line, `Space` folds, `/` filters, `r` shows the text as printed, `y` copies the row and `c` all of the text.

## Closing and coming back

A small process without a window, the host (`halo --host`), owns the shells. The window only shows them.

- **Closing the window or `Ctrl+Shift+Q`** leaves everything running. Halo doesn't ask, because nothing is lost.
- **Quit and stop everything**, in the palette, ends the shells too. It asks first when a command is running.
- **Closing a pane** ends its shell after the usual 30 seconds, or at once when Halo quits.
- `halo host` lists what runs, from any terminal. `halo host stop` ends it.
- The host starts with the first shell and ends a few seconds after the last one. It keeps the last 2,000 lines of each terminal, so a longer scrollback is shorter after coming back.
- If the window crashes, the shells go on. If the host crashes or the computer restarts, the shells are gone, and the panes come back with new ones in the same folders.
- One window at a time can show a shell. A second one gets shells of its own.
- While the host runs, Windows can't replace `halo.exe`. Run `halo host stop` before an update. A window that meets the host of another version offers to stop it.

`keep_running = false` ends shells with the window. It needs `persist_sessions = true`, which is what remembers where they belong.

`save_output = 1000` also writes the last 1,000 lines of each terminal to disk, for when the shells themselves are gone. They return above a new shell, over a line that says `restored`. It is off because output can hold passwords and keys. The files are in `session.output` beside the session file, are plain text, and are deleted when you set it back to 0.

## Agents

Coding agents run in a pane like any other program, with their own interface. Halo adds what helps with several at once. It never presses Enter in an agent or answers it for you.

- **State:** the pane's header says `working`, `waiting` or `done`, and the workspace's tab has a mark. `Ctrl+Shift+A` goes to the agent that has waited longest, then to the next.
- **Start:** `Ctrl+B Enter` lists the commands in `agents`. `Enter` starts one beside the active pane, in the same folder. `Ctrl+Enter` first shows the branch and folder of a new git worktree (`app-claude-1` beside `app`), and makes it once you agree, so two agents don't change the same files. Halo doesn't remove worktrees: `git worktree remove` does.
- **Send:** `Ctrl+Shift+S` types the selected text into an agent as a quoted block. From the viewer, the file and lines are named.

Halo doesn't read an agent's screen. Without any setup, a notification or bell from an agent counts as `waiting` until you type in its pane, and terminal progress (OSC 9;4) as `working`. Hooks say more. Add these lines to `~/.claude/settings.json` for Claude Code, or `~/.codex/hooks.json` for Codex, which asks you to trust them first. `halo agent hooks` prints them too; Halo changes neither file itself.

```json
{
  "hooks": {
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "halo agent working" }] }],
    "PermissionRequest": [{ "hooks": [{ "type": "command", "command": "halo agent waiting" }] }],
    "PostToolUse": [{ "hooks": [{ "type": "command", "command": "halo agent working" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "halo agent done" }] }],
    "SessionEnd": [{ "hooks": [{ "type": "command", "command": "halo agent clear" }] }]
  }
}
```

`halo agent working|waiting|done|clear [TEXT]` works from any agent, script or plugin in a pane. In a terminal other than Halo it does nothing, but it has to be found: put Halo's folder on your `PATH` if you use the agent elsewhere too. It needs `control = true`.

## Command line

Shells inside Halo can control it. `halo` is on their `PATH`, and `halo help` lists everything.

```powershell
$pane = halo split --down            # prints the new pane's number
halo run $pane --wait cargo test     # prints the output, ends with cargo's exit status
halo wait $pane --until idle=2000 --timeout 60
halo capture $pane --lines 20
halo send $pane --key ctrl+c
halo open src/app.rs:120             # in the viewer; a folder opens the files pane
halo ls --json
halo events                          # one line per event until stopped
```

Without a pane number, a command is about the pane it runs in (`run` always needs one). `--wait` and `--until prompt` need a shell that reports its commands, which `cmd` doesn't. Exit codes: 0 done, 1 failed, 2 wrong usage, 3 no window, 124 timed out; `run --wait` gives the command's own.

> **Any program in a pane can read the other panes and type into them**, as in tmux. Halo listens on a local pipe with a random name that only your own user can open, and wants a token that only its own shells are given. Shells pass both on to the programs they start. `control = false` turns it off.

## Security

What a program prints, and what a folder or repository holds, is treated as somebody else's:

- **Printed text is never run.** "Run again" and presets take a command only from a shell that Halo set up itself; it signs its reports with a key that programs don't get. (`cmd` can't keep a key from them, so what it reports isn't trusted that far.) A command from anywhere else is typed without Enter, and refused if it has several lines or characters that can't be seen. A paste that would run line by line asks first.
- **Nothing is opened by itself.** A file that could be a program asks, with its real name and type. Links show the address they really lead to.
- **Other computers are only asked when you go there.** Looking at a `\\server` folder gives that computer your name and a chance at your password, so Halo doesn't follow links, printed folders or repository settings that lead to one. One gap is left: when you open the git or files pane on a folder that someone prepared, git itself follows a `.git` file further inside it.
- **Git** starts nothing that a repository names until you agree. See [Git pane](#git-pane).
- **The window and the background host** check each other with a random secret, over pipes that only your user can open. `%APPDATA%\halo` is made private to you, Windows and administrators.
- **No network.** Halo has no updater, no telemetry and no listener. It loads libraries from Windows' own folder only.
- **The clipboard:** a program can put text there and never read it (`program_clipboard = "ask"` or `"deny"` for less). Several lines that a program put there ask before they are pasted, unless the shell is waiting at its prompt.
- **What prints nonsense can't stop Halo:** the parser, the panes and the settings are tested with millions of random inputs (`src/hostile.rs`), and whatever arrives, the window waited less than a tenth of a second for its turn. Halo's own release code has no `unwrap`, `expect` or `panic!`, and no `unsafe` (`[lints]` in `Cargo.toml`); the system calls it needs are in three small crates in `vendor/`.

What it can't do: keep out a program that already runs as you. Such a program can read your files and type into your windows with or without Halo. Don't run Halo as administrator: every pane would be too, and any of your ordinary programs can change what it starts, by Halo's settings or your shell's own profile. Keep `halo.exe` in a folder that only you can change.

## Project layout

```text
src/
  main.rs        App wiring (Rune AppSpec, key capture)
  app.rs         State, workspaces, actions, key dispatch, poll, scenes, demo content
  cli.rs         `halo ls`, `halo run`, …: reads the command line and prints the answers
  control.rs     The pipe those go through: token, requests, waiting
  pipe.rs, secret.rs  Pipes that only the user can open, and the random secrets both ends prove
  plain.rs       Characters that can't be seen, and how they are shown
  hostile.rs     Random and hostile input for everything that reads some
  block/         Panes that aren't terminals: files tree, directory explorer, viewer, git, programs, board, notes and Markdown pages, output table, Markdown layout, paths in output
  host.rs, host/ The background host that owns the shells, and the window's end of it
  setup.rs       Installing and removing on Windows, around Rune's part; ui/setup.rs draws its window
  notify.rs      Desktop notifications, from a thread of their own
  config.rs      halo.toml subset parser + typed Config
  config/        List of settings, one-line editor, file watcher and writer
  keymap.rs      Every key: Halo's own, presets, your `[keys]`
  app/           Parts of State: agents, workspace order and overview, presets, directory explorer, saving and coming back, panes, picker, commands, alerts, control, confirmations, screen actions
  preset.rs      Workspace presets: their text format and files
  session.rs     Session text format (workspaces, tile shapes, cwds) + save/load
  palette.rs     Action enum + fuzzy palette filter
  tiling.rs      Pure binary tile tree, presets, swap, resize + invariant tests
  prompt.rs      Prompt styles, as the settings draw them and as shells take them
  theme.rs       OpenCode's kit flattened, terminal palette, sizes; theme/looks.rs has the colors of each theme
  terminal/      PTY/VT backend, input + mouse encoders, row builder, cell metrics, find + link scanners, OSC 7/8/52/133 handling, shell integration, vector cell art, kitty keyboard state
  ui/            Titlebar, side tabs, overview, icons, tiled stage, terminal view, find bar, palette, quake console; footer.rs has the status bar and the panel after the leader, keys.rs the key boxes, help.rs the keys window, rows.rs the rows of Files and Explorer, rules.rs tests the design rules
vendor/vt100/    vt100 0.18.1 with row revisions, re-wrapping and folding
vendor/cpu-times/  one call that reads how busy the processor is
vendor/ctrl-c/   one call that makes Ctrl+C work in the shells, whatever started Halo
vendor/guard/    system calls for safety: where libraries come from, private folders, random numbers
scripts/         Headless interaction scripts; installer.ps1 makes the setup file
assets/fonts/    JetBrains Mono (Regular / Medium / Bold)
```

## Rune pin

Rune is pre-release. Halo pins:

```toml
rune = { git = "https://github.com/anomalyco/rune", rev = "cec2f024448bc051d3fe465abf74c34415e73b62" }
```

Do not float this to `dev`. To move to a newer revision:

1. Take over the Rust version from Rune's `rust-toolchain.toml`.
2. Change `rev` everywhere in `Cargo.toml`, then run `cargo update -p rune` and `cargo check`.
3. Run the tests, look at the headless scenes and open Halo once.
4. Commit `Cargo.toml` and `Cargo.lock` together.

## Environment variables

- `HALO_SHELL` — override the shell program (wins over `shell` in config; default: `pwsh.exe`, then `powershell.exe`, then `%COMSPEC%` on Windows; `$SHELL` on Unix).
- `HALO_CONFIG` — path to the config file (default: `%APPDATA%\halo\halo.toml` on Windows, `$XDG_CONFIG_HOME/halo/halo.toml` or `~/.config/halo/halo.toml` elsewhere).
- `HALO_STATE` — path to the session state file (default: `%APPDATA%\halo\session` on Windows, `$XDG_STATE_HOME/halo/session` or `~/.local/state/halo/session` elsewhere). Headless scripts only persist when this is set.

- `HALO_PANE`, `HALO_PIPE`, `HALO_TOKEN` — set by Halo in its shells for the command line.

For desktop notifications Windows wants a name to show: Halo writes it to `HKCU\Software\Classes\AppUserModelId\Halo.Terminal`.

On Windows, Halo uses the system's own console host. A `conpty.dll` that another terminal put on `PATH` isn't loaded.

## Verification

```powershell
cargo test
cargo build
```

The tests cover the tile tree, layout presets, session files, config parsing, key and mouse encoding, the kitty protocol, OSC handling, the background host, find, links, selection, cell art and a live PTY round trip. The row cache is checked against a fresh build over 4,000 random edits, and coming back to a terminal over 300 random screens. `HALO_HOSTILE=45 cargo test hostile` goes on with random input for 45 seconds in each of a dozen tests. `cargo clippy --bin halo --tests -- -D warnings` is clean.

Benchmark for the terminal's update path:

```powershell
cargo test --release --no-default-features bench_ -- --ignored --nocapture --test-threads=1
```

Measured on 2026-12-22 on Windows 11 with an RTX 2070, release builds. "Before" is Halo as it was before the redesign.

Work for one update of a full terminal, median of `bench_sync_scenarios`:

| What changed | Before | Now | Times faster |
|---|---|---|---|
| Nothing visible | 273.9 µs | 0.9 µs | 300 |
| The cursor moved | 340.1 µs | 1.3 µs | 260 |
| One character typed | 1,054.5 µs | 8.0 µs | 130 |
| One line scrolled | 2,411.6 µs | 5.9 µs | 410 |
| Five lines scrolled | 2,172.4 µs | 29.4 µs | 74 |
| Everything repainted | 2,091.2 µs | 250.4 µs | 8 |

The whole program in a real window:

| | Before | Now, with every feature |
|---|---|---|
| Idle memory (working set) | 129 to 130 MB | 51 to 61 MB, of which 15 to 23 MB is its own, and 13 to 18 MB for the background host |
| Processor time while idle | | none measurable in 20 s, no wake-ups in 15 s |
| Processor time to start a window, with `meters` on | | 150 to 170 ms (590 to 660 ms until 2026-12-23) |
| Processor time for a mouse move over a terminal | | 0.6 ms (1.7 to 1.9 ms until 2026-12-23) |
| Processor time for 60,000 colored lines | 9.1 s | 1.2 to 1.5 s, and 1.4 to 1.8 s in the host |
| Program file | 45.1 MB | 45.9 MB (34.7 MB until 2026-12-23; the rest lets Halo survive a crash in the coloring of a file) |

So updates of the terminal are far more than 50 times faster in everyday use, except for full repaints. Memory is not: it fell to less than half, because the processor draws the window and no graphics driver has to be loaded. All that Halo and Rune keep on the heap is 2.3 MB. `renderer = "graphics"` takes about 120 MB; it scrolls with less work and is the better choice for 4K windows. The host's figures are from the build before this change.

## License

[MIT](LICENSE). Two parts come from others, under their own terms: the font [JetBrains Mono](assets/fonts/OFL.txt) (OFL 1.1) and the terminal parser [vt100](vendor/vt100/LICENSE) (MIT), changed for Halo as [HALO.md](vendor/vt100/HALO.md) lists.
