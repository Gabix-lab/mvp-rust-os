//! A small Windows-like desktop: gradient wallpaper, two draggable windows,
//! a start menu and a taskbar. Rendering is done directly into the framebuffer.
//!
//! The editor and the browser live in child modules next to this file
//! (`desktop/editor.rs`, `desktop/browser_logic.rs`, `desktop/browser_view.rs`);
//! they are `impl Desktop` blocks so they can use the same private state.
//!
//! The cursor is handled with a classic save-under buffer: before the pointer
//! is painted the covered pixels are copied out, and the next cursor move
//! restores them first. Full desktop redraws ignore the old cursor entirely,
//! so no streaking can occur.

use bootloader_api::info::{FrameBufferInfo, PixelFormat};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use alloc::vec;

use crate::browser;
use crate::input::MouseState;
use crate::keyboard;
use crate::net;
use crate::font::{font_rows, latin2_for};
use crate::util::{
    chmod_mode, clip_text, contains_ignore_ascii_case, glob_match, image_fit, ip_str,
    is_text_path, lerp, rounded_corner_inset, top_corner_inset, trim_bytes, truncate_text,
    u32_to_str, url_encode,
};
#[path = "desktop/editor.rs"]
mod editor;
#[path = "desktop/browser_logic.rs"]
mod browser_logic;
#[path = "desktop/browser_view.rs"]
mod browser_view;
#[path = "desktop/scroll.rs"]
mod scroll;

use crate::pkg;
use crate::vfs;

const TASKBAR_H: usize = 40;
const TITLEBAR_H: usize = 30;
const WINDOW_COUNT: usize = 7;

const WIN_WELCOME: usize = 0;
const WIN_COUNTER: usize = 1;
const WIN_TERMINAL: usize = 2;
const WIN_BROWSER: usize = 3;
const WIN_NOTES: usize = 4;
const WIN_PACKAGES: usize = 5;
const WIN_FM: usize = 6;

const MENU_W: usize = 400;
const MENU_H: usize = 430;
const MENU_PROGRAM_H: usize = 34;
const MENU_LINK_H: usize = 26;
const MENU_LINK_COUNT: usize = 3;
const TASKBAR_BTN_W: usize = 150;
const TASKBAR_BTN_H: usize = 30;
const TASKBAR_BTN_GAP: usize = 4;
const TASKBAR_BTN_START: isize = 62;
const MIN_VISIBLE: isize = 48;

const TITLE_BTN_W: usize = 30;
const TITLE_BTN_H: usize = 22;
const TITLE_BTN_GAP: usize = 2;
const WINDOW_RADIUS: usize = 8;
const RESIZE_GRIP: isize = 5;
const MIN_WINDOW_W: usize = 260;
const MIN_WINDOW_H: usize = 160;
const SNAP_EDGE: usize = 6;
const ORB_W: usize = 44;
const CLOCK_W: usize = 96;
const DOUBLE_CLICK_MS: u64 = 400;
const SHADOW_SPREAD: isize = 9;

const TERM_COLS: usize = 44;
const TERM_HISTORY: usize = 1024;
const TERM_INPUT_MAX: usize = 96;
const TERM_HISTORY_MAX: usize = 8;
const TERM_LINE_H: usize = 16;

/// Every command token the shell accepts, sorted for the completion list.
const TERM_COMMANDS: &[&str] = &[
    "about", "apps", "cat", "cd", "chdir", "clear", "cls", "copy", "cp", "del", "df", "dir",
    "doskey", "du", "echo", "edit", "env", "erase", "exit", "explorer", "files", "firefox",
    "fm", "free", "grep", "head", "help", "history", "hostname", "ifconfig", "install",
    "ipconfig", "keyb", "keyboard", "kill", "launch", "list", "logout", "ls", "man", "md",
    "mem", "mkdir", "move", "mv", "nano", "notepad", "open", "packages", "pacman", "ping", "ps",
    "pwd", "rd", "reboot", "remove", "rename", "rm", "rmdir", "run", "save", "script", "set",
    "sh", "source", "start", "stat", "su", "sync", "tail", "tasklist", "touch", "tree", "type",
    "uname", "uninstall", "unset", "uptime", "users", "ver", "wc", "whoami", "?",
];

const FM_TOOLBAR_H: usize = 36;
const FM_LIST_TOP: usize = 64;
const FM_ROW_H: usize = 26;
const FM_STATUS_H: usize = 22;
const FM_BUTTON_W: usize = 74;
const FM_BUTTON_H: usize = 22;
const FM_PROMPT_MAX: usize = 64;

const CURSOR_W: usize = 16;
const CURSOR_H: usize = CURSOR_SHAPE.len();

#[derive(Clone, Copy)]
pub(crate) struct Rgb(u8, u8, u8);

const DESKTOP_TOP: Rgb = Rgb(6, 24, 54);
const DESKTOP_MID: Rgb = Rgb(14, 50, 98);
const DESKTOP_BOTTOM: Rgb = Rgb(44, 112, 172);
const DESKTOP_MARK: Rgb = Rgb(122, 172, 218);

const TASKBAR_BOTTOM: Rgb = Rgb(8, 16, 30);
const TASKBAR_ACCENT: Rgb = Rgb(104, 158, 216);

const START_IDLE: Rgb = Rgb(34, 92, 122);
const START_HOVER: Rgb = Rgb(52, 126, 160);
const START_ACTIVE: Rgb = Rgb(74, 160, 196);

const TITLE_GLASS_TOP: Rgb = Rgb(238, 247, 255);
const TITLE_GLASS_BOTTOM: Rgb = Rgb(208, 229, 248);
const TITLE_TEXT: Rgb = Rgb(20, 36, 58);

const WIN_BG: Rgb = Rgb(250, 252, 255);
const WIN_BORDER: Rgb = Rgb(46, 74, 110);
/// Frame colour of the focused window: a visible accent ring.
const WIN_FRAME_ACTIVE: Rgb = Rgb(92, 134, 184);
const SHADOW: Rgb = Rgb(10, 24, 40);
const SEPARATOR: Rgb = Rgb(212, 220, 231);

const CLOSE_BG: Rgb = Rgb(196, 62, 58);
const CLOSE_HOVER: Rgb = Rgb(232, 98, 90);
const BTN_FACE: Rgb = Rgb(232, 238, 246);
const BTN_HOVER: Rgb = Rgb(204, 222, 244);

const TEXT_DARK: Rgb = Rgb(24, 32, 44);
const TEXT_LIGHT: Rgb = Rgb(255, 255, 255);
const TEXT_MUTED: Rgb = Rgb(118, 132, 150);
const ACCENT: Rgb = Rgb(36, 96, 168);
/// Folder row under a dragged file selection.
const DROP_TARGET: Rgb = Rgb(214, 231, 248);

const MENU_BG: Rgb = Rgb(240, 246, 252);
const MENU_PANEL: Rgb = Rgb(250, 253, 255);
const MENU_EDGE: Rgb = Rgb(92, 128, 174);
const GLASS: Rgb = Rgb(255, 255, 255);

const ICON_BG: Rgb = Rgb(240, 247, 255);
const ICON_FG: Rgb = Rgb(36, 96, 168);
const CURSOR_FILL: Rgb = Rgb(255, 255, 255);
const CURSOR_OUTLINE: Rgb = Rgb(8, 12, 20);

const TERM_BG: Rgb = Rgb(12, 12, 12);
const TERM_TEXT: Rgb = Rgb(204, 204, 204);
const TERM_PROMPT: Rgb = Rgb(236, 236, 236);
const TERM_CURSOR: Rgb = Rgb(204, 204, 204);
const TERM_SCROLL_TRACK: Rgb = Rgb(240, 240, 240);
const TERM_SCROLL_THUMB: Rgb = Rgb(205, 205, 205);
const TERM_SCROLL_THUMB_HOT: Rgb = Rgb(176, 196, 222);
const TERM_SCROLL_ARROW: Rgb = Rgb(70, 70, 70);
const TERM_SCROLL_EDGE: Rgb = Rgb(160, 160, 160);
const TERM_SCROLLBAR_W: usize = 14;

const PAGE_BG: Rgb = Rgb(248, 250, 252);
const PAGE_LINK: Rgb = Rgb(24, 92, 180);
const TOOLBAR_BG: Rgb = Rgb(226, 232, 240);
const FIREFOX_ORANGE: Rgb = Rgb(255, 106, 0);
const NOTE_HEADER: Rgb = Rgb(246, 226, 148);

// Text editor.
const EDITOR_BG: Rgb = Rgb(255, 255, 255);
const EDITOR_HEADER: Rgb = Rgb(238, 244, 252);
const EDITOR_LINE: Rgb = Rgb(226, 232, 240);
const EDITOR_CURSOR: Rgb = Rgb(30, 60, 120);
const EDITOR_HINT: Rgb = Rgb(90, 106, 124);
const EDITOR_FIND: Rgb = Rgb(255, 226, 128);
/// Selection wash in the editor: soft blue behind the text.
const EDITOR_SELECTION: Rgb = Rgb(196, 216, 240);
const EDITOR_FIND_CURRENT: Rgb = Rgb(255, 176, 64);

pub(crate) fn cursor_has_filled_neighbor(row: usize, col: usize) -> bool {
    let first_row = row.saturating_sub(1);
    let first_col = col.saturating_sub(1);
    for r in first_row..=row + 1 {
        if r >= CURSOR_SHAPE.len() {
            continue;
        }
        let line = CURSOR_SHAPE[r].as_bytes();
        for c in first_col..=col + 1 {
            if c < line.len() && line[c] == b'X' {
                return true;
            }
        }
    }
    false
}

/// Lowercase bitmap glyphs: five rows of x-height, with descenders using the
/// two rows below the baseline (`g`, `j`, `p`, `q`, `y`).

/// Put an accent mark above a glyph. Lowercase letters have an empty top row,
/// so the mark goes there and the body keeps its baseline; uppercase letters
/// fill all seven rows, so the body loses its middle row and the accent takes
/// the top row, keeping both the cap line and the baseline contour.

const CURSOR_SHAPE: [&str; 18] = [
    "X...............",
    "XX..............",
    "X.X.............",
    "X..X............",
    "X...X...........",
    "X....X..........",
    "X.....X.........",
    "X......X........",
    "X.......X.......",
    "X........X......",
    "X.....XXXXX.....",
    "X..X..X.........",
    "X.X.X..X........",
    "XX..X..X........",
    "X....X..X.......",
    ".....X..X.......",
    "......XX........",
    "................",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowKind {
    Welcome,
    Counter,
    Terminal,
    Browser,
    Notes,
    Packages,
    Files,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowState {
    Normal,
    Maximized,
}

#[derive(Clone, Copy)]
struct Window {
    title: &'static str,
    x: isize,
    y: isize,
    w: usize,
    h: usize,
    open: bool,
    installed: bool,
    kind: WindowKind,
    state: WindowState,
    minimized: bool,
    restore: Option<(isize, isize, usize, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TitleButton {
    Minimize,
    Maximize,
    Close,
}

impl TitleButton {
    const ALL: [TitleButton; 3] = [
        TitleButton::Minimize,
        TitleButton::Maximize,
        TitleButton::Close,
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PowerAction {
    ShutDown,
    Restart,
    Cancel,
}

impl PowerAction {
    const ALL: [PowerAction; 3] = [
        PowerAction::ShutDown,
        PowerAction::Restart,
        PowerAction::Cancel,
    ];

    fn label(self) -> &'static str {
        match self {
            PowerAction::ShutDown => "shut down",
            PowerAction::Restart => "restart",
            PowerAction::Cancel => "cancel",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuLink {
    Documents,
    Computer,
    ControlPanel,
}

impl MenuLink {
    const ALL: [MenuLink; MENU_LINK_COUNT] = [
        MenuLink::Documents,
        MenuLink::Computer,
        MenuLink::ControlPanel,
    ];

    fn label(self) -> &'static str {
        match self {
            MenuLink::Documents => "documents",
            MenuLink::Computer => "computer",
            MenuLink::ControlPanel => "control panel",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

impl Edges {
    fn any(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

fn package_window(spec: &pkg::Spec) -> Option<usize> {
    match spec.app {
        Some(pkg::App::Firefox) => Some(WIN_BROWSER),
        Some(pkg::App::Notes) => Some(WIN_NOTES),
        None => None,
    }
}

fn package_title(spec: &pkg::Spec) -> &'static str {
    match spec.app {
        Some(pkg::App::Firefox) => "firefox",
        Some(pkg::App::Notes) => "notes",
        None => spec.name,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: isize,
    y: isize,
    w: usize,
    h: usize,
}

impl Rect {
    fn contains(self, mx: usize, my: usize) -> bool {
        let x = mx as isize;
        let y = my as isize;
        x >= self.x
            && x < self.x + self.w as isize
            && y >= self.y
            && y < self.y + self.h as isize
    }

    fn intersect(self, other: Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w as isize).min(other.x + other.w as isize);
        let y1 = (self.y + self.h as isize).min(other.y + other.h as isize);
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(Rect {
                x: x0,
                y: y0,
                w: (x1 - x0) as usize,
                h: (y1 - y0) as usize,
            })
        }
    }

    fn union(self, other: Rect) -> Rect {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w as isize).max(other.x + other.w as isize);
        let y1 = (self.y + self.h as isize).max(other.y + other.h as isize);
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0) as usize,
            h: (y1 - y0) as usize,
        }
    }
}

fn window_outer(window: Window) -> Rect {
    // The Aero shadow blooms outwards by SHADOW_SPREAD pixels on each side.
    let pad = SHADOW_SPREAD + 1;
    Rect {
        x: window.x - pad,
        y: window.y - pad,
        w: window.w + (pad as usize) * 2,
        h: window.h + (pad as usize) * 2,
    }
}

fn menu_outer(menu: Rect) -> Rect {
    let pad = SHADOW_SPREAD + 1;
    Rect {
        x: menu.x - pad,
        y: menu.y - pad,
        w: menu.w + (pad as usize) * 2,
        h: menu.h + (pad as usize) * 2,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackageAction {
    Install,
    Remove,
    Launch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FmAction {
    Up,
    NewDir,
    Open,
    Delete,
    Refresh,
}

impl FmAction {
    const ALL: [FmAction; 5] = [
        FmAction::Up,
        FmAction::NewDir,
        FmAction::Open,
        FmAction::Delete,
        FmAction::Refresh,
    ];

    fn label(self) -> &'static str {
        match self {
            FmAction::Up => "up",
            FmAction::NewDir => "new dir",
            FmAction::Open => "open",
            FmAction::Delete => "delete",
            FmAction::Refresh => "refresh",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FmPromptKind {
    NewDir,
    Rename,
    ConfirmDelete,
}

struct FmPrompt {
    kind: FmPromptKind,
    buffer: String,
}

/// A press inside the file list that may turn into a drag. The selection it
/// started from is moved when the pointer is released over a folder row.
struct FmDrag {    start_x: usize,
    start_y: usize,
    /// True once the pointer has travelled far enough to count as a drag.
    active: bool,
    /// Folder row currently under the pointer, highlighted as the target.
    drop: Option<usize>,
    /// A plain click on a row inside a multi-selection collapses the
    /// selection when the mouse is released without dragging.
    collapse: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hover {
    None,
    Menu,
    Task(usize),
    StartItem(usize),
    StartLink(usize),
    Title(usize, TitleButton),
    Power(PowerAction),
    MenuPower,
    Counter,
    PackageButton(usize, PackageAction),
    FmButton(FmAction),
    FmRow(usize),
    BrowserLink,
    CtxItem(usize),
}

/// One entry of a right-click menu. File actions reuse the file manager's own
/// methods, so a menu item and its keyboard shortcut do exactly the same thing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CtxAction {
    Open,
    Copy,
    Cut,
    Paste,
    Rename,
    Delete,
    NewFolder,
    Refresh,
    Restore,
    Minimize,
    Maximize,
    Close,
}

impl CtxAction {
    fn label(self) -> &'static str {
        match self {
            CtxAction::Open => "open",
            CtxAction::Copy => "copy",
            CtxAction::Cut => "cut",
            CtxAction::Paste => "paste",
            CtxAction::Rename => "rename",
            CtxAction::Delete => "delete",
            CtxAction::NewFolder => "new folder",
            CtxAction::Refresh => "refresh",
            CtxAction::Restore => "restore",
            CtxAction::Minimize => "minimize",
            CtxAction::Maximize => "maximize",
            CtxAction::Close => "close",
        }
    }

    fn is_destructive(self) -> bool {
        matches!(self, CtxAction::Delete | CtxAction::Close)
    }
}

/// An open right-click menu: where it sits, what it offers and which entry the
/// pointer or the arrow keys have highlighted.
struct ContextMenu {
    actions: Vec<CtxAction>,
    selected: usize,
    x: isize,
    y: isize,
    width: usize,
    /// Window the menu acts on, for the title bar menu.
    window: Option<usize>,
}

#[derive(Clone, Copy)]
enum TermScrollHit {
    Up,
    Down,
    PageUp,
    PageDown,
    Thumb,
}

#[derive(Clone, Copy)]
enum Drag {
    Move {
        idx: usize,
        off_x: isize,
        off_y: isize,
        maximized: bool,
    },
    Resize {
        idx: usize,
        edges: Edges,
        start_x: isize,
        start_y: isize,
        base: Rect,
    },
    /// Dragging the Command Prompt scroll thumb.
    TermScroll {
        start_y: isize,
        start_scroll: usize,
        max_scroll: usize,
        travel: usize,
    },
}

impl Drag {
    fn idx(self) -> usize {
        match self {
            Drag::Move { idx, .. } | Drag::Resize { idx, .. } => idx,
            Drag::TermScroll { .. } => WIN_TERMINAL,
        }
    }
}

/// One find-in-page hit: the block, and the character range inside it.
#[derive(Clone, Copy)]
struct BrowserMatch {
    block: usize,
    start: usize,
    len: usize,
}

/// State of the editor find bar (Ctrl+F). Offsets are bytes in the buffer.
#[derive(Default)]
struct EditorFind {
    query: String,
    matches: Vec<(usize, usize)>,
    current: usize,
}

/// State of the browser find bar (Ctrl+F).
#[derive(Default)]
struct BrowserFind {
    query: String,
    matches: Vec<BrowserMatch>,
    current: usize,
}

/// Why a page is being fetched, so the completion can report back to the
/// window that asked for it.
#[derive(Clone, PartialEq, Eq)]
pub enum LoadOrigin {
    /// Links, the address bar and the start page.
    Browse,
    /// Back / forward from the history stacks.
    History,
    /// The `firefox` command in the terminal.
    Terminal,
    /// A file opened from the file manager.
    FileManager(String),
}

/// A queued page load. The desktop only writes the request; the main loop
/// performs the blocking fetch, so the UI pump can repaint meanwhile.
pub struct BrowserRequest {
    pub target: String,
    pub origin: LoadOrigin,
    /// True when a successful load should record the previous page in the
    /// back history (links, the address bar, terminal and file manager).
    pub record: bool,
}

/// A load in flight, drawn as a spinner with a stop hint.
struct BrowserLoad {
    url: String,
    started: u64,
    /// Esc presses seen when the load began; a change means "stop".
    esc: u32,
}

/// Alt+Tab task switcher: the windows in z-order and the highlighted card.
struct Switcher {
    order: [usize; WINDOW_COUNT],
    len: usize,
    selected: usize,
}

pub struct Desktop {
    width: usize,
    height: usize,
    stride: usize,
    bpp: usize,
    format: PixelFormat,
    windows: [Window; WINDOW_COUNT],
    z_order: [usize; WINDOW_COUNT],
    drag: Option<Drag>,
    snap: Option<Rect>,
    menu_open: bool,
    menu_search: String,
    menu_matches: Vec<usize>,
    menu_selected: usize,
    last_title_click: Option<(usize, u64)>,
    switcher: Option<Switcher>,
    /// Open right-click menu, drawn on top of everything.
    ctx: Option<ContextMenu>,
    power_menu: bool,
    shutdown: bool,
    last_clock_tick: u64,
    clicks: u32,
    terminal_lines: Vec<[u8; TERM_COLS]>,
    terminal_lens: Vec<u8>,
    terminal_start: usize,
    terminal_count: usize,
    terminal_input: [u8; TERM_INPUT_MAX],
    terminal_input_len: usize,
    /// Insertion point inside the input line (0 ..= terminal_input_len).
    terminal_cursor: usize,
    terminal_history: [[u8; TERM_INPUT_MAX]; TERM_HISTORY_MAX],
    terminal_history_lens: [u8; TERM_HISTORY_MAX],
    terminal_history_count: usize,
    terminal_history_pos: usize,
    /// Lines scrolled up from the tail (0 = follow new output).
    terminal_scroll: usize,
    /// When set, terminal output is collected here instead of the screen
    /// (used by pipes and `>` redirection).
    term_capture: Option<Vec<u8>>,
    /// Standard input for the current pipeline stage.
    term_stdin: Option<Vec<u8>>,
    /// Shell variables set with .
    term_vars: BTreeMap<String, String>,
    /// False when the last command reported an error (drives ).
    term_status: bool,
    /// Guards against a script calling itself.
    term_script_depth: u8,
    /// Process table: one PID per window, 0 when the app is not running.
    proc_pids: [u16; WINDOW_COUNT],
    /// Millisecond timestamp when each process started.
    proc_started: [u64; WINDOW_COUNT],
    /// Input events routed to each process, a cheap CPU proxy.
    proc_cpu: [u32; WINDOW_COUNT],
    next_pid: u16,
    cwd: String,
    browser_page: Option<browser::Page>,
    browser_scroll: usize,
    /// Screen rectangles of the link lines painted last, for click hit tests.
    browser_links: core::cell::RefCell<Vec<(Rect, String)>>,
    /// Form controls painted last: (rect, block index).
    browser_fields: core::cell::RefCell<Vec<(Rect, usize)>>,
    /// Block index of the focused form control.
    browser_focus: Option<usize>,
    /// Find-in-page bar; None when closed.
    browser_find: Option<BrowserFind>,
    /// History and bookmark panel (Ctrl+B).
    browser_panel: bool,
    /// Bookmarked URLs, oldest first.
    browser_bookmarks: Vec<String>,
    /// Panel rows painted last: (rect, url).
    browser_panel_rows: core::cell::RefCell<Vec<(Rect, String)>>,
    /// Short message shown in the address bar after an action.
    browser_notice: String,
    /// Previously visited pages, newest last (browser back).
    browser_history: Vec<String>,
    /// Pages left behind by "back", newest last (browser forward).
    browser_forward: Vec<String>,
    /// Address bar text while it is being edited (None when it is read-only).
    browser_edit: Option<String>,
    /// True until the first keystroke: typing replaces the pre-filled URL,
    /// the way selecting the whole address bar does in a real browser.
    browser_edit_select: bool,
    /// Queued page load. The main loop performs the fetch.
    browser_request: Option<BrowserRequest>,
    /// The load in flight, drawn as a spinner.
    browser_loading: Option<BrowserLoad>,
    /// Spinner frame painted last, so the toolbar only repaints when it turns.
    browser_spin: u8,
    /// Text editor state (the "notes" window).
    editor_path: String,
    editor_buffer: Vec<u8>,
    editor_cursor: usize,
    /// Selection anchor in the buffer; the other end is `editor_cursor`.
    editor_anchor: Option<usize>,
    /// True while the pointer is dragging out a selection.
    editor_dragging: bool,
    /// Buffer offset and timestamp of the last press in the text area, for
    /// word selection on double click.
    editor_last_click: Option<(usize, u64)>,
    editor_scroll: usize,
    editor_dirty: bool,
    editor_status: String,
    /// Find bar of the editor; None when closed.
    editor_find: Option<EditorFind>,
    /// Snapshots for Ctrl+Z, newest last.
    editor_undo: Vec<(Vec<u8>, usize)>,
    /// Shared clipboard text (editor copies, the browser can copy too).
    clipboard: String,
    /// File manager clipboard: (path, cut) for paste.
    fm_clipboard: Option<(Vec<String>, bool)>,
    fm_path: String,
    fm_entries: Vec<vfs::Entry>,
    fm_selected: usize,
    /// One flag per entry: the rows with a highlight. `fm_selected` is the
    /// focus row and is always one of them.
    fm_selection: Vec<bool>,
    /// Row a Shift+click range grows from.
    fm_anchor: usize,
    fm_drag: Option<FmDrag>,
    fm_scroll: usize,
    fm_message: String,
    fm_prompt: Option<FmPrompt>,
    fm_last_click: usize,
    fm_last_click_ms: u64,
    hover: Hover,
    clip: Rect,
    dirty: Option<Rect>,
    /// Region that changed in the back buffer and must be copied to the screen.
    present: Rect,
    cursor_active: bool,
    cursor_x: usize,
    cursor_y: usize,
    cursor_saved_w: usize,
    cursor_saved_h: usize,
    cursor_saved: [u8; CURSOR_W * CURSOR_H * 4],
}

impl Desktop {
    pub fn new(info: FrameBufferInfo) -> Self {
        let width = info.width.max(1);
        let height = info.height.max(1);

        let welcome_w = width.saturating_sub(40).min(440);
        let counter_w = width.saturating_sub(40).min(396);
        let welcome_h = 236;
        let counter_h = 236;

        let max_y = height.saturating_sub(TASKBAR_H + 20 + welcome_h) as isize;
        let welcome_y = 70.min(max_y.max(8));
        let counter_y = 150.min(max_y.max(8));

        let welcome_x = (width as isize / 5).max(20);
        let counter_x = (width as isize / 2)
            .min(width as isize - counter_w as isize - 20)
            .max(20);

        let terminal_w = width.saturating_sub(40).min(600);
        let terminal_h = 360.min(height.saturating_sub(TASKBAR_H + 60)).max(180);
        let terminal_x = (width as isize - terminal_w as isize - 20).max(20);
        let terminal_y =
            (height as isize - TASKBAR_H as isize - terminal_h as isize - 20).max(20);

        let browser_w = width.saturating_sub(60).min(820);
        let browser_h = 480.min(height.saturating_sub(TASKBAR_H + 60)).max(240);
        let browser_x = (width as isize - browser_w as isize - 30).max(20);
        let browser_y = 60.min(
            (height as isize - TASKBAR_H as isize - browser_h as isize - 20).max(20),
        );

        let notes_w = width.saturating_sub(40).min(360);
        let notes_h = 240.min(height.saturating_sub(TASKBAR_H + 60)).max(160);
        let notes_x = (width as isize - notes_w as isize - 40).max(20);
        let notes_y = 80.min(
            (height as isize - TASKBAR_H as isize - notes_h as isize - 20).max(20),
        );

        let packages_w = width.saturating_sub(40).min(500);
        let packages_h = 280.min(height.saturating_sub(TASKBAR_H + 40)).max(200);
        let packages_x = ((width as isize - packages_w as isize) / 4).max(20);
        let packages_y = (height as isize - TASKBAR_H as isize - packages_h as isize - 10)
            .max(20);

        let fm_w = width.saturating_sub(60).min(760);
        let fm_h = 480.min(height.saturating_sub(TASKBAR_H + 60)).max(240);
        let fm_x = ((width as isize - fm_w as isize) / 2).max(20);
        let fm_y = 70.min(
            (height as isize - TASKBAR_H as isize - fm_h as isize - 20).max(20),
        );

        let mut desktop = Self {
            width,
            height,
            stride: info.stride,
            bpp: info.bytes_per_pixel,
            format: info.pixel_format,
            windows: [
                Window {
                    title: "welcome",
                    x: welcome_x,
                    y: welcome_y,
                    w: welcome_w,
                    h: welcome_h,
                    open: true,
                    installed: true,
                    kind: WindowKind::Welcome,
                    state: WindowState::Normal,
                    minimized: false,
                    restore: None,
                },
                Window {
                    title: "counter",
                    x: counter_x,
                    y: counter_y,
                    w: counter_w,
                    h: counter_h,
                    open: true,
                    installed: true,
                    kind: WindowKind::Counter,
                    state: WindowState::Normal,
                    minimized: false,
                    restore: None,
                },
                Window {
                    title: "command prompt",
                    x: terminal_x,
                    y: terminal_y,
                    w: terminal_w,
                    h: terminal_h,
                    open: false,
                    installed: true,
                    kind: WindowKind::Terminal,
                    state: WindowState::Normal,
                    minimized: false,
                    restore: None,
                },
                Window {
                    title: "firefox",
                    x: browser_x,
                    y: browser_y,
                    w: browser_w,
                    h: browser_h,
                    open: false,
                    installed: false,
                    kind: WindowKind::Browser,
                    state: WindowState::Normal,
                    minimized: false,
                    restore: None,
                },
                Window {
                    title: "notes",
                    x: notes_x,
                    y: notes_y,
                    w: notes_w,
                    h: notes_h,
                    open: false,
                    installed: false,
                    kind: WindowKind::Notes,
                    state: WindowState::Normal,
                    minimized: false,
                    restore: None,
                },
                Window {
                    title: "packages",
                    x: packages_x,
                    y: packages_y,
                    w: packages_w,
                    h: packages_h,
                    open: false,
                    installed: true,
                    kind: WindowKind::Packages,
                    state: WindowState::Normal,
                    minimized: false,
                    restore: None,
                },
                Window {
                    title: "files",
                    x: fm_x,
                    y: fm_y,
                    w: fm_w,
                    h: fm_h,
                    open: false,
                    installed: true,
                    kind: WindowKind::Files,
                    state: WindowState::Normal,
                    minimized: false,
                    restore: None,
                },
            ],
            z_order: [0, 1, 2, 3, 4, 5, 6],
            drag: None,
            snap: None,
            menu_open: false,
            menu_search: String::new(),
            menu_matches: Vec::new(),
            menu_selected: 0,
            last_title_click: None,
            switcher: None,
            ctx: None,
            power_menu: false,
            shutdown: false,
            last_clock_tick: 0,
            clicks: 0,
            terminal_lines: alloc::vec![[0u8; TERM_COLS]; TERM_HISTORY],
            terminal_lens: alloc::vec![0u8; TERM_HISTORY],
            terminal_start: 0,
            terminal_count: 0,
            terminal_input: [0; TERM_INPUT_MAX],
            terminal_input_len: 0,
            terminal_cursor: 0,
            terminal_history: [[0; TERM_INPUT_MAX]; TERM_HISTORY_MAX],
            terminal_history_lens: [0; TERM_HISTORY_MAX],
            terminal_history_count: 0,
            terminal_history_pos: 0,
            terminal_scroll: 0,
            term_capture: None,
            term_stdin: None,
            term_vars: BTreeMap::new(),
            term_status: true,
            term_script_depth: 0,
            proc_pids: [0; WINDOW_COUNT],
            proc_started: [0; WINDOW_COUNT],
            proc_cpu: [0; WINDOW_COUNT],
            next_pid: 2,
            cwd: String::from("/home/user"),
            browser_page: None,
            browser_scroll: 0,
            browser_links: core::cell::RefCell::new(Vec::new()),
            browser_fields: core::cell::RefCell::new(Vec::new()),
            browser_focus: None,
            browser_find: None,
            browser_panel: false,
            browser_bookmarks: Vec::new(),
            browser_panel_rows: core::cell::RefCell::new(Vec::new()),
            browser_notice: String::new(),
            browser_history: Vec::new(),
            browser_forward: Vec::new(),
            browser_edit: None,
            browser_edit_select: false,
            browser_request: None,
            browser_loading: None,
            browser_spin: 0,
            editor_path: String::new(),
            editor_buffer: Vec::new(),
            editor_cursor: 0,
            editor_anchor: None,
            editor_dragging: false,
            editor_last_click: None,
            editor_scroll: 0,
            editor_dirty: false,
            editor_status: String::new(),
            editor_find: None,
            editor_undo: Vec::new(),
            clipboard: String::new(),
            fm_clipboard: None,
            fm_path: String::from("/home/user"),
            fm_entries: Vec::new(),
            fm_selected: 0,
            fm_selection: Vec::new(),
            fm_anchor: 0,
            fm_drag: None,
            fm_scroll: 0,
            fm_message: String::new(),
            fm_prompt: None,
            fm_last_click: usize::MAX,
            fm_last_click_ms: 0,
            hover: Hover::None,
            clip: Rect {
                x: 0,
                y: 0,
                w: width,
                h: height,
            },
            dirty: None,
            present: Rect {
                x: 0,
                y: 0,
                w: width,
                h: height,
            },
            cursor_active: false,
            cursor_x: 0,
            cursor_y: 0,
            cursor_saved_w: 0,
            cursor_saved_h: 0,
            cursor_saved: [0; CURSOR_W * CURSOR_H * 4],
        };

        desktop.sync_packages();
        desktop.term_push_line("rust os [version 0.3.0]");
        desktop.term_push_line("(c) rust os project. all rights reserved.");
        desktop.term_push_line("");
        desktop.term_push_line("type 'help' for the command list.");
        desktop.term_push_line("type 'pacman -h' for packages.");
        desktop.term_push_line("type 'ping example.com' to test net.");
        desktop.fm_load();
        desktop
    }

    fn sync_packages(&mut self) {
        self.windows[WIN_BROWSER].installed = pkg::app_installed(pkg::App::Firefox);
        self.windows[WIN_NOTES].installed = pkg::app_installed(pkg::App::Notes);
        if !self.windows[WIN_BROWSER].installed {
            self.windows[WIN_BROWSER].open = false;
        }
        if !self.windows[WIN_NOTES].installed {
            self.windows[WIN_NOTES].open = false;
        }
    }

    // ------------------------------------------------------------------
    // Geometry helpers
    // ------------------------------------------------------------------

    fn taskbar_y(&self) -> isize {
        self.height as isize - TASKBAR_H as isize
    }

    fn work_area(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.width,
            h: self.taskbar_y().max(0) as usize,
        }
    }

    fn window_rect(&self, idx: usize) -> Rect {
        let window = self.windows[idx];
        Rect {
            x: window.x,
            y: window.y,
            w: window.w,
            h: window.h,
        }
    }

    fn titlebar_rect(&self, idx: usize) -> Rect {
        let window = self.windows[idx];
        Rect {
            x: window.x,
            y: window.y,
            w: window.w,
            h: TITLEBAR_H,
        }
    }

    fn title_button_rect(&self, idx: usize, button: TitleButton) -> Rect {
        let window = self.windows[idx];
        let close_x = window.x + window.w as isize - 6 - TITLE_BTN_W as isize;
        let x = match button {
            TitleButton::Close => close_x,
            TitleButton::Maximize => close_x - TITLE_BTN_GAP as isize - TITLE_BTN_W as isize,
            TitleButton::Minimize => {
                close_x
                    - (TITLE_BTN_GAP + TITLE_BTN_W) as isize * 2
                    - TITLE_BTN_GAP as isize
            }
        };
        Rect {
            x,
            y: window.y + (TITLEBAR_H - TITLE_BTN_H) as isize / 2,
            w: TITLE_BTN_W,
            h: TITLE_BTN_H,
        }
    }

    fn resize_edges_at(&self, mx: usize, my: usize, idx: usize) -> Edges {
        let window = self.windows[idx];
        if window.state == WindowState::Maximized || !window.open || window.minimized {
            return Edges::default();
        }
        let x = mx as isize;
        let y = my as isize;
        let right = window.x + window.w as isize;
        let bottom = window.y + window.h as isize;
        if x < window.x - 2
            || x > right + 2
            || y < window.y - 2
            || y > bottom + 2
        {
            return Edges::default();
        }
        let mut edges = Edges::default();
        if x <= window.x + RESIZE_GRIP {
            edges.left = true;
        } else if x >= right - RESIZE_GRIP {
            edges.right = true;
        }
        if y <= window.y + RESIZE_GRIP {
            edges.top = true;
        } else if y >= bottom - RESIZE_GRIP {
            edges.bottom = true;
        }
        edges
    }

    fn counter_button_rect(&self, idx: usize) -> Rect {
        let window = self.windows[idx];
        Rect {
            x: window.x + 26,
            y: window.y + 112,
            w: 190,
            h: 40,
        }
    }

    fn counter_number_rect(&self, idx: usize) -> Rect {
        let window = self.windows[idx];
        Rect {
            x: window.x + 26,
            y: window.y + 70,
            w: window.w.saturating_sub(52),
            h: 32,
        }
    }

    fn package_row_rect(&self, index: usize) -> Rect {
        let window = self.windows[WIN_PACKAGES];
        let content = self.content_rect(window);
        Rect {
            x: content.x + 12,
            y: content.y + 44 + index as isize * 64,
            w: content.w.saturating_sub(24),
            h: 56,
        }
    }

    fn package_button_rect(&self, index: usize, action: PackageAction) -> Rect {
        const BUTTON_W: usize = 92;
        const BUTTON_H: usize = 24;
        let row = self.package_row_rect(index);
        let right = row.x + row.w as isize - 10;
        let x = match action {
            PackageAction::Launch => right - (BUTTON_W as isize * 2) - 8,
            PackageAction::Install | PackageAction::Remove => right - BUTTON_W as isize,
        };
        Rect {
            x,
            y: row.y + (row.h as isize - BUTTON_H as isize) / 2,
            w: BUTTON_W,
            h: BUTTON_H,
        }
    }

    fn package_action_at(&self, mx: usize, my: usize) -> Option<(usize, PackageAction)> {
        for (index, spec) in pkg::SPECS.iter().enumerate() {
            if pkg::installed(index) {
                if spec.app.is_some()
                    && self
                        .package_button_rect(index, PackageAction::Launch)
                        .contains(mx, my)
                {
                    return Some((index, PackageAction::Launch));
                }
                if pkg::required_by(spec.name).is_none()
                    && self
                        .package_button_rect(index, PackageAction::Remove)
                        .contains(mx, my)
                {
                    return Some((index, PackageAction::Remove));
                }
            } else if self
                .package_button_rect(index, PackageAction::Install)
                .contains(mx, my)
            {
                return Some((index, PackageAction::Install));
            }
        }
        None
    }

    fn fm_button_rect(&self, action: FmAction) -> Rect {
        let content = self.content_rect(self.windows[WIN_FM]);
        let index = FmAction::ALL
            .iter()
            .position(|&candidate| candidate == action)
            .unwrap_or(0);
        Rect {
            x: content.x + 8 + index as isize * (FM_BUTTON_W as isize + 6),
            y: content.y + 7,
            w: FM_BUTTON_W,
            h: FM_BUTTON_H,
        }
    }

    fn fm_list_rect(&self) -> Rect {
        let content = self.content_rect(self.windows[WIN_FM]);
        Rect {
            x: content.x + 8,
            y: content.y + FM_LIST_TOP as isize,
            w: content.w.saturating_sub(16),
            h: content.h.saturating_sub(FM_LIST_TOP + FM_STATUS_H),
        }
    }

    fn fm_visible_rows(&self) -> usize {
        (self.fm_list_rect().h / FM_ROW_H).max(1)
    }

    fn fm_row_rect(&self, slot: usize) -> Rect {
        let list = self.fm_list_rect();
        Rect {
            x: list.x,
            y: list.y + slot as isize * FM_ROW_H as isize,
            w: list.w,
            h: FM_ROW_H - 2,
        }
    }

    fn fm_row_at(&self, mx: usize, my: usize) -> Option<usize> {
        let list = self.fm_list_rect();
        if !list.contains(mx, my) {
            return None;
        }
        let slot = (my as isize - list.y) as usize / FM_ROW_H;
        if slot >= self.fm_visible_rows() {
            return None;
        }
        let index = self.fm_scroll + slot;
        if index < self.fm_entries.len() {
            Some(index)
        } else {
            None
        }
    }

    fn fm_action_at(&self, mx: usize, my: usize) -> Option<FmAction> {
        FmAction::ALL
            .iter()
            .copied()
            .find(|&action| self.fm_button_rect(action).contains(mx, my))
    }

    fn fm_prompt_rect(&self) -> Rect {
        let content = self.content_rect(self.windows[WIN_FM]);
        let w = content.w.saturating_sub(48).clamp(180, 420);
        let h = 88;
        Rect {
            x: content.x + (content.w.saturating_sub(w) / 2) as isize,
            y: content.y + (content.h.saturating_sub(h) / 2) as isize,
            w,
            h,
        }
    }

    fn menu_button_rect(&self) -> Rect {
        Rect {
            x: 0,
            y: self.taskbar_y(),
            w: ORB_W - 2,
            h: TASKBAR_H,
        }
    }

    fn task_slot(&self, idx: usize) -> Option<usize> {
        if idx == WIN_PACKAGES || !self.windows[idx].installed {
            return None;
        }
        let mut slot = 0usize;
        for candidate in 0..idx {
            if candidate != WIN_PACKAGES && self.windows[candidate].installed {
                slot += 1;
            }
        }
        Some(slot)
    }

    fn task_button_rect(&self, idx: usize) -> Rect {
        let slot = self.task_slot(idx).unwrap_or(0) as isize;
        Rect {
            x: TASKBAR_BTN_START
                + slot * (TASKBAR_BTN_W + TASKBAR_BTN_GAP) as isize,
            y: self.taskbar_y() + (TASKBAR_H - TASKBAR_BTN_H) as isize / 2,
            w: TASKBAR_BTN_W,
            h: TASKBAR_BTN_H,
        }
    }

    fn task_button_at(&self, mx: usize, my: usize) -> Option<usize> {
        for idx in 0..WINDOW_COUNT {
            if self.task_slot(idx).is_some() && self.task_button_rect(idx).contains(mx, my) {
                return Some(idx);
            }
        }
        None
    }

    fn clock_rect(&self) -> Rect {
        Rect {
            x: self.width as isize - CLOCK_W as isize - 4,
            y: self.taskbar_y() + 3,
            w: CLOCK_W,
            h: TASKBAR_H - 6,
        }
    }

    fn menu_rect(&self) -> Rect {
        let max_h = self
            .taskbar_y()
            .saturating_sub(24)
            .max(200) as usize;
        let h = MENU_H.min(max_h);
        Rect {
            x: 6,
            y: self.taskbar_y() - h as isize - 6,
            w: MENU_W.min(self.width.saturating_sub(12)),
            h,
        }
    }

    fn menu_program_rect(&self, slot: usize) -> Rect {
        let menu = self.menu_rect();
        Rect {
            x: menu.x + 10,
            y: menu.y + 62 + slot as isize * MENU_PROGRAM_H as isize,
            w: menu.w * 3 / 5 - 24,
            h: MENU_PROGRAM_H - 4,
        }
    }

    fn menu_link_rect(&self, slot: usize) -> Rect {
        let menu = self.menu_rect();
        Rect {
            x: menu.x + menu.w as isize * 3 / 5 + 8,
            y: menu.y + 66 + slot as isize * MENU_LINK_H as isize,
            w: menu.w / 5 * 2 - 30,
            h: MENU_LINK_H - 4,
        }
    }

    fn menu_search_rect(&self) -> Rect {
        let menu = self.menu_rect();
        Rect {
            x: menu.x + 12,
            y: menu.y + menu.h as isize - 46,
            w: menu.w - 76,
            h: 32,
        }
    }

    fn menu_power_rect(&self) -> Rect {
        let menu = self.menu_rect();
        Rect {
            x: menu.x + menu.w as isize - 58,
            y: menu.y + menu.h as isize - 46,
            w: 44,
            h: 32,
        }
    }

    fn power_dialog_rect(&self) -> Rect {
        let w = 320.min(self.width.saturating_sub(40));
        let h = 190;
        Rect {
            x: ((self.width.saturating_sub(w)) / 2) as isize,
            y: ((self.height.saturating_sub(h)) / 2) as isize,
            w,
            h,
        }
    }

    fn power_button_rect(&self, action: PowerAction) -> Rect {
        let dialog = self.power_dialog_rect();
        let slot = PowerAction::ALL
            .iter()
            .position(|&candidate| candidate == action)
            .unwrap_or(0);
        Rect {
            x: dialog.x + 18 + slot as isize * 96,
            y: dialog.y + dialog.h as isize - 52,
            w: 88,
            h: 30,
        }
    }

    fn screen_rect(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.width,
            h: self.height,
        }
    }

    fn window_outer_rect(&self, idx: usize) -> Rect {
        window_outer(self.windows[idx])
    }

    fn menu_outer_rect(&self) -> Rect {
        menu_outer(self.menu_rect())
    }

    /// Add a rectangle to the pending repaint region. Damage is merged into a
    /// single bounding box, which keeps the renderer simple while still
    /// avoiding full-screen redraws for ordinary pointer motion.
    fn damage(&mut self, rect: Rect) {
        let Some(rect) = rect.intersect(self.screen_rect()) else {
            return;
        };
        self.dirty = Some(match self.dirty {
            Some(current) => current.union(rect),
            None => rect,
        });
    }

    fn hover_rect(&self, hover: Hover) -> Option<Rect> {
        match hover {
            Hover::None => None,
            Hover::Menu => Some(self.menu_button_rect()),
            Hover::Task(idx) => {
                if self.task_slot(idx).is_some() {
                    Some(self.task_button_rect(idx))
                } else {
                    None
                }
            }
            Hover::StartItem(slot) => Some(self.menu_program_rect(slot)),
            Hover::StartLink(slot) => Some(self.menu_link_rect(slot)),
            Hover::Title(idx, button) => Some(self.title_button_rect(idx, button)),
            Hover::Power(action) => Some(self.power_button_rect(action)),
            Hover::MenuPower => Some(self.menu_power_rect()),
            Hover::Counter => Some(self.counter_button_rect(WIN_COUNTER)),
            Hover::PackageButton(package, action) => {
                Some(self.package_button_rect(package, action))
            }
            Hover::FmButton(action) => Some(self.fm_button_rect(action)),
            Hover::CtxItem(slot) => Some(self.ctx_item_rect(slot)),
            Hover::FmRow(index) => {
                if index >= self.fm_scroll && index < self.fm_scroll + self.fm_visible_rows() {
                    Some(self.fm_row_rect(index - self.fm_scroll))
                } else {
                    None
                }
            }
            Hover::BrowserLink => None,
        }
    }

    fn damage_z_change(&mut self, old_top: usize, new_top: usize) {
        if old_top == new_top {
            return;
        }
        self.damage(self.window_outer_rect(old_top));
        self.damage(self.window_outer_rect(new_top));
        if self.task_slot(old_top).is_some() {
            self.damage(self.task_button_rect(old_top));
        }
        if self.task_slot(new_top).is_some() {
            self.damage(self.task_button_rect(new_top));
        }
    }

    /// Repaint every open window and taskbar button. Used for the occasional
    /// state change (open, close, focus) where the active titlebar moves.
    fn damage_window_state(&mut self) {
        for idx in 0..WINDOW_COUNT {
            if self.windows[idx].open {
                self.damage(self.window_outer_rect(idx));
            }
            if self.task_slot(idx).is_some() {
                self.damage(self.task_button_rect(idx));
            }
        }
        self.damage(self.menu_button_rect());
        if self.menu_open {
            self.damage(self.menu_outer_rect());
        }
    }

    // ------------------------------------------------------------------
    // Window state
    // ------------------------------------------------------------------

    fn active_window(&self) -> Option<usize> {
        self.z_order
            .iter()
            .rev()
            .copied()
            .find(|&idx| self.windows[idx].open && !self.windows[idx].minimized)
    }

    fn bring_to_front(&mut self, idx: usize) -> bool {
        let Some(position) = self.z_order.iter().position(|&window| window == idx) else {
            return false;
        };
        if position == WINDOW_COUNT - 1 {
            return false;
        }
        for slot in position..WINDOW_COUNT - 1 {
            self.z_order[slot] = self.z_order[slot + 1];
        }
        self.z_order[WINDOW_COUNT - 1] = idx;
        true
    }

    fn focus_window(&mut self, idx: usize) {
        let old_top = self.z_order[WINDOW_COUNT - 1];
        self.windows[idx].open = true;
        self.windows[idx].minimized = false;
        if idx == WIN_FM {
            self.fm_load();
        }
        self.bring_to_front(idx);
        self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
        self.damage_window_state();
    }

    fn minimize_window(&mut self, idx: usize) {
        if !self.windows[idx].open || self.windows[idx].minimized {
            return;
        }
        self.damage(self.window_outer_rect(idx));
        self.windows[idx].minimized = true;
        self.drag = None;
        self.damage_window_state();
        crate::serial_println!("WM: minimized {}", self.windows[idx].title);
    }

    // ------------------------------------------------------------------
    // Alt+Tab task switcher
    // ------------------------------------------------------------------

    /// Open the switcher or advance it. `forward` is false for Alt+Shift+Tab.
    ///
    /// The list is the z-order from the top window down, so the first card is
    /// the window that is active right now and the second is the one Windows
    /// would pick. Releasing Alt commits the highlighted card.
    fn switcher_cycle(&mut self, forward: bool) {
        if self.switcher.is_none() {
            let mut order = [0usize; WINDOW_COUNT];
            let mut len = 0;
            for &idx in self.z_order.iter().rev() {
                if self.windows[idx].open {
                    order[len] = idx;
                    len += 1;
                }
            }
            if len < 2 {
                return;
            }
            // Start on the next card, or on the top one when that window is
            // minimized: a minimized window is not what the user is looking at,
            // so it must not be treated as "current".
            let selected = if self.windows[order[0]].minimized { 0 } else { 1 };
            self.switcher = Some(Switcher {
                order,
                len,
                selected,
            });
        } else if let Some(switcher) = self.switcher.as_mut() {
            let step = if forward { 1 } else { switcher.len - 1 };
            switcher.selected = (switcher.selected + step) % switcher.len;
        }
        self.damage(self.screen_rect());
    }

    /// Alt released: raise the highlighted window and close the overlay.
    fn switcher_commit(&mut self) {
        let Some(switcher) = self.switcher.take() else {
            return;
        };
        let idx = switcher.order[switcher.selected];
        self.damage(self.screen_rect());
        if !self.windows[idx].open {
            return;
        }
        // A minimized window that is picked here is restored, not just raised.
        self.focus_window(idx);
    }

    /// Esc while the overlay is up: forget the switch.
    fn switcher_cancel(&mut self) {
        if self.switcher.take().is_some() {
            self.damage(self.screen_rect());
        }
    }

    /// Panel and card geometry of the switcher overlay.
    fn switcher_layout(&self) -> Option<(Rect, Rect, usize, usize)> {
        let switcher = self.switcher.as_ref()?;
        let count = switcher.len;
        let per_row = count.min(4);
        let rows = count.div_ceil(per_row);
        let (card_w, card_h, gap, pad) = (138usize, 74usize, 10usize, 14usize);
        let inner_w = per_row * card_w + (per_row - 1) * gap;
        let panel_w = inner_w + pad * 2;
        let panel_h = pad * 2 + 18 + rows * card_h + (rows - 1) * gap;
        let panel = Rect {
            x: (self.width.saturating_sub(panel_w) / 2) as isize,
            y: ((self.work_area().h.saturating_sub(panel_h)) / 2) as isize,
            w: panel_w,
            h: panel_h,
        };
        Some((
            panel,
            Rect {
                x: 0,
                y: 0,
                w: card_w,
                h: card_h,
            },
            per_row,
            pad,
        ))
    }

    fn switcher_card_rect(&self, slot: usize) -> Rect {
        let Some((panel, card, per_row, pad)) = self.switcher_layout() else {
            return Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            };
        };
        let gap = 10isize;
        let column = (slot % per_row) as isize;
        let row = (slot / per_row) as isize;
        Rect {
            x: panel.x + pad as isize + column * (card.w as isize + gap),
            y: panel.y + pad as isize + 18 + row * (card.h as isize + gap),
            w: card.w,
            h: card.h,
        }
    }

    fn draw_switcher(&self, buf: &mut [u8]) {
        let Some((panel, _, _, pad)) = self.switcher_layout() else {
            return;
        };
        let Some(switcher) = self.switcher.as_ref() else {
            return;
        };

        // Drop shadow, a single dark panel and a light hairline.
        self.fill_rounded(buf, panel.x + 4, panel.y + 5, panel.w, panel.h, 10, Rgb(12, 18, 28));
        self.fill_rounded_top(buf, panel.x, panel.y, panel.w, panel.h, 10, Rgb(28, 38, 52));
        self.draw_rect_outline(buf, panel.x, panel.y, panel.w, panel.h, Rgb(72, 92, 118));
        let counter = format!("switch to  {}/{}", switcher.selected + 1, switcher.len);
        self.draw_text_centered(
            buf,
            Rect {
                x: panel.x,
                y: panel.y + 4,
                w: panel.w,
                h: 14,
            },
            1,
            &counter,
            Rgb(186, 202, 220),
        );
        // Hairline under the header, separating it from the cards.
        self.fill_rect(
            buf,
            panel.x + pad as isize,
            panel.y + 20,
            panel.w.saturating_sub(pad * 2),
            1,
            Rgb(58, 74, 94),
        );

        for slot in 0..switcher.len {
            let card = self.switcher_card_rect(slot);
            let idx = switcher.order[slot];
            let selected = slot == switcher.selected;
            let (bg, edge, text) = if selected {
                (Rgb(62, 86, 118), Rgb(136, 184, 236), Rgb(240, 246, 252))
            } else {
                (Rgb(42, 54, 70), Rgb(64, 78, 96), Rgb(196, 208, 222))
            };
            self.fill_rounded_top(buf, card.x, card.y, card.w, card.h, 6, bg);
            self.draw_rect_outline(buf, card.x, card.y, card.w, card.h, edge);

            // A large initial stands in for the app icon.
            let title = self.windows[idx].title;
            let initial = title
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_default();
            self.fill_rounded_top(
                buf,
                card.x + 10,
                card.y + 12,
                26,
                26,
                5,
                if selected {
                    Rgb(96, 126, 166)
                } else {
                    Rgb(54, 68, 86)
                },
            );
            self.draw_text(buf, card.x + 17, card.y + 19, 2, &initial, text);
            let room = card.w.saturating_sub(20) / 6;
            let label = clip_text(title, room);
            self.draw_text(buf, card.x + 10, card.y + 48, 1, &label, text);
            if self.windows[idx].minimized {
                self.draw_text(
                    buf,
                    card.x + 10,
                    card.y + 60,
                    1,
                    "minimized",
                    if selected {
                        Rgb(190, 214, 240)
                    } else {
                        Rgb(140, 154, 172)
                    },
                );
            }
        }
    }

    // ------------------------------------------------------------------
    // Right-click context menus
    // ------------------------------------------------------------------

    const CTX_ITEM_H: usize = 20;
    const CTX_PAD: usize = 6;

    /// Panel rectangle and the item under one slot.
    fn ctx_panel(&self) -> Option<Rect> {
        let menu = self.ctx.as_ref()?;
        let h = Self::CTX_PAD * 2 + menu.actions.len() * Self::CTX_ITEM_H;
        Some(Rect {
            x: menu.x,
            y: menu.y,
            w: menu.width,
            h,
        })
    }

    fn ctx_item_rect(&self, slot: usize) -> Rect {
        let Some(menu) = self.ctx.as_ref() else {
            return Rect { x: 0, y: 0, w: 0, h: 0 };
        };
        Rect {
            x: menu.x + 2,
            y: menu.y + Self::CTX_PAD as isize + (slot * Self::CTX_ITEM_H) as isize,
            w: menu.width.saturating_sub(4),
            h: Self::CTX_ITEM_H,
        }
    }

    fn ctx_item_at(&self, mx: usize, my: usize) -> Option<usize> {
        let menu = self.ctx.as_ref()?;
        (0..menu.actions.len())
            .find(|&slot| self.ctx_item_rect(slot).contains(mx, my))
    }

    fn ctx_open(&mut self, actions: Vec<CtxAction>, mx: usize, my: usize, window: Option<usize>) {
        let longest = actions
            .iter()
            .map(|action| action.label().len())
            .max()
            .unwrap_or(8);
        let width = (longest * 6 + 34).max(132);
        let height = Self::CTX_PAD * 2 + actions.len() * Self::CTX_ITEM_H;
        // Keep the panel on screen; flip left or up near the edges.
        let mut x = mx as isize;
        if x + width as isize > self.width as isize {
            x = (self.width as isize - width as isize - 4).max(4);
        }
        let mut y = my as isize;
        if y + height as isize > self.work_area().h as isize {
            y = (self.work_area().h as isize - height as isize - 4).max(4);
        }
        self.ctx = Some(ContextMenu {
            actions,
            selected: 0,
            x,
            y,
            width,
            window,
        });
        self.damage(self.screen_rect());
    }

    /// Right click in the file list: a row menu or the background menu.
    fn fm_context_menu(&mut self, row: Option<usize>, mx: usize, my: usize) {
        // A right click on a row acts on it: an unselected row becomes the
        // selection, a row inside a group keeps the group.
        if let Some(index) = row {
            if !self.fm_is_selected(index) {
                self.fm_select(index);
                self.damage(self.fm_list_rect());
            }
            self.ctx_open(
                alloc::vec![
                    CtxAction::Open,
                    CtxAction::Copy,
                    CtxAction::Cut,
                    CtxAction::Rename,
                    CtxAction::Delete,
                    CtxAction::NewFolder,
                    CtxAction::Paste,
                    CtxAction::Refresh,
                ],
                mx,
                my,
                None,
            );
        } else {
            self.ctx_open(
                alloc::vec![CtxAction::NewFolder, CtxAction::Paste, CtxAction::Refresh],
                mx,
                my,
                None,
            );
        }
    }

    /// Right click on a title bar: the window menu, the same one Alt+Space
    /// opens for the focused window.
    fn window_context_menu(&mut self, idx: usize, mx: usize, my: usize) {
        let restore = if self.windows[idx].state == WindowState::Maximized {
            CtxAction::Restore
        } else {
            CtxAction::Maximize
        };
        self.ctx_open(
            alloc::vec![restore, CtxAction::Minimize, CtxAction::Close],
            mx,
            my,
            Some(idx),
        );
        crate::serial_println!("MENU: window {}", self.windows[idx].title);
    }

    /// Right click: decide which menu the point deserves.
    fn context_request(&mut self, mx: usize, my: usize) {
        self.ctx = None;
        if self.menu_open || self.power_menu {
            self.menu_open = false;
            self.damage(self.screen_rect());
        }
        if (my as isize) >= self.taskbar_y() {
            return;
        }

        // The topmost open window under the pointer takes the click.
        let mut target = None;
        for &idx in self.z_order.iter().rev() {
            let window = self.windows[idx];
            if window.open && !window.minimized && self.window_rect(idx).contains(mx, my) {
                target = Some(idx);
                break;
            }
        }
        let Some(idx) = target else {
            return;
        };

        let old_top = self.z_order[WINDOW_COUNT - 1];
        self.bring_to_front(idx);
        self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
        self.damage_window_state();

        // The title bar always offers the window menu.
        if (my as isize) < self.windows[idx].y + TITLEBAR_H as isize {
            self.window_context_menu(idx, mx, my);
            return;
        }
        if idx == WIN_FM {
            let row = self.fm_row_at(mx, my);
            self.fm_context_menu(row, mx, my);
        }
    }

    /// Run one entry. The window comes from the menu itself, which is already
    /// gone by the time this runs.
    fn ctx_apply(&mut self, action: CtxAction, window: Option<usize>) {
        match action {
            CtxAction::Open => self.fm_open_selected(),
            CtxAction::Copy => self.fm_clipboard_set(false),
            CtxAction::Cut => self.fm_clipboard_set(true),
            CtxAction::Paste => self.fm_paste(),
            CtxAction::Rename => self.fm_start_rename(),
            CtxAction::Delete => self.fm_apply(FmAction::Delete),
            CtxAction::NewFolder => self.fm_apply(FmAction::NewDir),
            CtxAction::Refresh => self.fm_apply(FmAction::Refresh),
            CtxAction::Restore | CtxAction::Maximize => {
                if let Some(idx) = window {
                    self.toggle_maximize(idx);
                }
            }
            CtxAction::Minimize => {
                if let Some(idx) = window {
                    self.minimize_window(idx);
                }
            }
            CtxAction::Close => {
                if let Some(idx) = window {
                    self.close_window(idx);
                }
            }
        }
        crate::serial_println!("MENU: {}", action.label());
    }

    /// Close the menu and run the entry in `slot`, remembering which window it
    /// belongs to.
    fn ctx_run(&mut self, slot: usize) {
        let Some(menu) = self.ctx.as_ref() else {
            return;
        };
        let Some(action) = menu.actions.get(slot).copied() else {
            return;
        };
        let window = menu.window;
        self.ctx = None;
        self.damage(self.screen_rect());
        self.ctx_apply(action, window);
    }

    /// Keyboard while a context menu is up.
    fn ctx_key(&mut self, key: u8) -> bool {
        let Some(menu) = self.ctx.as_ref() else {
            return false;
        };
        match key {
            // Releasing Alt after Alt+Space must not dismiss the menu it just
            // opened.
            keyboard::KEY_ALT_RELEASE => {}
            keyboard::KEY_ESCAPE => {
                self.ctx = None;
                self.damage(self.screen_rect());
            }
            keyboard::KEY_UP => {
                let selected = if menu.selected == 0 {
                    menu.actions.len() - 1
                } else {
                    menu.selected - 1
                };
                if let Some(menu) = self.ctx.as_mut() {
                    menu.selected = selected;
                }
                self.damage(self.screen_rect());
            }
            keyboard::KEY_DOWN => {
                let selected = (menu.selected + 1) % menu.actions.len();
                if let Some(menu) = self.ctx.as_mut() {
                    menu.selected = selected;
                }
                self.damage(self.screen_rect());
            }
            keyboard::KEY_ENTER => {
                let selected = menu.selected;
                self.ctx_run(selected);
            }
            _ => return false,
        }
        true
    }

    fn draw_ctx(&self, buf: &mut [u8]) {
        let Some(panel) = self.ctx_panel() else {
            return;
        };
        let Some(menu) = self.ctx.as_ref() else {
            return;
        };
        if self.clip.intersect(Rect {
            x: panel.x - 4,
            y: panel.y - 4,
            w: panel.w + 8,
            h: panel.h + 8,
        })
        .is_none()
        {
            return;
        }

        self.fill_rect(buf, panel.x + 4, panel.y + 5, panel.w, panel.h, SHADOW);
        self.fill_rect(buf, panel.x - 1, panel.y - 1, panel.w + 2, panel.h + 2, MENU_EDGE);
        self.fill_rect(buf, panel.x, panel.y, panel.w, panel.h, MENU_BG);

        for slot in 0..menu.actions.len() {
            let action = menu.actions[slot];
            let item = self.ctx_item_rect(slot);
            let hot = slot == menu.selected || self.hover == Hover::CtxItem(slot);
            if hot {
                let fill = if action.is_destructive() {
                    CLOSE_BG
                } else {
                    ACCENT
                };
                self.fill_rect(buf, item.x, item.y, item.w, item.h, fill);
            }
            let text = if hot {
                TEXT_LIGHT
            } else if action.is_destructive() {
                CLOSE_BG
            } else {
                TEXT_DARK
            };
            self.draw_text(buf, item.x + 12, item.y + 7, 1, action.label(), text);
        }
    }

    fn maximize_window(&mut self, idx: usize) {
        let window = self.windows[idx];
        if window.state == WindowState::Maximized {
            return;
        }
        let area = self.work_area();
        self.damage(self.window_outer_rect(idx));
        self.windows[idx].restore = Some((window.x, window.y, window.w, window.h));
        self.windows[idx].state = WindowState::Maximized;
        self.windows[idx].x = area.x;
        self.windows[idx].y = area.y;
        self.windows[idx].w = area.w;
        self.windows[idx].h = area.h;
        self.damage(self.window_outer_rect(idx));
        crate::serial_println!("WM: maximized {}", window.title);
    }

    fn restore_window(&mut self, idx: usize) {
        let Some((x, y, w, h)) = self.windows[idx].restore else {
            return;
        };
        self.damage(self.window_outer_rect(idx));
        self.windows[idx].state = WindowState::Normal;
        self.windows[idx].x = x;
        self.windows[idx].y = y;
        self.windows[idx].w = w;
        self.windows[idx].h = h;
        self.damage(self.window_outer_rect(idx));
        crate::serial_println!("WM: restored {}", self.windows[idx].title);
    }

    fn toggle_maximize(&mut self, idx: usize) {
        if self.windows[idx].state == WindowState::Maximized {
            self.restore_window(idx);
        } else {
            self.maximize_window(idx);
        }
        self.damage_window_state();
    }

    fn close_window(&mut self, idx: usize) {
        self.proc_release(idx);
        self.windows[idx].open = false;
        self.windows[idx].minimized = false;
        self.drag = None;
        self.damage(self.window_outer_rect(idx));
        self.damage_window_state();
        crate::serial_println!("WM: closed {}", self.windows[idx].title);
    }

    fn open_window(&mut self, idx: usize) {
        self.focus_window(idx);
    }

    /// Restore a maximized window under the pointer so a drag can continue.
    fn restore_for_drag(&mut self, idx: usize, mx: usize, my: usize) {
        let window = self.windows[idx];
        let Some((_, _, w, h)) = window.restore else {
            return;
        };
        let ratio = (mx as isize - window.x) as f32 / window.w.max(1) as f32;
        let x = (mx as isize - (w as f32 * ratio) as isize)
            .clamp(0, (self.width.saturating_sub(w)) as isize);
        self.damage(self.window_outer_rect(idx));
        self.windows[idx].state = WindowState::Normal;
        self.windows[idx].x = x;
        self.windows[idx].y = (my as isize - TITLEBAR_H as isize / 2).max(0);
        self.windows[idx].w = w;
        self.windows[idx].h = h;
        self.damage(self.window_outer_rect(idx));
    }

    // ------------------------------------------------------------------
    // Aero Snap
    // ------------------------------------------------------------------

    /// Target rectangle shown while a window is dragged to a screen edge.
    fn snap_zone(&self, mx: usize, my: usize) -> Option<Rect> {
        let area = self.work_area();
        if (my as isize) <= SNAP_EDGE as isize {
            return Some(area);
        }
        if (mx as isize) <= SNAP_EDGE as isize {
            return Some(Rect {
                x: 0,
                y: 0,
                w: area.w / 2,
                h: area.h,
            });
        }
        if (mx as isize) >= self.width as isize - SNAP_EDGE as isize {
            return Some(Rect {
                x: (area.w / 2) as isize,
                y: 0,
                w: area.w - area.w / 2,
                h: area.h,
            });
        }
        None
    }

    fn apply_snap(&mut self, idx: usize, zone: Rect) {
        let window = self.windows[idx];
        self.damage(self.window_outer_rect(idx));
        if zone == self.work_area() {
            self.windows[idx].state = WindowState::Normal;
            self.maximize_window(idx);
        } else {
            if window.state != WindowState::Maximized {
                self.windows[idx].restore = Some((window.x, window.y, window.w, window.h));
            }
            self.windows[idx].state = WindowState::Normal;
            self.windows[idx].x = zone.x;
            self.windows[idx].y = zone.y;
            self.windows[idx].w = zone.w;
            self.windows[idx].h = zone.h;
            self.windows[idx].minimized = false;
        }
        self.damage(self.window_outer_rect(idx));
        self.damage_window_state();
        crate::serial_println!("WM: snapped {}", self.windows[idx].title);
    }

    fn rebuild_menu(&mut self) {
        self.menu_matches.clear();
        for idx in 0..WINDOW_COUNT {
            let window = self.windows[idx];
            if !window.installed || idx == WIN_PACKAGES {
                continue;
            }
            if self.menu_search.is_empty()
                || contains_ignore_ascii_case(window.title, &self.menu_search)
            {
                self.menu_matches.push(idx);
            }
        }
        if self.menu_selected >= self.menu_matches.len() {
            self.menu_selected = self.menu_matches.len().saturating_sub(1);
        }
    }

    fn toggle_menu(&mut self) {
        self.menu_open = !self.menu_open;
        if self.menu_open {
            self.menu_search.clear();
            self.rebuild_menu();
        }
        self.damage(self.menu_button_rect());
        self.damage(self.menu_outer_rect());
    }

    fn close_menu(&mut self) {
        if !self.menu_open {
            return;
        }
        self.menu_open = false;
        self.damage(self.menu_outer_rect());
        self.damage(self.menu_button_rect());
    }

    fn menu_key(&mut self, key: u8) -> bool {
        match key {
            keyboard::KEY_ESCAPE => self.close_menu(),
            keyboard::KEY_ENTER => {
                if let Some(&window) = self.menu_matches.get(self.menu_selected) {
                    self.menu_launch(window);
                }
            }
            keyboard::KEY_UP => {
                if self.menu_selected > 0 {
                    self.menu_selected -= 1;
                }
                self.damage(self.menu_outer_rect());
            }
            keyboard::KEY_DOWN => {
                if self.menu_selected + 1 < self.menu_matches.len() {
                    self.menu_selected += 1;
                }
                self.damage(self.menu_outer_rect());
            }
            keyboard::KEY_BACKSPACE => {
                self.menu_search.pop();
                self.menu_selected = 0;
                self.rebuild_menu();
                self.damage(self.menu_outer_rect());
            }
            byte if (0x20..0x7F).contains(&byte) => {
                if self.menu_search.len() < 24 {
                    self.menu_search.push(byte as char);
                }
                self.menu_selected = 0;
                self.rebuild_menu();
                self.damage(self.menu_outer_rect());
            }
            _ => return false,
        }
        true
    }

    /// Repaint the taskbar clock once per second.
    pub fn tick(&mut self, now: u64) {
        let second = now / 1000;
        if second != self.last_clock_tick / 1000 {
            self.last_clock_tick = now;
            self.damage(self.clock_rect());
        }
    }

    /// Advance the browser spinner while a page load is in flight.
    ///
    /// The UI pump calls this from inside the network wait, so it must stay
    /// cheap: it only damages the spinner, and only when its frame changes.
    /// Esc pressed during the wait cannot reach the desktop loop, so the key
    /// counter is compared here and turns into a stop request.
    pub fn tick_loading(&mut self, now: u64) {
        let Some(load) = self.browser_loading.as_ref() else {
            return;
        };
        let started = load.started;
        let esc = load.esc;
        if keyboard::escape_presses() != esc {
            crate::serial_println!("BROWSER: esc during load, stopping");
            net::request_abort();
            if let Some(load) = self.browser_loading.as_mut() {
                load.esc = keyboard::escape_presses();
            }
        }
        let frame = ((now.saturating_sub(started)) / 90) as u8 & 7;
        if frame != self.browser_spin {
            self.browser_spin = frame;
            let content = self.content_rect(self.windows[WIN_BROWSER]);
            self.damage(self.browser_spinner_rect(content));
        }
    }

    fn menu_launch(&mut self, window: usize) {
        self.menu_open = false;
        self.damage(self.menu_outer_rect());
        crate::serial_println!("START: launched {}", self.windows[window].title);
        self.open_window(window);
    }

    fn menu_link(&mut self, link: MenuLink) {
        match link {
            MenuLink::Documents => {
                self.fm_path = String::from("/home/user");
                self.fm_selected = 0;
                self.fm_scroll = 0;
                self.fm_load();
                self.menu_launch(WIN_FM);
            }
            MenuLink::Computer => {
                self.fm_path = String::from("/");
                self.fm_selected = 0;
                self.fm_scroll = 0;
                self.fm_load();
                self.menu_launch(WIN_FM);
            }
            MenuLink::ControlPanel => self.menu_launch(WIN_PACKAGES),
        }
        crate::serial_println!("START: {}", link.label());
    }

    fn apply_power(&mut self, action: PowerAction) {
        self.power_menu = false;
        self.damage(self.screen_rect());
        match action {
            PowerAction::ShutDown => {
                self.shutdown = true;
                crate::serial_println!("POWER: shutting down");
            }
            PowerAction::Restart => {
                crate::disk::flush();
                crate::serial_println!("POWER: restarting");
                unsafe {
                    crate::serial::outb(0x64, 0xFE);
                }
            }
            PowerAction::Cancel => {}
        }
    }

    pub fn shutdown_requested(&self) -> bool {
        self.shutdown
    }

    fn hover_at(&self, mx: usize, my: usize) -> Hover {
        if self.ctx.is_some() {
            return match self.ctx_item_at(mx, my) {
                Some(slot) => Hover::CtxItem(slot),
                None => Hover::None,
            };
        }
        if self.power_menu {
            for action in PowerAction::ALL {
                if self.power_button_rect(action).contains(mx, my) {
                    return Hover::Power(action);
                }
            }
            return Hover::None;
        }

        if (my as isize) >= self.taskbar_y() {
            if self.menu_button_rect().contains(mx, my) {
                return Hover::Menu;
            }
            if let Some(idx) = self.task_button_at(mx, my) {
                return Hover::Task(idx);
            }
            return Hover::None;
        }

        if self.menu_open {
            if self.menu_rect().contains(mx, my) {
                for slot in 0..self.menu_matches.len() {
                    if self.menu_program_rect(slot).contains(mx, my) {
                        return Hover::StartItem(slot);
                    }
                }
                for slot in 0..MenuLink::ALL.len() {
                    if self.menu_link_rect(slot).contains(mx, my) {
                        return Hover::StartLink(slot);
                    }
                }
                if self.menu_power_rect().contains(mx, my) {
                    return Hover::MenuPower;
                }
            }
            return Hover::None;
        }

        if self.fm_prompt.is_some()
            && self.windows[WIN_FM].open
            && self.active_window() == Some(WIN_FM)
        {
            return Hover::None;
        }

        for &idx in self.z_order.iter().rev() {
            if !self.windows[idx].open
                || self.windows[idx].minimized
                || !self.window_rect(idx).contains(mx, my)
            {
                continue;
            }
            for button in TitleButton::ALL {
                if self.title_button_rect(idx, button).contains(mx, my) {
                    return Hover::Title(idx, button);
                }
            }
            if idx == WIN_COUNTER && self.counter_button_rect(idx).contains(mx, my) {
                return Hover::Counter;
            }
            if idx == WIN_BROWSER {
                if self.browser_field_at(mx, my).is_some()
                    || self.browser_link_at(mx, my).is_some()
                {
                    return Hover::BrowserLink;
                }
            }
            if idx == WIN_PACKAGES {
                if let Some((package, action)) = self.package_action_at(mx, my) {
                    return Hover::PackageButton(package, action);
                }
            }
            if idx == WIN_FM {
                if let Some(action) = self.fm_action_at(mx, my) {
                    return Hover::FmButton(action);
                }
                if let Some(row) = self.fm_row_at(mx, my) {
                    return Hover::FmRow(row);
                }
            }
            return Hover::None;
        }

        Hover::None
    }

    fn press(&mut self, mx: usize, my: usize) {
        // A click while the task switcher is up dismisses it, like Windows.
        if self.switcher.take().is_some() {
            self.damage(self.screen_rect());
            return;
        }
        // An open context menu takes the click: an entry runs, anything else
        // just closes the menu.
        if self.ctx.is_some() {
            if let Some(slot) = self.ctx_item_at(mx, my) {
                self.ctx_run(slot);
                return;
            }
            self.ctx = None;
            self.damage(self.screen_rect());
            return;
        }
        if self.power_menu {
            for action in PowerAction::ALL {
                if self.power_button_rect(action).contains(mx, my) {
                    self.apply_power(action);
                    return;
                }
            }
            self.power_menu = false;
            self.damage(self.screen_rect());
            return;
        }

        if (my as isize) >= self.taskbar_y() {
            if self.menu_button_rect().contains(mx, my) {
                self.drag = None;
                self.toggle_menu();
                return;
            }

            let menu_was_open = self.menu_open;
            self.menu_open = false;
            if let Some(idx) = self.task_button_at(mx, my) {
                let active = self.active_window();
                if self.windows[idx].open
                    && !self.windows[idx].minimized
                    && active == Some(idx)
                {
                    self.minimize_window(idx);
                } else {
                    self.windows[idx].open = true;
                    if idx == WIN_FM {
                        self.fm_load();
                    }
                    self.focus_window(idx);
                }
                if menu_was_open {
                    self.damage(self.menu_outer_rect());
                    self.damage(self.menu_button_rect());
                }
                return;
            }
            if menu_was_open {
                self.damage(self.menu_outer_rect());
                self.damage(self.menu_button_rect());
            }
            return;
        }

        if self.menu_open {
            if self.menu_rect().contains(mx, my) {
                for slot in 0..self.menu_matches.len() {
                    if self.menu_program_rect(slot).contains(mx, my) {
                        let window = self.menu_matches[slot];
                        self.menu_launch(window);
                        return;
                    }
                }
                for (slot, link) in MenuLink::ALL.iter().enumerate() {
                    if self.menu_link_rect(slot).contains(mx, my) {
                        self.menu_link(*link);
                        return;
                    }
                }
                if self.menu_power_rect().contains(mx, my) {
                    self.power_menu = true;
                    self.damage(self.screen_rect());
                    return;
                }
                if self.menu_search_rect().contains(mx, my) {
                    return;
                }
            }
            self.close_menu();
            return;
        }

        if self.fm_prompt.is_some() && self.windows[WIN_FM].open {
            let prompt = self.fm_prompt_rect();
            if !prompt.contains(mx, my) {
                self.fm_prompt = None;
                self.damage(self.window_outer_rect(WIN_FM));
            }
            return;
        }

        for &idx in self.z_order.iter().rev() {
            if !self.windows[idx].open
                || self.windows[idx].minimized
                || !self.window_rect(idx).contains(mx, my)
            {
                continue;
            }

            for button in TitleButton::ALL {
                if self.title_button_rect(idx, button).contains(mx, my) {
                    self.drag = None;
                    match button {
                        TitleButton::Minimize => self.minimize_window(idx),
                        TitleButton::Maximize => {
                            let old_top = self.z_order[WINDOW_COUNT - 1];
                            self.bring_to_front(idx);
                            self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                            self.toggle_maximize(idx);
                        }
                        TitleButton::Close => self.close_window(idx),
                    }
                    return;
                }
            }

            let edges = self.resize_edges_at(mx, my, idx);
            if edges.any() {
                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                let window = self.windows[idx];
                self.drag = Some(Drag::Resize {
                    idx,
                    edges,
                    start_x: mx as isize,
                    start_y: my as isize,
                    base: Rect {
                        x: window.x,
                        y: window.y,
                        w: window.w,
                        h: window.h,
                    },
                });
                return;
            }

            if self.titlebar_rect(idx).contains(mx, my) {
                let now = crate::millis();
                let double = match self.last_title_click {
                    Some((last_idx, last_ms)) => {
                        last_idx == idx && now.saturating_sub(last_ms) < DOUBLE_CLICK_MS
                    }
                    None => false,
                };
                self.last_title_click = Some((idx, now));

                if double {
                    self.last_title_click = None;
                    self.drag = None;
                    let old_top = self.z_order[WINDOW_COUNT - 1];
                    self.bring_to_front(idx);
                    self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                    self.toggle_maximize(idx);
                    return;
                }

                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);

                let window = self.windows[idx];
                self.drag = Some(Drag::Move {
                    idx,
                    off_x: mx as isize - window.x,
                    off_y: my as isize - window.y,
                    maximized: window.state == WindowState::Maximized,
                });
                return;
            }

            if idx == WIN_TERMINAL {
                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                if let Some(hit) = self.term_scrollbar_hit(mx, my) {
                    match hit {
                        TermScrollHit::Up => self.term_scroll_by(1),
                        TermScrollHit::Down => self.term_scroll_by(-1),
                        TermScrollHit::PageUp => {
                            let rows = self.term_rows() as isize;
                            self.term_scroll_by(rows);
                        }
                        TermScrollHit::PageDown => {
                            let rows = self.term_rows() as isize;
                            self.term_scroll_by(-rows);
                        }
                        TermScrollHit::Thumb => {
                            let (_, _, track) = self.term_scrollbar_rects();
                            let thumb = self.term_thumb_rect();
                            let travel = track.h.saturating_sub(thumb.h);
                            self.drag = Some(Drag::TermScroll {
                                start_y: my as isize,
                                start_scroll: self.terminal_scroll,
                                max_scroll: self.term_max_scroll(),
                                travel,
                            });
                        }
                    }
                }
                return;
            }

            if idx == WIN_BROWSER {
                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                let content = self.content_rect(self.windows[WIN_BROWSER]);
                if self.browser_panel_click(mx, my) {
                    return;
                }
                if self.browser_back_rect(content).contains(mx, my) {
                    self.browser_back();
                    return;
                }
                if self.browser_forward_rect(content).contains(mx, my) {
                    self.browser_forward();
                    return;
                }
                if self.browser_loading.is_some() && self.browser_spinner_rect(content).contains(mx, my) {
                    crate::serial_println!("BROWSER: stop clicked");
                    net::request_abort();
                    return;
                }
                if self.browser_address_rect(content).contains(mx, my) {
                    self.browser_edit_start();
                    return;
                }
                if content.contains(mx, my) {
                    if let Some(index) = self.browser_field_at(mx, my) {
                        self.browser_field_click(index);
                        return;
                    }
                    self.browser_focus = None;
                    if let Some(href) = self.browser_link_at(mx, my) {
                        self.browser_navigate(&href, true);
                    }
                }
                return;
            }

            if idx == WIN_NOTES {
                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                // A press anchors a selection; a second press in the same spot
                // within the double-click window selects the word instead.
                self.editor_press(mx, my);
                return;
            }

            if idx == WIN_PACKAGES {
                if let Some((package, action)) = self.package_action_at(mx, my) {
                    let old_top = self.z_order[WINDOW_COUNT - 1];
                    self.bring_to_front(idx);
                    self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                    self.apply_package_action(package, action);
                    return;
                }
            }

            if idx == WIN_COUNTER && self.counter_button_rect(idx).contains(mx, my) {
                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                self.clicks = self.clicks.wrapping_add(1);
                crate::serial_println!("CLICK COUNTER: count = {}", self.clicks);
                self.damage(self.counter_number_rect(idx));
                self.damage(self.counter_button_rect(idx));
                return;
            }

            if idx == WIN_FM {
                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
                if let Some(action) = self.fm_action_at(mx, my) {
                    self.fm_apply(action);
                    return;
                }
                if let Some(row) = self.fm_row_at(mx, my) {
                    let now = crate::millis();
                    let double = self.fm_last_click == row
                        && now.saturating_sub(self.fm_last_click_ms) < 700;
                    self.fm_last_click = row;
                    self.fm_last_click_ms = now;
                    if double {
                        self.fm_select(row);
                        self.fm_open_selected();
                        return;
                    }
                    // Shift extends a range, Ctrl toggles one row, a plain
                    // press selects the row (or keeps a group so it can be
                    // dragged as a whole).
                    if keyboard::shift_held() {
                        self.fm_select_range(row);
                        self.damage(self.fm_list_rect());
                        return;
                    }
                    if keyboard::ctrl_held() {
                        self.fm_toggle(row);
                        self.damage(self.fm_list_rect());
                        return;
                    }
                    self.fm_drag_begin(row, mx, my);
                    return;
                }
                return;
            }

            if self.active_window() != Some(idx) {
                let old_top = self.z_order[WINDOW_COUNT - 1];
                self.bring_to_front(idx);
                self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
            }
            return;
        }
    }

    /// Process one mouse update and accumulate the region that needs repainting.
    pub fn on_mouse(&mut self, state: &MouseState) {
        if state.wheel != 0 {
            self.scroll_at(state.x, state.y, state.wheel);
        }

        if state.left_pressed {
            self.press(state.x, state.y);
        }

        if state.right_pressed {
            self.context_request(state.x, state.y);
        }

        // Dragging inside the editor extends its selection.
        if self.editor_dragging {
            if state.left_down {
                self.editor_drag(state.x, state.y);
            } else if state.left_released {
                self.editor_release();
            }
        }

        // A file row drag moves the selection when it is dropped on a folder.
        if self.fm_drag.is_some() {
            if state.left_down {
                self.fm_drag_update(state.x, state.y);
            } else if state.left_released {
                self.fm_drag_finish(state.x, state.y);
            }
        }

        if let Some(drag) = self.drag {
            if state.left_down || state.left_released {
                match drag {
                    Drag::Move {
                        idx,
                        off_x,
                        off_y,
                        maximized,
                    } => {
                        let window = self.windows[idx];
                        if maximized
                            && (state.x as isize != window.x + off_x
                                || state.y as isize != window.y + off_y)
                        {
                            self.restore_for_drag(idx, state.x, state.y);
                            let restored = self.windows[idx];
                            self.drag = Some(Drag::Move {
                                idx,
                                off_x: state.x as isize - restored.x,
                                off_y: state.y as isize - restored.y,
                                maximized: false,
                            });
                        }
                        let (off_x, off_y) = match self.drag {
                            Some(Drag::Move { off_x, off_y, .. }) => (off_x, off_y),
                            _ => (off_x, off_y),
                        };
                        let taskbar_y = self.taskbar_y();
                        let window = self.windows[idx];
                        let min_x = MIN_VISIBLE - window.w as isize;
                        let max_x = self.width as isize - MIN_VISIBLE;
                        let max_y = (taskbar_y - TITLEBAR_H as isize).max(0);
                        let new_x = (state.x as isize - off_x).clamp(min_x, max_x);
                        let new_y = (state.y as isize - off_y).clamp(0, max_y);

                        let zone = self.snap_zone(state.x, state.y);
                        if zone != self.snap {
                            if let Some(rect) = self.snap {
                                self.damage(rect);
                            }
                            self.snap = zone;
                            if let Some(rect) = zone {
                                self.damage(rect);
                            }
                        }

                        if window.x != new_x || window.y != new_y {
                            let old_rect = self.window_outer_rect(idx);
                            self.windows[idx].x = new_x;
                            self.windows[idx].y = new_y;
                            self.damage(old_rect);
                            self.damage(self.window_outer_rect(idx));
                        }
                    }
                    Drag::Resize {
                        idx,
                        edges,
                        start_x,
                        start_y,
                        base,
                    } => {
                        let dx = state.x as isize - start_x;
                        let dy = state.y as isize - start_y;
                        let mut rect = base;

                        if edges.left {
                            let limit = (base.x + base.w as isize
                                - MIN_WINDOW_W as isize)
                                .max(0);
                            let new_x = (base.x + dx).clamp(0, limit);
                            rect.w = (base.w as isize - (new_x - base.x)).max(0) as usize;
                            rect.x = new_x;
                        }
                        if edges.right {
                            let limit = (self.width as isize - base.x)
                                .max(MIN_WINDOW_W as isize);
                            let new_w = (base.w as isize + dx)
                                .clamp(MIN_WINDOW_W as isize, limit);
                            rect.w = new_w as usize;
                        }
                        if edges.top {
                            let limit = (base.y + base.h as isize
                                - MIN_WINDOW_H as isize)
                                .max(0);
                            let new_y = (base.y + dy).clamp(0, limit);
                            rect.h = (base.h as isize - (new_y - base.y)).max(0) as usize;
                            rect.y = new_y;
                        }
                        if edges.bottom {
                            let limit = (self.taskbar_y() - base.y)
                                .max(MIN_WINDOW_H as isize);
                            let new_h = (base.h as isize + dy)
                                .clamp(MIN_WINDOW_H as isize, limit);
                            rect.h = new_h as usize;
                        }

                        let window = self.windows[idx];
                        if window.x != rect.x
                            || window.y != rect.y
                            || window.w != rect.w
                            || window.h != rect.h
                        {
                            let old_rect = self.window_outer_rect(idx);
                            self.windows[idx].x = rect.x;
                            self.windows[idx].y = rect.y;
                            self.windows[idx].w = rect.w;
                            self.windows[idx].h = rect.h;
                            self.damage(old_rect);
                            self.damage(self.window_outer_rect(idx));
                        }
                    }
                    Drag::TermScroll {
                        start_y,
                        start_scroll,
                        max_scroll,
                        travel,
                    } => {
                        if travel > 0 && max_scroll > 0 {
                            let delta = (state.y as isize - start_y)
                                * max_scroll as isize
                                / travel as isize;
                            let next = (start_scroll as isize - delta)
                                .clamp(0, max_scroll as isize)
                                as usize;
                            if next != self.terminal_scroll {
                                self.terminal_scroll = next;
                                self.damage(self.terminal_content_rect());
                            }
                        }
                    }
                }
            }
        }

        if state.left_released {
            if let Some(zone) = self.snap.take() {
                if let Some(drag) = self.drag {
                    self.apply_snap(drag.idx(), zone);
                }
            }
            self.drag = None;
        }

        let new_hover = if self.drag.is_none() && !state.left_down {
            self.hover_at(state.x, state.y)
        } else {
            Hover::None
        };
        if new_hover != self.hover {
            if let Some(rect) = self.hover_rect(self.hover) {
                self.damage(rect);
            }
            if let Some(rect) = self.hover_rect(new_hover) {
                self.damage(rect);
            }
            self.hover = new_hover;
        }
    }

    // ------------------------------------------------------------------
    // Graphical file manager
    // ------------------------------------------------------------------

    fn fm_load(&mut self) {
        match vfs::list(&self.fm_path) {
            Ok(entries) => {
                let count = entries.len();
                self.fm_entries = entries;
                if self.fm_selected >= count {
                    self.fm_selected = 0;
                }
                self.fm_selection = vec![false; count];
                if count > 0 {
                    self.fm_selection[self.fm_selected] = true;
                }
                self.fm_anchor = self.fm_selected;
                self.fm_scroll = 0;
                self.fm_message = format!(
                    "{} item{}",
                    count,
                    if count == 1 { "" } else { "s" }
                );
            }
            Err(error) => {
                self.fm_entries.clear();
                self.fm_selection.clear();
                self.fm_selected = 0;
                self.fm_anchor = 0;
                self.fm_scroll = 0;
                self.fm_message = String::from(error.message());
            }
        }
        self.fm_clamp_scroll();
    }

    // ------------------------------------------------------------------
    // File manager selection
    // ------------------------------------------------------------------

    fn fm_is_selected(&self, index: usize) -> bool {
        self.fm_selection.get(index).copied().unwrap_or(false)
    }

    /// Selected rows, top to bottom.
    fn fm_selected_indices(&self) -> Vec<usize> {
        self.fm_selection
            .iter()
            .enumerate()
            .filter_map(|(index, &on)| on.then_some(index))
            .collect()
    }

    fn fm_selection_count(&self) -> usize {
        self.fm_selection.iter().filter(|&&on| on).count()
    }

    /// Replace the whole selection with one row and make it the focus.
    fn fm_select_only(&mut self, index: usize) {
        if index >= self.fm_entries.len() {
            return;
        }
        for flag in self.fm_selection.iter_mut() {
            *flag = false;
        }
        self.fm_selection[index] = true;
        self.fm_selected = index;
        self.fm_anchor = index;
    }

    /// Ctrl+click: add or remove one row without touching the others.
    fn fm_toggle(&mut self, index: usize) {
        if index >= self.fm_selection.len() {
            return;
        }
        let was_selected = self.fm_selection[index];
        if was_selected && self.fm_selection_count() == 1 {
            // Removing the only highlighted row would leave no target for the
            // keyboard, so a lone row stays selected.
            return;
        }
        self.fm_selection[index] = !was_selected;
        self.fm_selected = index;
        self.fm_anchor = index;
        self.fm_log_selection();
    }

    /// Shift+click or Shift+arrow: everything between the anchor and here.
    fn fm_select_range(&mut self, index: usize) {
        if index >= self.fm_entries.len() {
            return;
        }
        let (from, to) = if self.fm_anchor <= index {
            (self.fm_anchor, index)
        } else {
            (index, self.fm_anchor)
        };
        for (slot, flag) in self.fm_selection.iter_mut().enumerate() {
            *flag = slot >= from && slot <= to;
        }
        self.fm_selected = index;
        self.fm_log_selection();
    }

    /// One log line per modifier-driven change, so a test can read the count
    /// instead of counting highlighted pixels.
    fn fm_log_selection(&self) {
        crate::serial_println!(
            "FM: selected {} of {}",
            self.fm_selection_count(),
            self.fm_entries.len()
        );
    }

    fn fm_select_all(&mut self) {
        if self.fm_entries.is_empty() {
            return;
        }
        for flag in self.fm_selection.iter_mut() {
            *flag = true;
        }
        self.fm_message = format!("{} selected", self.fm_selection_count());
        self.fm_log_selection();
        self.damage(self.fm_list_rect());
    }

    fn fm_clamp_scroll(&mut self) {
        let visible = self.fm_visible_rows();
        if self.fm_selected < self.fm_scroll {
            self.fm_scroll = self.fm_selected;
        } else if self.fm_selected >= self.fm_scroll + visible {
            self.fm_scroll = self.fm_selected + 1 - visible;
        }
        let max_scroll = self.fm_entries.len().saturating_sub(visible);
        if self.fm_scroll > max_scroll {
            self.fm_scroll = max_scroll;
        }
    }

    fn fm_damage_row(&mut self, index: usize) {
        let visible = self.fm_visible_rows();
        if index >= self.fm_scroll && index < self.fm_scroll + visible {
            let rect = self.fm_row_rect(index - self.fm_scroll);
            self.damage(rect);
        }
    }

    fn fm_select(&mut self, index: usize) {
        if index >= self.fm_entries.len() {
            return;
        }
        let old = self.fm_selected;
        let old_scroll = self.fm_scroll;
        self.fm_select_only(index);
        self.fm_clamp_scroll();
        if old_scroll != self.fm_scroll {
            self.damage(self.fm_list_rect());
        } else if old != index {
            self.fm_damage_row(old);
            self.fm_damage_row(index);
        } else {
            // Same focus row, but a previous multi-selection must clear.
            self.damage(self.fm_list_rect());
        }
    }

    fn fm_move_selection(&mut self, delta: isize) {
        if self.fm_entries.is_empty() {
            return;
        }
        let last = self.fm_entries.len() - 1;
        let next = (self.fm_selected as isize + delta).clamp(0, last as isize);
        self.fm_select(next as usize);
    }

    /// Shift+arrow: move the focus and grow the range from the anchor.
    fn fm_extend_selection(&mut self, delta: isize) {
        if self.fm_entries.is_empty() {
            return;
        }
        let last = self.fm_entries.len() - 1;
        let next = (self.fm_selected as isize + delta).clamp(0, last as isize) as usize;
        self.fm_select_range(next);
        self.fm_clamp_scroll();
        self.damage(self.fm_list_rect());
    }

    // ------------------------------------------------------------------
    // Dragging the selection onto a folder row
    // ------------------------------------------------------------------

    /// Press on a row: keep a group intact so it can be dragged together.
    fn fm_drag_begin(&mut self, row: usize, mx: usize, my: usize) {
        let already = self.fm_is_selected(row);
        let count = self.fm_selection_count();
        let collapse = if already && count > 1 {
            Some(row)
        } else {
            None
        };
        if !already {
            self.fm_select(row);
            self.damage(self.fm_list_rect());
        }
        self.fm_drag = Some(FmDrag {
            start_x: mx,
            start_y: my,
            active: false,
            drop: None,
            collapse,
        });
    }

    /// Pointer moved with the button down: find the folder under it.
    fn fm_drag_update(&mut self, mx: usize, my: usize) {
        let Some(drag) = self.fm_drag.as_ref() else {
            return;
        };
        let moved = (mx as isize - drag.start_x as isize).abs() >= 5
            || (my as isize - drag.start_y as isize).abs() >= 5;
        let was_active = drag.active;
        let old_drop = drag.drop;
        if !moved && !was_active {
            return;
        }
        // A folder row that is not part of the selection can take the drop.
        let target = self.fm_row_at(mx, my).filter(|&row| {
            self.fm_entries
                .get(row)
                .map(|entry| entry.is_dir)
                .unwrap_or(false)
                && !self.fm_is_selected(row)
        });
        if let Some(drag) = self.fm_drag.as_mut() {
            drag.active = true;
            drag.drop = target;
        }
        if !was_active || old_drop != target {
            self.damage(self.fm_list_rect());
        }
    }

    /// Button released: move the selection into the folder, or collapse the
    /// selection when the press did not become a drag.
    fn fm_drag_finish(&mut self, _mx: usize, _my: usize) {
        let Some(drag) = self.fm_drag.take() else {
            return;
        };
        self.damage(self.fm_list_rect());
        if drag.active {
            if let Some(target) = drag.drop {
                self.fm_move_into(target);
            }
        } else if let Some(row) = drag.collapse {
            self.fm_select(row);
        }
    }

    /// Move every selected entry into the folder on `target_row`.
    fn fm_move_into(&mut self, target_row: usize) {
        let Some(entry) = self.fm_entries.get(target_row) else {
            return;
        };
        let folder_name = entry.name.clone();
        let folder = self.fm_join(&self.fm_path, &folder_name);
        let sources = self.fm_selected_paths();
        let mut moved = 0usize;
        let mut first_error = None;
        for source in &sources {
            // Never move a folder inside itself or into its own subtree.
            if *source == folder || folder.starts_with(&format!("{}/", source)) {
                continue;
            }
            let name = source.rsplit('/').next().unwrap_or("item").to_string();
            let target = self.fm_join(&folder, &name);
            if target == *source {
                continue;
            }
            match vfs::rename(source, &target) {
                Ok(()) => moved += 1,
                Err(error) => {
                    first_error.get_or_insert_with(|| String::from(error.message()));
                }
            }
        }
        if moved > 0 {
            self.fm_load();
            let noun = if moved == 1 { "item" } else { "items" };
            crate::serial_println!("FM: moved {} {} to {}", moved, noun, folder);
            self.fm_message = match moved {
                1 => format!("moved 1 item to {}", folder_name),
                n => format!("moved {} items to {}", n, folder_name),
            };
        } else if let Some(error) = first_error {
            self.fm_message = error;
        } else {
            self.fm_message = String::from("nothing to move");
        }
        self.damage(self.window_outer_rect(WIN_FM));
    }

    fn fm_join(&self, base: &str, name: &str) -> String {
        if base == "/" {
            format!("/{}", name)
        } else {
            format!("{}/{}", base.trim_end_matches('/'), name)
        }
    }

    fn fm_selected_path(&self) -> Option<String> {
        let entry = self.fm_entries.get(self.fm_selected)?;
        Some(self.fm_join(&self.fm_path, &entry.name))
    }

    /// Absolute paths of every highlighted row, top to bottom.
    fn fm_selected_paths(&self) -> Vec<String> {
        self.fm_selected_indices()
            .into_iter()
            .filter_map(|index| {
                let entry = self.fm_entries.get(index)?;
                Some(self.fm_join(&self.fm_path, &entry.name))
            })
            .collect()
    }

    fn fm_navigate(&mut self, path: &str) {
        if !vfs::is_dir(path) {
            self.fm_message = String::from("not a directory");
            return;
        }
        if path != self.fm_path {
            self.fm_path = String::from(path);
            self.fm_selected = 0;
            self.fm_prompt = None;
            self.fm_load();
            crate::serial_println!("FM: cwd {}", self.fm_path);
        }
        self.damage(self.window_outer_rect(WIN_FM));
    }

    fn fm_apply(&mut self, action: FmAction) {
        match action {
            FmAction::Up => {
                let parent = vfs::normalize(&self.fm_path, "..");
                self.fm_navigate(&parent);
            }
            FmAction::Refresh => {
                self.fm_load();
                self.damage(self.window_outer_rect(WIN_FM));
            }
            FmAction::NewDir => {
                self.fm_prompt = Some(FmPrompt {
                    kind: FmPromptKind::NewDir,
                    buffer: String::new(),
                });
                self.damage(self.window_outer_rect(WIN_FM));
            }
            FmAction::Open => self.fm_open_selected(),
            FmAction::Delete => {
                let count = self.fm_selection_count();
                if count > 1 {
                    self.fm_prompt = Some(FmPrompt {
                        kind: FmPromptKind::ConfirmDelete,
                        buffer: format!("{} items", count),
                    });
                } else {
                    match self.fm_entries.get(self.fm_selected) {
                        Some(entry) => {
                            let name = entry.name.clone();
                            self.fm_prompt = Some(FmPrompt {
                                kind: FmPromptKind::ConfirmDelete,
                                buffer: name,
                            });
                        }
                        None => self.fm_message = String::from("nothing to delete"),
                    }
                }
                self.damage(self.window_outer_rect(WIN_FM));
            }
        }
    }

    fn fm_open_selected(&mut self) {
        let Some(entry) = self.fm_entries.get(self.fm_selected) else {
            self.fm_message = String::from("nothing selected");
            self.damage(self.window_outer_rect(WIN_FM));
            return;
        };
        let is_dir = entry.is_dir;
        let Some(path) = self.fm_selected_path() else {
            return;
        };
        if is_dir {
            self.fm_navigate(&path);
        } else {
            self.fm_open_file(&path);
            self.damage(self.window_outer_rect(WIN_FM));
        }
    }

    fn fm_open_file(&mut self, path: &str) {
        let no_name = path.rsplit('/').next().unwrap_or(path);
        let name = String::from(no_name);
        // Text files open in the editor; the browser handles the rest.
        if is_text_path(path) {
            self.editor_open(path);
            self.fm_message = format!("editing {}", name);
            return;
        }
        if !pkg::app_installed(pkg::App::Firefox) {
            self.fm_message = String::from("install firefox to open files");
            return;
        }
        let is_html = path.ends_with(".html") || path.ends_with(".htm");
        if is_html {
            // Queued like every other page load: the main loop fetches it.
            self.browser_navigate_from(path, true, LoadOrigin::FileManager(name));
            crate::serial_println!("FM: opened {}", path);
            return;
        }
        let data = match vfs::read_file(path) {
            Ok(data) => data,
            Err(error) => {
                self.fm_message = String::from(error.message());
                return;
            }
        };
        let text = String::from_utf8_lossy(&data);
        let page = browser::plain(path, &text);
        self.show_page(page);
        self.fm_message = format!("opened {}", name);
        crate::serial_println!("FM: opened {}", path);
    }


    fn fm_prompt_key(&mut self, key: u8) -> bool {
        match key {
            keyboard::KEY_ENTER => {
                self.fm_prompt_commit();
                return true;
            }
            keyboard::KEY_ESCAPE => {
                self.fm_prompt = None;
                self.damage(self.window_outer_rect(WIN_FM));
                return true;
            }
            keyboard::KEY_BACKSPACE => {
                if let Some(prompt) = self.fm_prompt.as_mut() {
                    prompt.buffer.pop();
                }
            }
            byte if (0x20..0x7F).contains(&byte) => {
                if let Some(prompt) = self.fm_prompt.as_mut() {
                    if prompt.buffer.len() < FM_PROMPT_MAX {
                        prompt.buffer.push(byte as char);
                    }
                }
            }
            _ => return false,
        }
        self.damage(self.fm_prompt_rect());
        true
    }

    fn fm_prompt_commit(&mut self) {
        let Some(prompt) = self.fm_prompt.take() else {
            return;
        };
        match prompt.kind {
            FmPromptKind::NewDir => {
                let name = prompt.buffer.trim().to_string();
                if name.is_empty() {
                    self.fm_message = String::from("empty name");
                } else if name.contains('/') || name == "." || name == ".." {
                    self.fm_message = String::from("invalid name");
                } else {
                    let base = self.fm_path.clone();
                    let path = self.fm_join(&base, &name);
                    match vfs::mkdir(&path) {
                        Ok(()) => {
                            self.fm_load();
                            self.fm_message = format!("created {}", name);
                            crate::serial_println!("FM: created {}", path);
                        }
                        Err(error) => self.fm_message = String::from(error.message()),
                    }
                }
            }
            FmPromptKind::Rename => {
                let name = prompt.buffer.trim().to_string();
                let Some(from) = self.fm_selected_path() else {
                    self.fm_message = String::from("nothing selected");
                    self.damage(self.window_outer_rect(WIN_FM));
                    return;
                };
                if name.is_empty() {
                    self.fm_message = String::from("empty name");
                } else if name.contains('/') || name == "." || name == ".." {
                    self.fm_message = String::from("invalid name");
                } else {
                    let target = self.fm_join(&self.fm_path, &name);
                    match vfs::rename(&from, &target) {
                        Ok(()) => {
                            self.fm_load();
                            self.fm_message = format!("renamed to {}", name);
                            crate::serial_println!("FM: renamed {} -> {}", from, target);
                        }
                        Err(error) => self.fm_message = String::from(error.message()),
                    }
                }
            }
            FmPromptKind::ConfirmDelete => {
                let paths = self.fm_selected_paths();
                if paths.is_empty() {
                    self.fm_message = String::from("nothing to delete");
                    self.damage(self.window_outer_rect(WIN_FM));
                    return;
                }
                let label = prompt.buffer.clone();
                let mut removed = 0usize;
                let mut first_error = None;
                for path in &paths {
                    match vfs::remove(path) {
                        Ok(()) => {
                            removed += 1;
                            crate::serial_println!("FM: removed {}", path);
                        }
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error.message().to_string());
                            }
                        }
                    }
                }
                if removed > 0 && self.fm_selected > 0 {
                    self.fm_selected -= 1;
                }
                self.fm_load();
                self.fm_message = match first_error {
                    Some(error) => error,
                    None if removed == 1 => format!("deleted {}", label),
                    None => format!("deleted {} items", removed),
                };
            }
        }
        self.damage(self.window_outer_rect(WIN_FM));
    }

    fn fm_key(&mut self, key: u8) -> bool {
        match key {
            keyboard::KEY_UP => self.fm_move_selection(-1),
            keyboard::KEY_DOWN => self.fm_move_selection(1),
            keyboard::KEY_SHIFT_UP => self.fm_extend_selection(-1),
            keyboard::KEY_SHIFT_DOWN => self.fm_extend_selection(1),
            keyboard::KEY_CTRL_A => self.fm_select_all(),
            keyboard::KEY_ENTER => self.fm_open_selected(),
            keyboard::KEY_BACKSPACE => {
                let parent = vfs::normalize(&self.fm_path, "..");
                self.fm_navigate(&parent);
            }
            keyboard::KEY_DELETE => self.fm_apply(FmAction::Delete),
            keyboard::KEY_CTRL_R => self.fm_start_rename(),
            keyboard::KEY_CTRL_C => self.fm_clipboard_set(false),
            keyboard::KEY_CTRL_X => self.fm_clipboard_set(true),
            keyboard::KEY_CTRL_V => self.fm_paste(),
            _ => return false,
        }
        true
    }

    /// Ask for a new name for the selected entry.
    fn fm_start_rename(&mut self) {
        let Some(entry) = self.fm_entries.get(self.fm_selected) else {
            self.fm_message = String::from("nothing selected");
            return;
        };
        let current = entry.name.clone();
        self.fm_prompt = Some(FmPrompt {
            kind: FmPromptKind::Rename,
            buffer: current,
        });
        self.damage(self.window_outer_rect(WIN_FM));
    }

    fn fm_clipboard_set(&mut self, cut: bool) {
        let paths = self.fm_selected_paths();
        if paths.is_empty() {
            self.fm_message = String::from("nothing selected");
            self.damage(self.window_outer_rect(WIN_FM));
            return;
        }
        let count = paths.len();
        self.fm_clipboard = Some((paths, cut));
        self.fm_message = match (cut, count) {
            (true, 1) => String::from("cut"),
            (false, 1) => String::from("copied"),
            (true, n) => format!("cut {} items", n),
            (false, n) => format!("copied {} items", n),
        };
        crate::serial_println!(
            "FM: {} {} items",
            if cut { "cut" } else { "copied" },
            count
        );
        self.damage(self.window_outer_rect(WIN_FM));
    }

    /// Paste the clipboard into the current directory, one item at a time.
    fn fm_paste(&mut self) {
        let Some((sources, cut)) = self.fm_clipboard.clone() else {
            self.fm_message = String::from("clipboard is empty");
            self.damage(self.window_outer_rect(WIN_FM));
            return;
        };
        let mut pasted = 0usize;
        let mut first_error = None;
        let mut keep_clipboard = false;
        for source in &sources {
            if !vfs::exists(source) {
                first_error.get_or_insert_with(|| String::from("clipboard item is gone"));
                continue;
            }
            let name = source.rsplit('/').next().unwrap_or("item").to_string();
            let mut target = self.fm_join(&self.fm_path, &name);
            if cut && target == *source {
                keep_clipboard = true;
                continue;
            }
            if vfs::exists(&target) {
                target = format!("{}-copy", target);
                let mut attempt = 2;
                while vfs::exists(&target) && attempt < 10 {
                    target = format!("{}-copy{}", self.fm_join(&self.fm_path, &name), attempt);
                    attempt += 1;
                }
            }
            let result = if cut {
                vfs::rename(source, &target)
            } else {
                vfs::copy(source, &target)
            };
            match result {
                Ok(()) => pasted += 1,
                Err(error) => {
                    first_error.get_or_insert_with(|| String::from(error.message()));
                }
            }
        }
        if !keep_clipboard {
            self.fm_clipboard = None;
        }
        if pasted > 0 {
            self.fm_load();
        }
        self.fm_message = match (first_error, pasted) {
            (Some(error), 0) => error,
            (_, 1) => String::from("pasted 1 item"),
            (_, n) if n > 1 => format!("pasted {} items", n),
            _ => String::from("already in this folder"),
        };
        self.damage(self.window_outer_rect(WIN_FM));
    }


    /// Repaint the pending damage region into the back buffer, then place the
    /// cursor on top. Returns true when something needs to be presented.
    ///
    /// All drawing happens off-screen, so the erase/redraw steps are never
    /// visible; [`Desktop::present`] copies the finished rectangle to the
    /// framebuffer in one pass.
    pub fn render_damage(&mut self, buf: &mut [u8], mx: usize, my: usize) -> bool {
        let damage = self.dirty.take();
        let cursor_moved = !self.cursor_active
            || self.cursor_x != mx.min(self.width.saturating_sub(1))
            || self.cursor_y != my.min(self.height.saturating_sub(1));
        if damage.is_none() && !cursor_moved {
            return false;
        }

        let mut region = None;
        if let Some(damage) = damage {
            self.restore_cursor(buf);
            self.clip = damage;
            self.draw_background(buf);

            let active = self.active_window();
            for &idx in self.z_order.iter() {
                if self.windows[idx].open {
                    self.draw_window(buf, idx, active == Some(idx));
                }
            }
            if self.menu_open {
                self.draw_menu(buf);
            }
            if let Some(snap) = self.snap {
                self.draw_snap_preview(buf, snap);
            }
            if self.switcher.is_some() {
                self.draw_switcher(buf);
            }
            self.draw_taskbar(buf, active);
            if self.power_menu {
                self.draw_power_dialog(buf);
            }
            if self.ctx.is_some() {
                self.draw_ctx(buf);
            }

            self.clip = self.screen_rect();
            region = Some(damage);
        }

        let before = self.cursor_rect();
        self.draw_cursor(buf, mx, my);
        let after = self.cursor_rect();
        let cursor_region = match (before, after) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let region = match (region, cursor_region) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        match region {
            Some(rect) => {
                self.present = rect;
                true
            }
            None => false,
        }
    }

    /// Copy the last repainted region from the back buffer to the screen.
    pub fn present(&self, dst: &mut [u8], src: &[u8]) {
        if self.bpp == 0 {
            return;
        }
        let Some(area) = self.present.intersect(self.screen_rect()) else {
            return;
        };
        let x0 = area.x.max(0) as usize;
        let y0 = area.y.max(0) as usize;
        let bytes = area.w * self.bpp;
        let y1 = (y0 + area.h).min(self.height);
        for y in y0..y1 {
            let start = (y * self.stride + x0) * self.bpp;
            let end = start + bytes;
            if end <= dst.len() && end <= src.len() {
                dst[start..end].copy_from_slice(&src[start..end]);
            }
        }
    }

    /// Bounding box of the cursor's saved pixels, if it is currently drawn.
    fn cursor_rect(&self) -> Option<Rect> {
        if !self.cursor_active || self.cursor_saved_w == 0 || self.cursor_saved_h == 0 {
            return None;
        }
        Some(Rect {
            x: self.cursor_x as isize,
            y: self.cursor_y as isize,
            w: self.cursor_saved_w,
            h: self.cursor_saved_h,
        })
    }

    // ------------------------------------------------------------------
    // Terminal and in-memory package manager
    // ------------------------------------------------------------------

    fn terminal_content_rect(&self) -> Rect {
        let window = self.windows[WIN_TERMINAL];
        Rect {
            x: window.x + 1,
            y: window.y + TITLEBAR_H as isize,
            w: window.w.saturating_sub(2),
            h: window.h.saturating_sub(TITLEBAR_H + 1),
        }
    }

    /// Windows-style prompt for the current directory, e.g. `C:\home\user>`.
    fn term_prompt(&self, out: &mut [u8]) -> usize {
        let mut len = 0usize;
        if out.len() < 6 {
            return 0;
        }
        out[len] = b'c';
        len += 1;
        out[len] = b':';
        len += 1;
        let bytes = self.cwd.as_bytes();
        if bytes.first() != Some(&b'/') {
            out[len] = b'\\';
            len += 1;
        }
        for &byte in bytes {
            if len + 2 >= out.len() {
                break;
            }
            out[len] = if byte == b'/' { b'\\' } else { byte };
            len += 1;
        }
        if len == 2 {
            out[len] = b'\\';
            len += 1;
        }
        out[len] = b'>';
        len += 1;
        len
    }

    /// Number of history rows above the input line.
    fn term_rows(&self) -> usize {
        let content = self.terminal_content_rect();
        (((content.h.saturating_sub(12)) / TERM_LINE_H).max(1)).saturating_sub(1)
    }

    fn term_max_scroll(&self) -> usize {
        self.terminal_count.saturating_sub(self.term_rows())
    }

    fn term_scroll_to(&mut self, scroll: usize) {
        let clamped = scroll.min(self.term_max_scroll());
        if clamped != self.terminal_scroll {
            self.terminal_scroll = clamped;
            self.damage(self.terminal_content_rect());
        }
    }

    fn term_scroll_by(&mut self, delta: isize) {
        let next = (self.terminal_scroll as isize + delta).max(0) as usize;
        self.term_scroll_to(next);
    }

    fn term_scrollbar_rects(&self) -> (Rect, Rect, Rect) {
        let content = self.terminal_content_rect();
        let width = TERM_SCROLLBAR_W;
        let x = content.x + content.w as isize - width as isize;
        let up = Rect {
            x,
            y: content.y,
            w: width,
            h: width,
        };
        let down = Rect {
            x,
            y: content.y + content.h as isize - width as isize,
            w: width,
            h: width,
        };
        let track = Rect {
            x,
            y: content.y + width as isize,
            w: width,
            h: content.h.saturating_sub(width * 2),
        };
        (up, down, track)
    }

    fn term_thumb_rect(&self) -> Rect {
        let (_, _, track) = self.term_scrollbar_rects();
        let rows = self.term_rows().max(1);
        let total = self.terminal_count.max(1);
        let max_scroll = self.term_max_scroll();
        let height = ((track.h * rows) / total).max(22).min(track.h);
        let travel = track.h.saturating_sub(height);
        let scroll = self.terminal_scroll.min(max_scroll);
        let position = if max_scroll == 0 {
            travel
        } else {
            (max_scroll - scroll) * travel / max_scroll
        };
        Rect {
            x: track.x,
            y: track.y + position as isize,
            w: track.w,
            h: height,
        }
    }

    fn term_scrollbar_hit(&self, mx: usize, my: usize) -> Option<TermScrollHit> {
        let (up, down, track) = self.term_scrollbar_rects();
        if up.contains(mx, my) {
            return Some(TermScrollHit::Up);
        }
        if down.contains(mx, my) {
            return Some(TermScrollHit::Down);
        }
        if !track.contains(mx, my) {
            return None;
        }
        let thumb = self.term_thumb_rect();
        if thumb.contains(mx, my) {
            return Some(TermScrollHit::Thumb);
        }
        if (my as isize) < thumb.y {
            Some(TermScrollHit::PageUp)
        } else {
            Some(TermScrollHit::PageDown)
        }
    }

    /// Append bytes to the capture buffer, verbatim. Returns false when no
    /// capture is active (the caller should draw to the screen instead).
    fn term_capture_raw(&mut self, bytes: &[u8]) -> bool {
        match self.term_capture.as_mut() {
            Some(buffer) => {
                buffer.extend_from_slice(bytes);
                true
            }
            None => false,
        }
    }

    /// Append one raw history line without wrapping.
    fn term_push_raw(&mut self, bytes: &[u8]) {
        if self.term_capture_raw(bytes) {
            // Line-oriented output: one captured line per call.
            if let Some(buffer) = self.term_capture.as_mut() {
                buffer.push(b'\n');
            }
            return;
        }
        let len = bytes.len().min(TERM_COLS);
        let index = if self.terminal_count < TERM_HISTORY {
            let index = (self.terminal_start + self.terminal_count) % TERM_HISTORY;
            self.terminal_count += 1;
            index
        } else {
            let index = self.terminal_start;
            self.terminal_start = (self.terminal_start + 1) % TERM_HISTORY;
            index
        };
        self.terminal_lines[index][..len].copy_from_slice(&bytes[..len]);
        self.terminal_lens[index] = len as u8;
    }

    /// Append text, wrapping at the terminal width so long messages (errors,
    /// help, package lists) are never silently truncated. Captured output
    /// (pipes, redirection) is written verbatim: files must not inherit the
    /// window width.
    fn term_push_bytes(&mut self, bytes: &[u8]) {
        if self.term_capture.is_some() {
            self.term_push_raw(bytes);
            return;
        }
        let mut rest = bytes;
        while rest.len() > TERM_COLS {
            // Prefer a space break near the right margin, otherwise split.
            let window = &rest[..TERM_COLS];
            let mut cut = TERM_COLS;
            if let Some(pos) = window.iter().rposition(|&b| b == b' ') {
                if pos > TERM_COLS / 2 {
                    cut = pos;
                }
            }
            self.term_push_raw(&rest[..cut]);
            rest = &rest[cut..];
            while rest.first() == Some(&b' ') {
                rest = &rest[1..];
            }
        }
        self.term_push_raw(rest);
    }

    fn term_push_line(&mut self, text: &str) {
        if text.starts_with("error") || text.starts_with("usage:") {
            self.term_status = false;
        }
        self.term_push_bytes(text.as_bytes());
    }

    fn term_push_parts(&mut self, parts: &[&str]) {
        if parts
            .first()
            .is_some_and(|part| part.starts_with("error") || part.starts_with("usage:"))
        {
            self.term_status = false;
        }
        let mut buffer = [0u8; TERM_COLS * 3];
        let mut len = 0;
        for part in parts {
            let bytes = part.as_bytes();
            let take = (buffer.len() - len).min(bytes.len());
            buffer[len..len + take].copy_from_slice(&bytes[..take]);
            len += take;
        }
        self.term_push_bytes(&buffer[..len]);
    }

    fn term_line(&self, visible: usize) -> &[u8] {
        let index = (self.terminal_start + visible) % TERM_HISTORY;
        &self.terminal_lines[index][..self.terminal_lens[index] as usize]
    }

    fn term_clear(&mut self) {
        self.terminal_start = 0;
        self.terminal_count = 0;
        self.terminal_scroll = 0;
    }

    /// Ctrl+C: abandon the current input line and echo the cancelled command.
    fn term_cancel(&mut self) {
        let len = self.terminal_input_len;
        if len > 0 {
            let mut line = [0u8; 192];
            let mut line_len = self.term_prompt(&mut line);
            let take = len.min(line.len() - line_len);
            line[line_len..line_len + take]
                .copy_from_slice(&self.terminal_input[..take]);
            line_len += take;
            for byte in b"^c" {
                if line_len < line.len() {
                    line[line_len] = *byte;
                    line_len += 1;
                }
            }
            self.term_push_bytes(&line[..line_len]);
        }
        self.terminal_input_len = 0;
        self.terminal_cursor = 0;
        self.terminal_history_pos = self.terminal_history_count;
        self.terminal_scroll = 0;
    }

    // ------------------------------------------------------------------
    // Command line editing
    // ------------------------------------------------------------------

    fn term_replace_input(&mut self, data: &[u8], cursor: usize) {
        let len = data.len().min(TERM_INPUT_MAX);
        self.terminal_input[..len].copy_from_slice(&data[..len]);
        self.terminal_input_len = len;
        self.terminal_cursor = cursor.min(len);
    }

    fn term_insert(&mut self, byte: u8) {
        if self.terminal_input_len >= TERM_INPUT_MAX {
            return;
        }
        let cursor = self.terminal_cursor.min(self.terminal_input_len);
        let mut index = self.terminal_input_len;
        while index > cursor {
            self.terminal_input[index] = self.terminal_input[index - 1];
            index -= 1;
        }
        self.terminal_input[cursor] = byte;
        self.terminal_input_len += 1;
        self.terminal_cursor = cursor + 1;
    }

    /// Paste the shared clipboard into the input line. The line is a single
    /// row, so newlines and tabs arrive as spaces and control bytes are
    /// dropped. This is what makes the editor's clipboard shared: text copied
    /// there can be run here.
    fn term_paste(&mut self) {
        let text = self.clipboard.clone();
        if text.is_empty() {
            return;
        }
        let mut pasted = 0usize;
        for byte in text.bytes() {
            if self.terminal_input_len >= TERM_INPUT_MAX {
                break;
            }
            let byte = if byte == b'\n' || byte == b'\r' || byte == b'\t' {
                b' '
            } else {
                byte
            };
            if !((0x20..0x7F).contains(&byte) || byte >= 0xA0) {
                continue;
            }
            self.term_insert(byte);
            pasted += 1;
        }
        if pasted > 0 {
            crate::serial_println!("TERM: pasted {} bytes", pasted);
        }
    }

    fn term_backspace(&mut self) {        let cursor = self.terminal_cursor.min(self.terminal_input_len);
        if cursor == 0 {
            return;
        }
        let mut index = cursor - 1;
        while index + 1 < self.terminal_input_len {
            self.terminal_input[index] = self.terminal_input[index + 1];
            index += 1;
        }
        self.terminal_input_len -= 1;
        self.terminal_cursor = cursor - 1;
    }

    /// Delete one word: backwards for Ctrl+Backspace, forwards for
    /// Ctrl+Delete. Spaces next to the caret are consumed as well.
    fn term_delete_word(&mut self, forward: bool) {
        let cursor = self.terminal_cursor.min(self.terminal_input_len);
        let (from, to) = if forward {
            let mut end = cursor;
            while end < self.terminal_input_len && self.terminal_input[end] == b' ' {
                end += 1;
            }
            while end < self.terminal_input_len && self.terminal_input[end] != b' ' {
                end += 1;
            }
            (cursor, end)
        } else {
            let mut start = cursor;
            while start > 0 && self.terminal_input[start - 1] == b' ' {
                start -= 1;
            }
            while start > 0 && self.terminal_input[start - 1] != b' ' {
                start -= 1;
            }
            (start, cursor)
        };
        if from >= to {
            return;
        }
        let removed = to - from;
        let mut index = to;
        while index < self.terminal_input_len {
            self.terminal_input[index - removed] = self.terminal_input[index];
            index += 1;
        }
        self.terminal_input_len -= removed;
        self.terminal_cursor = from;
    }

    fn term_delete(&mut self) {
        let cursor = self.terminal_cursor.min(self.terminal_input_len);
        if cursor >= self.terminal_input_len {
            return;
        }
        let mut index = cursor;
        while index + 1 < self.terminal_input_len {
            self.terminal_input[index] = self.terminal_input[index + 1];
            index += 1;
        }
        self.terminal_input_len -= 1;
    }

    /// Tab completion for command names and file paths.
    fn term_complete(&mut self) {
        let cursor = self.terminal_cursor.min(self.terminal_input_len);
        let space = self.terminal_input[..cursor]
            .iter()
            .rposition(|byte| *byte == b' ');
        if let Some(space) = space {
            self.term_complete_path(space + 1);
            return;
        }

        let prefix = &self.terminal_input[..cursor];
        let mut found: Option<&'static str> = None;
        let mut count = 0usize;
        let mut matches = Vec::new();
        for command in TERM_COMMANDS {
            if command.as_bytes().len() >= prefix.len()
                && command.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix)
            {
                count += 1;
                found = Some(command);
                matches.push(command);
            }
        }
        if count == 1 {
            if let Some(command) = found {
                let mut text = String::from(command);
                text.push(' ');
                self.term_replace_input(text.as_bytes(), text.len());
            }
        } else if count > 1 {
            let mut line = String::new();
            for command in matches {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(command);
            }
            self.term_push_line(&line);
        }
    }

    fn term_complete_path(&mut self, token_start: usize) {
        let cursor = self.terminal_cursor.min(self.terminal_input_len);
        let token = &self.terminal_input[token_start..cursor];
        let text = core::str::from_utf8(token).unwrap_or("").to_string();
        let (dir_part, stem) = match text.rfind('/') {
            Some(index) => (&text[..index + 1], &text[index + 1..]),
            None => ("", text.as_str()),
        };
        let search_dir = if dir_part.is_empty() {
            self.cwd.clone()
        } else {
            self.term_path(dir_part)
        };
        let Ok(entries) = vfs::list(&search_dir) else {
            return;
        };
        let mut best: Option<(String, bool)> = None;
        let mut count = 0usize;
        for entry in entries {
            if entry.name.len() < stem.len()
                || !entry.name.as_bytes()[..stem.len()].eq_ignore_ascii_case(stem.as_bytes())
            {
                continue;
            }
            count += 1;
            best = Some((entry.name.clone(), entry.is_dir));
        }
        match (count, best) {
            (1, Some((name, is_dir))) => {
                let mut text = String::new();
                text.push_str(dir_part);
                text.push_str(&name);
                if is_dir {
                    text.push('/');
                }
                let mut data = [0u8; TERM_INPUT_MAX];
                let keep = token_start.min(TERM_INPUT_MAX);
                data[..keep].copy_from_slice(&self.terminal_input[..keep]);
                let add = text.len().min(TERM_INPUT_MAX - keep);
                data[keep..keep + add].copy_from_slice(&text.as_bytes()[..add]);
                self.term_replace_input(&data[..keep + add], keep + add);
            }
            (0, _) => {}
            (_, _) => {
                let Ok(entries) = vfs::list(&search_dir) else {
                    return;
                };
                let mut line = String::new();
                for entry in entries {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(&entry.name);
                    if entry.is_dir {
                        line.push('/');
                    }
                }
                self.term_push_line(&line);
            }
        }
    }

    fn term_history_add_bytes(&mut self, text: &[u8]) {
        let len = text.len().min(TERM_INPUT_MAX);
        let index = if self.terminal_history_count < TERM_HISTORY_MAX {
            let index = self.terminal_history_count;
            self.terminal_history_count += 1;
            index
        } else {
            for slot in 0..TERM_HISTORY_MAX - 1 {
                self.terminal_history[slot] = self.terminal_history[slot + 1];
                self.terminal_history_lens[slot] = self.terminal_history_lens[slot + 1];
            }
            TERM_HISTORY_MAX - 1
        };
        self.terminal_history[index][..len].copy_from_slice(&text[..len]);
        self.terminal_history_lens[index] = len as u8;
        self.terminal_history_pos = self.terminal_history_count;
    }

    fn term_history_load(&mut self, index: usize) {
        let len = self.terminal_history_lens[index] as usize;
        self.terminal_input[..len].copy_from_slice(&self.terminal_history[index][..len]);
        self.terminal_input_len = len;
        self.terminal_cursor = len;
    }

    fn term_history_up(&mut self) {
        if self.terminal_history_count == 0 {
            return;
        }
        if self.terminal_history_pos > 0 {
            self.terminal_history_pos -= 1;
        }
        let index = self.terminal_history_pos.min(self.terminal_history_count - 1);
        self.term_history_load(index);
    }

    fn term_history_down(&mut self) {
        if self.terminal_history_pos >= self.terminal_history_count {
            return;
        }
        self.terminal_history_pos += 1;
        if self.terminal_history_pos == self.terminal_history_count {
            self.terminal_input_len = 0;
        } else {
            self.term_history_load(self.terminal_history_pos);
        }
    }

    /// Route one decoded key to the focused window.
    pub fn on_key(&mut self, key: u8) -> bool {
        // The task switcher owns the keyboard while its overlay is up.
        match key {
            keyboard::KEY_ALT_TAB => {
                self.switcher_cycle(true);
                return true;
            }
            keyboard::KEY_ALT_SHIFT_TAB => {
                self.switcher_cycle(false);
                return true;
            }
            keyboard::KEY_ALT_RELEASE => {
                self.switcher_commit();
                return true;
            }
            keyboard::KEY_ALT_SPACE => {
                if let Some(idx) = self.active_window() {
                    let window = self.windows[idx];
                    let mx = (window.x + 20).max(0) as usize;
                    let my = (window.y + 34).max(0) as usize;
                    self.window_context_menu(idx, mx, my);
                    return true;
                }
                return false;
            }
            keyboard::KEY_ALT_F4 => {
                if let Some(idx) = self.active_window() {
                    self.close_window(idx);
                    return true;
                }
                return false;
            }
            _ => {}
        }
        if self.switcher.is_some() {
            if key == keyboard::KEY_ESCAPE {
                self.switcher_cancel();
                return true;
            }
            // Any other key dismisses the overlay and is then ignored.
            self.switcher_cancel();
            return false;
        }

        // A context menu is modal: arrows and Enter work, anything else
        // dismisses it first.
        if self.ctx.is_some() {
            if self.ctx_key(key) {
                return true;
            }
            self.ctx = None;
            self.damage(self.screen_rect());
        }

        if self.power_menu {
            if key == keyboard::KEY_ESCAPE {
                self.power_menu = false;
                self.damage(self.screen_rect());
                return true;
            }
            return false;
        }

        if self.menu_open {
            return self.menu_key(key);
        }

        let active = self.active_window();
        if let Some(index) = active {
            self.proc_tick(index);
        }

        if self.fm_prompt.is_some()
            && self.windows[WIN_FM].open
            && active == Some(WIN_FM)
        {
            return self.fm_prompt_key(key);
        }

        if self.windows[WIN_FM].open && active == Some(WIN_FM) && self.fm_key(key) {
            return true;
        }

        if self.windows[WIN_BROWSER].open
            && active == Some(WIN_BROWSER)
            && self.browser_key(key)
        {
            return true;
        }

        if self.windows[WIN_NOTES].open
            && active == Some(WIN_NOTES)
            && self.editor_key(key)
        {
            return true;
        }

        if !self.windows[WIN_TERMINAL].open || active != Some(WIN_TERMINAL) {
            return false;
        }

        match key {
            keyboard::KEY_CTRL_C => self.term_cancel(),
            keyboard::KEY_CTRL_L => self.term_clear(),
            keyboard::KEY_CTRL_V => self.term_paste(),
            keyboard::KEY_ENTER => self.term_execute(),
            keyboard::KEY_BACKSPACE => self.term_backspace(),
            keyboard::KEY_DELETE => self.term_delete(),
            keyboard::KEY_CTRL_BACKSPACE => self.term_delete_word(false),
            keyboard::KEY_CTRL_DELETE => self.term_delete_word(true),
            keyboard::KEY_LEFT => {
                if self.terminal_cursor > 0 {
                    self.terminal_cursor -= 1;
                }
            }
            keyboard::KEY_RIGHT => {
                if self.terminal_cursor < self.terminal_input_len {
                    self.terminal_cursor += 1;
                }
            }
            keyboard::KEY_UP => self.term_history_up(),
            keyboard::KEY_DOWN => self.term_history_down(),
            keyboard::KEY_PAGE_UP => {
                let rows = self.term_rows() as isize;
                self.term_scroll_by(rows);
            }
            keyboard::KEY_PAGE_DOWN => {
                let rows = self.term_rows() as isize;
                self.term_scroll_by(-rows);
            }
            keyboard::KEY_HOME => self.terminal_cursor = 0,
            keyboard::KEY_END => self.terminal_cursor = self.terminal_input_len,
            keyboard::KEY_ESCAPE => {
                self.terminal_input_len = 0;
                self.terminal_cursor = 0;
                self.terminal_history_pos = self.terminal_history_count;
            }
            keyboard::KEY_TAB => self.term_complete(),
            byte if (0x20..0x7F).contains(&byte) || byte >= 0xA0 => {
                self.term_insert(byte);
                self.terminal_history_pos = self.terminal_history_count;
                self.terminal_scroll = 0;
            }
            _ => return false,
        }

        self.damage(self.terminal_content_rect());
        true
    }

    fn term_execute(&mut self) {
        let len = self.terminal_input_len;
        let mut text_buffer = [0u8; TERM_INPUT_MAX];
        text_buffer[..len].copy_from_slice(&self.terminal_input[..len]);
        self.terminal_input_len = 0;
        self.terminal_cursor = 0;
        self.terminal_scroll = 0;

        // Commands are ASCII, but arguments may carry Latin-2 accents, so the
        // line is handled as bytes and only the command word is decoded.
        let mut start = 0usize;
        while start < len && text_buffer[start].is_ascii_whitespace() {
            start += 1;
        }
        let mut end = len;
        while end > start && text_buffer[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let typed = &text_buffer[start..end];

        // History expansion: `!!` repeats the last line, `!n` line number n.
        let expanded = self.term_expand_history(typed);
        let command: &[u8] = expanded.as_deref().unwrap_or(typed);

        // Echo the prompt and the typed command, like the Windows console.
        let mut line = [0u8; 192];
        let mut line_len = self.term_prompt(&mut line);
        let take = command.len().min(line.len() - line_len);
        line[line_len..line_len + take].copy_from_slice(&command[..take]);
        line_len += take;
        self.term_push_bytes(&line[..line_len]);

        if command.is_empty() {
            self.terminal_history_pos = self.terminal_history_count;
            return;
        }

        self.term_history_add_bytes(command);
        self.term_status = true;
        self.term_line_run(command);
    }

    /// `!!` or `!n` against the command history.
    fn term_expand_history(&self, typed: &[u8]) -> Option<Vec<u8>> {
        if typed.first() != Some(&b'!') || self.terminal_history_count == 0 {
            return None;
        }
        let index = if typed.len() == 1 || typed == &b"!!"[..] {
            self.terminal_history_count - 1
        } else {
            let digits = &typed[1..];
            if !digits.iter().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let mut number = 0usize;
            for byte in digits {
                number = number * 10 + (*byte - b'0') as usize;
            }
            if number == 0 || number > self.terminal_history_count {
                return None;
            }
            number - 1
        };
        let len = self.terminal_history_lens[index] as usize;
        Some(self.terminal_history[index][..len].to_vec())
    }

    /// Split a line on `;` and `&&`; a chained `&&` stage only runs after the
    /// previous one succeeded.
    fn term_line_run(&mut self, line: &[u8]) {
        let mut segments: Vec<(&[u8], bool)> = Vec::new();
        let mut start = 0usize;
        let mut require_ok = false;
        let mut index = 0usize;
        while index < line.len() {
            let chained = line[index] == b'&' && line.get(index + 1) == Some(&b'&');
            let sequential = line[index] == b';';
            if chained || sequential {
                segments.push((trim_bytes(&line[start..index]), require_ok));
                start = index + if chained { 2 } else { 1 };
                require_ok = chained;
            }
            index += 1;
        }
        segments.push((trim_bytes(&line[start..]), require_ok));

        let mut ok = self.term_status;
        for (segment, needs_ok) in segments {
            if segment.is_empty() || (needs_ok && !ok) {
                continue;
            }
            self.term_status = true;
            let expanded = self.term_expand(segment);
            self.term_run(&expanded);
            ok = self.term_status;
        }
        self.term_status = ok;
    }

    /// Substitute `$name` and expand `*` / `?` globs in the arguments.
    fn term_expand(&self, typed: &[u8]) -> Vec<u8> {
        let mut with_vars: Vec<u8> = Vec::with_capacity(typed.len());
        let mut index = 0usize;
        while index < typed.len() {
            if typed[index] != b'$' {
                with_vars.push(typed[index]);
                index += 1;
                continue;
            }
            let mut end = index + 1;
            while end < typed.len()
                && (typed[end].is_ascii_alphanumeric() || typed[end] == b'_')
            {
                end += 1;
            }
            if end == index + 1 {
                with_vars.push(b'$');
                index += 1;
                continue;
            }
            let name = String::from_utf8_lossy(&typed[index + 1..end]).into_owned();
            if let Some(value) = self.term_var(&name) {
                with_vars.extend_from_slice(value.as_bytes());
            }
            index = end;
        }

        let mut result: Vec<u8> = Vec::with_capacity(with_vars.len());
        let mut start = 0usize;
        let mut index = 0usize;
        while index <= with_vars.len() {
            if index == with_vars.len() || with_vars[index] == b' ' {
                let word = &with_vars[start..index];
                if !word.is_empty() {
                    if !result.is_empty() {
                        result.push(b' ');
                    }
                    self.term_glob_word(word, &mut result);
                }
                start = index + 1;
            }
            index += 1;
        }
        result
    }

    /// Replace one pattern word with its VFS matches, or keep it as typed.
    fn term_glob_word(&self, word: &[u8], out: &mut Vec<u8>) {
        if !word.iter().any(|byte| *byte == b'*' || *byte == b'?') {
            out.extend_from_slice(word);
            return;
        }
        let text = String::from_utf8_lossy(word).into_owned();
        let (prefix, pattern) = match text.rfind('/') {
            Some(index) => (&text[..index + 1], &text[index + 1..]),
            None => ("", text.as_str()),
        };
        let dir = if prefix.is_empty() {
            self.cwd.clone()
        } else {
            self.term_path(prefix)
        };
        let Ok(entries) = vfs::list(&dir) else {
            out.extend_from_slice(word);
            return;
        };
        let mut matches: Vec<String> = Vec::new();
        for entry in entries {
            if glob_match(pattern, &entry.name) {
                matches.push(entry.name);
            }
        }
        crate::serial_println!("TERM: glob {} {} matches", pattern, matches.len());
        if matches.is_empty() {
            out.extend_from_slice(word);
            return;
        }
        for (position, name) in matches.iter().enumerate() {
            if position > 0 {
                out.push(b' ');
            }
            out.extend_from_slice(prefix.as_bytes());
            out.extend_from_slice(name.as_bytes());
        }
    }

    /// Value of a shell variable, with a few built-ins.
    fn term_var(&self, name: &str) -> Option<String> {
        let key = name.to_ascii_lowercase();
        match key.as_str() {
            "pwd" | "cwd" => return Some(self.cwd.clone()),
            "home" => return Some(String::from("/home/user")),
            "user" | "username" => return Some(String::from("user")),
            "shell" => return Some(String::from("/usr/bin/sh")),
            "path" => return Some(String::from("/usr/bin:/bin")),
            _ => {}
        }
        self.term_vars.get(&key).cloned()
    }

    fn term_set(&mut self, argument: &str) {
        if argument.trim().is_empty() {
            let pairs: Vec<(String, String)> = self
                .term_vars
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if pairs.is_empty() {
                self.term_push_line("(no variables set)");
            }
            for (key, value) in pairs {
                let line = format!("{}={}", key, value);
                self.term_push_line(&line);
            }
            return;
        }
        let Some((name, value)) = argument.split_once('=') else {
            self.term_push_line("error: usage: set name=value");
            return;
        };
        let name = name.trim();
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            self.term_push_line("error: invalid variable name");
            return;
        }
        let key = name.to_ascii_lowercase();
        self.term_vars.insert(key.clone(), value.trim().to_string());
        crate::serial_println!("TERM: set {}", key);
    }

    fn term_unset(&mut self, argument: &str) {
        let name = argument.trim().to_ascii_lowercase();
        if name.is_empty() {
            self.term_push_line("usage: unset <name>");
            return;
        }
        if self.term_vars.remove(&name).is_some() {
            crate::serial_println!("TERM: unset {}", name);
        } else {
            self.term_push_parts(&["error: ", "no such variable: ", &name]);
        }
    }

    /// Run a `.sh` script: one command line per row, `#` starts a comment.
    fn term_run_script(&mut self, path: &str) -> bool {
        if self.term_script_depth >= 4 {
            self.term_push_line("error: scripts nested too deep");
            return true;
        }
        let data = match vfs::read_file(path) {
            Ok(data) => data,
            Err(error) => {
                self.term_push_parts(&["error: ", error.message()]);
                return true;
            }
        };
        crate::serial_println!("TERM: script {} {} bytes", path, data.len());
        self.term_script_depth += 1;
        for line in data.split(|byte| *byte == b'\n') {
            let mut line = line;
            while line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            let trimmed = trim_bytes(line);
            if trimmed.is_empty() || trimmed[0] == b'#' {
                continue;
            }
            self.term_line_run(trimmed);
        }
        self.term_script_depth -= 1;
        true
    }

    /// Run one command line, honouring `|` pipes and `>` / `>>` redirection.
    fn term_run(&mut self, typed: &[u8]) {
        // Redirection first: everything before `>` is the pipeline.
        let mut command = typed;
        let mut redirect: Option<(bool, String)> = None;
        if let Some(position) = typed.iter().position(|byte| *byte == b'>') {
            let mut append = false;
            let mut name_start = position + 1;
            if typed.get(name_start) == Some(&b'>') {
                append = true;
                name_start += 1;
            }
            let target = trim_bytes(&typed[name_start..]);
            let word_end = target
                .iter()
                .position(|byte| byte.is_ascii_whitespace())
                .unwrap_or(target.len());
            if word_end == 0 {
                self.term_push_line("error: missing redirect target");
                return;
            }
            let name = String::from_utf8_lossy(&target[..word_end]).into_owned();
            redirect = Some((append, name));
            command = trim_bytes(&typed[..position]);
        }

        let mut stages: Vec<&[u8]> = Vec::new();
        let mut stage_start = 0usize;
        for index in 0..=command.len() {
            if index == command.len() || command[index] == b'|' {
                let stage = trim_bytes(&command[stage_start..index]);
                if stage.is_empty() {
                    self.term_push_line("error: empty command in pipeline");
                    return;
                }
                stages.push(stage);
                stage_start = index + 1;
            }
        }

        let mut produced: Vec<u8> = Vec::new();
        let mut input: Option<Vec<u8>> = None;
        if stages.len() > 1 {
            crate::serial_println!("TERM: pipeline {} stages", stages.len());
        }
        for (index, stage) in stages.iter().enumerate() {
            let last = index + 1 == stages.len();
            self.term_stdin = input.take();
            self.term_capture = if !last || redirect.is_some() {
                Some(Vec::new())
            } else {
                None
            };
            self.term_dispatch(stage);
            self.term_stdin = None;
            produced = self.term_capture.take().unwrap_or_default();
            if !last {
                input = Some(produced.clone());
            }
        }

        let Some((append, name)) = redirect else {
            return;
        };
        let path = self.term_path(&name);
        if vfs::is_dir(&path) {
            crate::serial_println!("TERM: redirect failed {} is a directory", path);
            self.term_push_line("error: cannot redirect to a directory");
            return;
        }
        let mut data = produced;
        if append {
            if let Ok(existing) = vfs::read_file(&path) {
                let mut merged = existing;
                merged.extend_from_slice(&data);
                data = merged;
            }
        }
        if let Err(error) = vfs::write_file(&path, &data) {
            self.term_push_parts(&["error: ", error.message()]);
        } else {
            crate::serial_println!("TERM: redirect {} {} bytes", path, data.len());
        }
    }

    fn term_dispatch(&mut self, typed: &[u8]) {
        let space = typed.iter().position(|byte| *byte == b' ');
        let (command_bytes, argument) = match space {
            Some(index) => {
                let mut rest = &typed[index + 1..];
                while rest.first() == Some(&b' ') {
                    rest = &rest[1..];
                }
                (&typed[..index], rest)
            }
            None => (typed, &typed[typed.len()..]),
        };
        let mut command_text = String::with_capacity(command_bytes.len());
        for byte in command_bytes {
            command_text.push(byte.to_ascii_lowercase() as char);
        }
        let full_text = core::str::from_utf8(typed).unwrap_or("");
        let argument_bytes = argument;
        let argument_text = core::str::from_utf8(argument_bytes).unwrap_or("");
        let argument = argument_text;

        match command_text.as_str() {
            "help" | "?" => {
                if argument.is_empty() {
                    self.term_help();
                } else {
                    self.term_help_command(argument);
                }
            }
            "ls" | "dir" => self.term_ls(argument),
            "cd" | "chdir" => self.term_cd(argument),
            "pwd" => self.term_pwd(),
            "cat" | "type" => self.term_cat(argument),
            "mkdir" | "md" => self.term_mkdir(argument),
            "rm" | "del" | "erase" | "rd" | "rmdir" => self.term_rm(argument),
            "mv" | "move" | "rename" => self.term_move(argument),
            "cp" | "copy" => self.term_copy(argument),
            "edit" | "notepad" | "nano" => self.term_edit(argument),
            "set" => self.term_set(argument),
            "unset" => self.term_unset(argument),
            "sh" | "source" | "run" | "script" => {
                if argument.is_empty() {
                    self.term_push_line("usage: sh <script.sh>");
                } else {
                    let path = self.term_path(argument);
                    self.term_run_script(&path);
                }
            }
            "echo" => self.term_push_bytes(argument_bytes),
            "fm" | "files" | "explorer" => self.term_fm(argument),
            "firefox" => self.term_firefox(argument),
            "list" => self.term_list(),
            "install" => self.term_install(argument),
            "remove" | "uninstall" => self.term_remove(argument),
            "launch" | "open" | "start" => self.term_launch(argument),
            "packages" => self.term_packages(),
            "pacman" => self.term_pacman(full_text),
            "ping" => self.term_ping(argument),
            "ipconfig" | "ifconfig" => self.term_ipconfig(),
            "ver" => self.term_ver(),
            "whoami" => self.term_whoami(),
            "uptime" => self.term_uptime(),
            "ps" => self.term_ps(),
            "kill" => self.term_kill(argument),
            "free" | "mem" => self.term_free(),
            "users" => self.term_users(),
            "su" => self.term_su(argument),
            "tasklist" => self.term_tasklist(),
            "history" | "doskey" => self.term_history_list(),
            "apps" => self.term_apps(),
            "about" => self.term_about(),
            "keyb" | "keyboard" => self.term_keyb(argument),
            "save" | "sync" => self.term_save(),
            "chmod" => self.term_chmod(argument),
            "touch" => self.term_touch(argument),
            "stat" => self.term_stat(argument),
            "df" => self.term_df(),
            "du" => self.term_du(argument),
            "tree" => self.term_tree(argument),
            "hostname" => self.term_hostname(),
            "uname" => self.term_uname(),
            "env" => self.term_env(),
            "man" => self.term_help_command(argument),
            "head" => self.term_head(argument, false),
            "tail" => self.term_head(argument, true),
            "wc" => self.term_wc(argument),
            "grep" => self.term_grep(argument),
            "reboot" => self.term_reboot(),
            "cls" | "clear" => self.term_clear(),
            "exit" | "logout" => self.term_close(),
            _ => {
                if command_text.ends_with(".sh") {
                    let path = self.term_path(&command_text);
                    self.term_run_script(&path);
                } else {
                    self.term_push_line("error: unknown command. type 'help'.");
                }
            }
        }
    }

    fn term_help(&mut self) {
        self.term_push_line("commands (help <cmd> for detail):");
        self.term_push_line("dir [path]     list files (also ls)");
        self.term_push_line("cd <path>      change directory");
        self.term_push_line("pwd            print working dir");
        self.term_push_line("type <file>    print a file (also cat)");
        self.term_push_line("md <dir>       create directory");
        self.term_push_line("del <path>     delete file/dir (del -r for trees)");
        self.term_push_line("mv <src> <dst> move or rename");
        self.term_push_line("cp <src> <dst> copy a file or folder");
        self.term_push_line("edit [file]    text editor (ctrl+s saves)");
        self.term_push_line("set name=val   shell variable ($name expands)");
        self.term_push_line("sh <script>    run a .sh script line by line");
        self.term_push_line("cmd1 && cmd2   run cmd2 only if cmd1 worked (; always)");
        self.term_push_line("*.txt          wildcard expands from the cwd");
        self.term_push_line("echo <text>    print text");
        self.term_push_line("files [path]   open file manager");
        self.term_push_line("firefox [url]  web browser");
        self.term_push_line("start <app>    launch an app");
        self.term_push_line("pacman -h      package help");
        self.term_push_line("pacman -q      list packages");
        self.term_push_line("pacman -s <p>  install package");
        self.term_push_line("pacman -r <p>  remove package");
        self.term_push_line("pacman -sy     sync repository");
        self.term_push_line("ping <host>    ping a host");
        self.term_push_line("ipconfig       show network setup");
        self.term_push_line("ver            show os version");
        self.term_push_line("whoami         show current user");
        self.term_push_line("uptime         time since boot");
        self.term_push_line("tasklist       list open windows");
        self.term_push_line("ps             process table (pid, cpu, mem)");
        self.term_push_line("kill <pid>     stop a process");
        self.term_push_line("free           heap usage");
        self.term_push_line("whoami / su    current account (root or user)");
        self.term_push_line("history        show commands");
        self.term_push_line("keyb [hu|us]   keyboard layout");
        self.term_push_line("save           write the disk snapshot");
        self.term_push_line("touch <file>   create an empty file");
        self.term_push_line("stat <path>    file or directory details");
        self.term_push_line("chmod <m> <p>  set permissions, e.g. 444 or u+w");
        self.term_push_line("du [path]      bytes used by a tree");
        self.term_push_line("df             disk space");
        self.term_push_line("tree [path]    recursive listing");
        self.term_push_line("head/tail/wc   inspect a text file");
        self.term_push_line("grep <pat> <f> search inside a file");
        self.term_push_line("a | b          pipe output into the next command");
        self.term_push_line("cmd > file     write output; >> appends");
        self.term_push_line("uname, hostname, env  system info");
        self.term_push_line("cont: ctrl+l clear, ctrl+c cancel line.");
        self.term_push_line("about          system info");
        self.term_push_line("cls            clear screen");
        self.term_push_line("exit           close terminal");
        self.term_push_line("editing: arrows, home, end, del, tab.");
    }

    fn term_help_command(&mut self, name: &str) {
        let key = name.to_ascii_lowercase();
        let (usage, detail) = match key.as_str() {
            "help" | "?" => ("help [command]", "show the command list."),
            "ls" | "dir" => ("dir [-l] [path]", "list a directory; -l shows modes."),
            "cd" | "chdir" => ("cd <path>", "change the working directory."),
            "pwd" => ("pwd", "print the working directory."),
            "cat" | "type" => ("type <file>", "print a text file."),
            "mkdir" | "md" => ("md <dir>", "create a directory."),
            "rm" | "del" | "erase" | "rd" | "rmdir" => {
                ("del [-r] <path>", "delete a file, or a tree with -r.")
            }
            "ps" => ("ps", "process table: pid, state, cpu ticks and memory."),
            "kill" => ("kill <pid>", "stop the process that owns a window."),
            "free" | "mem" => ("free", "kernel heap usage."),
            "su" => ("su [root|user]", "switch account; root skips permission bits."),
            "mv" | "move" | "rename" => {
                ("mv <source> <target>", "move or rename a file or directory.")
            }
            "cp" | "copy" => ("cp <source> <target>", "copy a file or a directory tree."),
            "edit" | "notepad" | "nano" => {
                ("edit [file]", "text editor; ctrl+s saves over the same path.")
            }
            "echo" => ("echo <text>", "print text in the console."),
            "fm" | "files" | "explorer" => {
                ("files [path]", "open the graphical file manager.")
            }
            "firefox" => ("firefox [url]", "open a page in firefox."),
            "pacman" => ("pacman [-h|-q|-s|-r|-sy]", "package manager."),
            "start" | "launch" | "open" => ("start <app>", "launch an installed app."),
            "install" => ("install <pkg>", "install a package."),
            "remove" | "uninstall" => ("remove <pkg>", "remove a package."),
            "list" => ("list", "list known packages."),
            "apps" => ("apps", "list installed apps."),
            "ping" => ("ping <host>", "send 4 icmp echo requests."),
            "ipconfig" | "ifconfig" => ("ipconfig", "show ip, gateway and dns."),
            "ver" => ("ver", "show the os version."),
            "whoami" => ("whoami", "show the current user."),
            "uptime" => ("uptime", "time since boot."),
            "tasklist" => ("tasklist", "list open windows."),
            "history" | "doskey" => ("history", "show recent commands."),
            "keyb" | "keyboard" => ("keyb [hu|us]", "show or switch the keyboard layout."),
            "save" | "sync" => ("save", "write the filesystem to the data disk."),
            "touch" => ("touch <file>", "create an empty file."),
            "stat" => ("stat <path>", "show mode, type, size and entry count."),
            "chmod" => ("chmod <mode> <path>", "set permission bits (444, 644, u+w)."),
            "df" => ("df", "show the data disk size and live snapshot."),
            "du" => ("du [path]", "count the bytes stored under a path."),
            "tree" => ("tree [path]", "list subdirectories recursively."),
            "hostname" => ("hostname", "print the machine name."),
            "uname" => ("uname", "print os, version and architecture."),
            "env" => ("env", "print the shell environment."),
            "man" => ("man <command>", "same as help <command>."),
            "head" => ("head <file|n> [n]", "print the first lines; reads a pipe."),
            "tail" => ("tail <file|n> [n]", "print the last lines; reads a pipe."),
            "wc" => ("wc <file>", "count lines, words and bytes; reads a pipe."),
            "grep" => ("grep <text> <file>", "print matching lines; reads a pipe."),
            "reboot" => ("reboot", "save and restart the machine."),
            "about" => ("about", "system information."),
            "cls" | "clear" => ("cls", "clear the screen."),
            "exit" | "logout" => ("exit", "close the console."),
            _ => {
                self.term_push_parts(&["no help for '", name, "'."]);
                self.term_push_line("type 'help' for the command list.");
                return;
            }
        };
        self.term_push_parts(&["usage: ", usage]);
        self.term_push_line(detail);
    }

    /// Translate a typed path (Windows drive letter and backslashes allowed)
    /// into a normalized VFS path.
    fn term_path(&self, argument: &str) -> String {
        let mut cleaned = String::with_capacity(argument.len());
        for ch in argument.chars() {
            cleaned.push(if ch == '\\' { '/' } else { ch });
        }
        let lower = cleaned.to_ascii_lowercase();
        if lower == "c:" || lower == "c:/" {
            cleaned = String::from("/");
        } else if lower.starts_with("c:/") {
            cleaned = cleaned[2..].to_string();
        }
        vfs::normalize(&self.cwd, &cleaned)
    }

    fn term_ipconfig(&mut self) {
        if !net::ready() {
            self.term_push_line("network is down: no virtio-net.");
            return;
        }
        self.term_push_line("rust os ip configuration");
        let mut buffer = [0u8; 15];
        self.term_push_parts(&["ip address . . . : ", ip_str(net::local_ip(), &mut buffer)]);
        self.term_push_line("subnet mask  . . : 255.255.255.0");
        let mut buffer = [0u8; 15];
        self.term_push_parts(&["default gateway  : ", ip_str(net::gateway_ip(), &mut buffer)]);
        let mut buffer = [0u8; 15];
        self.term_push_parts(&["dns server . . . : ", ip_str(net::dns_server(), &mut buffer)]);
        let port = format!("{}", net::proxy_port());
        self.term_push_parts(&["http proxy . . . : 10.0.2.2:", &port]);
        self.term_push_line("https relies on that host proxy.");
    }

    /// Persist the filesystem to the attached data disk.
    fn term_save(&mut self) {
        if !crate::disk::save_now() {
            self.term_push_line("no data disk attached.");
            return;
        }
        let bytes = crate::disk::live_len();
        let mut text = String::from("saved ");
        text.push_str(&format!("{}", bytes));
        text.push_str(" bytes to disk.");
        self.term_push_line(&text);
    }

    /// Create an empty file; existing files are left untouched.
    fn term_touch(&mut self, argument: &str) {
        if argument.is_empty() {
            self.term_push_line("usage: touch <file>");
            return;
        }
        let path = self.term_path(argument);
        if vfs::is_dir(&path) {
            self.term_push_line("error: is a directory");
            return;
        }
        if vfs::exists(&path) {
            self.term_push_parts(&["unchanged ", &path]);
            return;
        }
        match vfs::write_file(&path, b"") {
            Ok(()) => self.term_push_parts(&["created ", &path]),
            Err(error) => self.term_push_parts(&["error: ", error.message()]),
        }
    }

    /// `chmod 444 file`, `chmod +x script`, `chmod u-w note`.
    fn term_chmod(&mut self, argument: &str) {
        let mut parts = argument.split_whitespace();
        let Some(spec) = parts.next() else {
            self.term_push_line("usage: chmod <mode> <path>");
            return;
        };
        let Some(name) = parts.next() else {
            self.term_push_line("usage: chmod <mode> <path>");
            return;
        };
        let path = self.term_path(name);
        let Some(current) = vfs::mode(&path) else {
            self.term_push_line("error: no such file or directory");
            return;
        };
        let Some(mode) = chmod_mode(spec, current) else {
            self.term_push_line("error: invalid mode (try 644, +x, u-w)");
            return;
        };
        match vfs::set_mode(&path, mode) {
            Ok(()) => {
                let text = format!("{} {}", vfs::mode_string(&path), path);
                self.term_push_line(&text);
            }
            Err(error) => self.term_push_parts(&["error: ", error.message()]),
        }
    }

    fn term_stat(&mut self, argument: &str) {
        if argument.is_empty() {
            self.term_push_line("usage: stat <path>");
            return;
        }
        let path = self.term_path(argument);
        let mode = vfs::mode_string(&path);
        if vfs::is_dir(&path) {
            let entries = vfs::list(&path).map(|list| list.len()).unwrap_or(0);
            crate::serial_println!("TERM: stat {} {} directory", path, mode);
            self.term_push_parts(&["directory: ", &path]);
            self.term_push_parts(&["mode:      ", &mode]);
            self.term_push_parts(&["entries:   ", &format!("{}", entries)]);
            return;
        }
        if let Some(size) = vfs::file_len(&path) {
            crate::serial_println!("TERM: stat {} {} {} bytes", path, mode, size);
            self.term_push_parts(&["file: ", &path]);
            self.term_push_parts(&["mode: ", &mode]);
            self.term_push_parts(&["size: ", &format!("{} bytes", size)]);
            return;
        }
        self.term_push_line("error: no such file or directory");
    }

    fn term_df(&mut self) {
        if !crate::block::available() {
            self.term_push_line("no data disk attached.");
            return;
        }
        let total = crate::block::sectors() * 512;
        let used = crate::disk::live_len() as u64;
        self.term_push_parts(&["data disk: ", &format!("{} bytes", total)]);
        self.term_push_parts(&["snapshot:  ", &format!("{} bytes", used)]);
        self.term_push_parts(&["free:      ", &format!("{} bytes", total.saturating_sub(used))]);
    }

    fn term_du(&mut self, argument: &str) {
        let path = if argument.is_empty() {
            self.cwd.clone()
        } else {
            self.term_path(argument)
        };
        if !vfs::exists(&path) {
            self.term_push_line("error: no such file or directory");
            return;
        }
        let (files, bytes) = tree_bytes(&path);
        self.term_push_parts(&[&path, ": "]);
        self.term_push_parts(&[&format!("{} files, {} bytes", files, bytes)]);
    }

    fn term_tree(&mut self, argument: &str) {
        let path = if argument.is_empty() {
            self.cwd.clone()
        } else {
            self.term_path(argument)
        };
        if !vfs::is_dir(&path) {
            self.term_push_line("error: not a directory");
            return;
        }
        let mut lines = Vec::new();
        tree_lines(&path, "", 0, &mut lines);
        for line in lines {
            self.term_push_line(&line);
        }
    }

    fn term_hostname(&mut self) {
        match vfs::read_string("/etc/hostname") {
            Ok(text) => self.term_push_line(text.trim()),
            Err(_) => self.term_push_line("mvp-rust-os"),
        }
    }

    fn term_uname(&mut self) {
        self.term_push_line("mvp-rust-os 0.3 x86_64 bare metal");
    }

    fn term_env(&mut self) {
        self.term_push_line("path=/usr/bin:/bin");
        self.term_push_line("home=/home/user");
        self.term_push_line("shell=/usr/bin/sh");
        self.term_push_line("lang=en");
        let pairs: Vec<(String, String)> = self
            .term_vars
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        for (key, value) in pairs {
            let line = format!("{}={}", key, value);
            self.term_push_line(&line);
        }
    }

    /// head/tail of a text file: `head <file> [lines]` or stdin.
    fn term_head(&mut self, argument: &str, from_end: bool) {
        let mut parts = argument.split_whitespace();
        let first = parts.next();
        let second = parts.next();
        let count_token;
        let text = if let Some(data) = self.term_stdin.as_ref() {
            // Reading stdin: a lone numeric token is the line count.
            count_token = first.filter(|token| token.chars().all(|ch| ch.is_ascii_digit()));
            String::from_utf8_lossy(data).into_owned()
        } else {
            let Some(file) = first else {
                self.term_push_line(if from_end {
                    "usage: tail <file> [lines]"
                } else {
                    "usage: head <file> [lines]"
                });
                return;
            };
            count_token = second;
            let path = self.term_path(file);
            match vfs::read_string(&path) {
                Ok(text) => text,
                Err(_) => {
                    self.term_push_line("error: no such file");
                    return;
                }
            }
        };
        let count = count_token
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(5)
            .clamp(1, 64);
        let lines: Vec<&str> = text.lines().collect();
        let start = if from_end {
            lines.len().saturating_sub(count)
        } else {
            0
        };
        let end = (start + count).min(lines.len());
        for line in &lines[start..end] {
            self.term_push_line(line);
        }
    }

    fn term_wc(&mut self, argument: &str) {
        let text = if let Some(data) = self.term_stdin.as_ref() {
            String::from_utf8_lossy(data).into_owned()
        } else if argument.is_empty() {
            self.term_push_line("usage: wc <file>");
            return;
        } else {
            let path = self.term_path(argument);
            match vfs::read_string(&path) {
                Ok(text) => text,
                Err(_) => {
                    self.term_push_line("error: no such file");
                    return;
                }
            }
        };
        let lines = text.lines().count();
        let words = text.split_whitespace().count();
        let bytes = text.len();
        self.term_push_parts(&[
            &format!("{} lines, {} words, {} bytes", lines, words, bytes),
        ]);
    }

    fn term_grep(&mut self, argument: &str) {
        let (pattern, name) = match argument.split_once(' ') {
            Some((pattern, rest)) => (pattern, rest.trim()),
            None => (argument, ""),
        };
        if pattern.is_empty() {
            self.term_push_line("usage: grep <text> <file>");
            return;
        }
        let text = if !name.is_empty() {
            let path = self.term_path(name);
            match vfs::read_string(&path) {
                Ok(text) => text,
                Err(_) => {
                    self.term_push_line("error: no such file");
                    return;
                }
            }
        } else if let Some(data) = self.term_stdin.as_ref() {
            String::from_utf8_lossy(data).into_owned()
        } else {
            self.term_push_line("usage: grep <text> <file>");
            return;
        };
        let needle = pattern.to_ascii_lowercase();
        let mut hits = 0usize;
        for line in text.lines() {
            if line.to_ascii_lowercase().contains(&needle) {
                hits += 1;
                self.term_push_line(line);
            }
        }
        if hits == 0 && self.term_capture.is_none() {
            self.term_push_line("no matches.");
        }
    }

    /// Persist everything and reset the machine.
    fn term_reboot(&mut self) {
        self.term_push_line("saving and restarting...");
        crate::disk::flush();
        crate::serial_println!("POWER: restarting");
        unsafe {
            crate::serial::outb(0x64, 0xFE);
        }
    }

    fn term_ver(&mut self) {
        self.term_push_line("rust os [version 0.3.0]");
        self.term_push_line("x86_64 bare metal - no os below.");
    }

    /// Show or switch the keyboard layout, plus an accented sample line.
    fn term_keyb(&mut self, argument: &str) {
        match argument.trim().to_ascii_lowercase().as_str() {
            "" => {}
            "hu" | "magyar" => keyboard::set_layout(keyboard::LAYOUT_HU),
            "us" | "en" => keyboard::set_layout(keyboard::LAYOUT_US),
            _ => {
                self.term_push_line("usage: keyb [hu|us]");
                return;
            }
        }
        self.term_push_parts(&["keyboard layout: ", keyboard::layout_name()]);
        if keyboard::layout() == keyboard::LAYOUT_HU {
            self.term_push_line("hungarian 102-key: qwertz, 0 is left of the 1.");
            self.term_push_line("altgr gives [ ] { } @ # & * $ < > | \\ ~ ^ `.");
        } else {
            self.term_push_line("us letters. type 'keyb hu' for hungarian.");
            self.term_push_line("altgr + a e i o u = a e i o u with acute.");
        }
        self.term_push_line("shift or caps gives the uppercase form.");
        self.term_push_line("sample:");
        // Latin-2 bytes so the accent glyphs are exercised directly.
        self.term_push_raw(b"\xe1\xe9\xed\xf3\xf6\xf5\xfa\xfc\xfb  \xc1\xc9\xcd\xd3\xd6\xd5\xda\xdc\xdb");
    }

    fn term_uptime(&mut self) {
        let total = crate::millis() / 1000;
        let hours = total / 3600;
        let minutes = (total / 60) % 60;
        let seconds = total % 60;
        let text = format!("uptime: {:02}:{:02}:{:02}", hours, minutes, seconds);
        self.term_push_line(&text);
    }

    /// PID for a window, allocating one the first time it is asked for.
    fn proc_pid(&mut self, idx: usize) -> u16 {
        if self.proc_pids[idx] == 0 {
            self.proc_pids[idx] = self.next_pid;
            self.next_pid = self.next_pid.saturating_add(1).max(2);
            self.proc_started[idx] = crate::millis();
            self.proc_cpu[idx] = 0;
        }
        self.proc_pids[idx]
    }

    /// Forget a process when its window closes.
    fn proc_release(&mut self, idx: usize) {
        self.proc_pids[idx] = 0;
        self.proc_started[idx] = 0;
        self.proc_cpu[idx] = 0;
    }

    /// Count one input event against the focused window.
    fn proc_tick(&mut self, idx: usize) {
        if self.proc_pids[idx] == 0 {
            self.proc_pid(idx);
        }
        self.proc_cpu[idx] = self.proc_cpu[idx].saturating_add(1);
    }

    fn proc_name(&self, idx: usize) -> &'static str {
        match idx {
            WIN_WELCOME => "welcome",
            WIN_COUNTER => "counter",
            WIN_TERMINAL => "sh",
            WIN_BROWSER => "firefox",
            WIN_NOTES => "editor",
            WIN_FM => "files",
            WIN_PACKAGES => "pacman",
            _ => "app",
        }
    }

    fn proc_state(&self, idx: usize) -> &'static str {
        if !self.windows[idx].open {
            "stopped"
        } else if self.windows[idx].minimized {
            "sleeping"
        } else if self.active_window() == Some(idx) {
            "running"
        } else {
            "ready"
        }
    }

    /// `ps`: the real process table, not just the window list.
    fn term_ps(&mut self) {
        // The terminal is 44 columns wide, so the table must stay compact.
        let header = format!(
            "{:>4} {:<4} {:<8} {:>3} {:>4} {:>4} {}",
            "pid", "user", "stat", "cpu", "mem", "time", "cmd"
        );
        self.term_push_line(&header);
        for index in 0..WINDOW_COUNT {
            if index == WIN_PACKAGES || !self.windows[index].open {
                continue;
            }
            let pid = self.proc_pid(index);
            let started = self.proc_started[index];
            let elapsed = crate::millis().saturating_sub(started) / 1000;
            // Rough per-app footprint: the window plus its page or buffer.
            let mem = match index {
                WIN_BROWSER => 4096 + self.browser_page_memory(),
                WIN_NOTES => 1024 + self.editor_buffer.len(),
                WIN_TERMINAL => 2048,
                _ => 1536,
            };
            let line = format!(
                "{:>4} {:<4} {:<8} {:>3} {:>4} {:>4} {}",
                pid,
                vfs::user_name(vfs::uid()),
                self.proc_state(index),
                self.proc_cpu[index],
                format!("{}k", (mem / 1024).min(9999)),
                format!("{}s", elapsed.min(9999)),
                self.proc_name(index)
            );
            self.term_push_line(&line);
            // Mirrored on COM1 so the process table is testable.
            crate::serial_println!("TERM: psrow {}", line);
        }
        crate::serial_println!("TERM: ps {} windows", self.open_window_count());
    }

    fn browser_page_memory(&self) -> usize {
        let Some(page) = self.browser_page.as_ref() else {
            return 0;
        };
        let mut total = page.url.len() + page.title.len();
        for block in &page.blocks {
            total += block.text.len() + block.cells.iter().map(|c| c.len()).sum::<usize>();
            if let Some(field) = block.field.as_ref() {
                total += field.value.len() + field.name.len();
            }
            if let Some(image) = block.image.as_ref() {
                total += image.pixels.len() * 3;
            }
        }
        total
    }

    fn open_window_count(&self) -> usize {
        (0..WINDOW_COUNT)
            .filter(|index| self.windows[*index].open && *index != WIN_PACKAGES)
            .count()
    }

    /// `kill <pid>` closes the owning window; `-9` is accepted for flavour.
    fn term_kill(&mut self, argument: &str) {
        let mut pid_text = "";
        for token in argument.split_whitespace() {
            if !token.starts_with('-') {
                pid_text = token;
                break;
            }
        }
        if pid_text.is_empty() {
            self.term_push_line("usage: kill <pid>");
            return;
        }
        let Ok(pid) = pid_text.parse::<u16>() else {
            self.term_push_line("error: invalid pid");
            return;
        };
        if pid <= 1 {
            self.term_push_line("error: pid 1 is the kernel");
            return;
        }
        // PIDs are assigned lazily, so make sure every open app has one.
        for index in 0..WINDOW_COUNT {
            if self.windows[index].open && index != WIN_PACKAGES {
                self.proc_pid(index);
            }
        }
        let target = (0..WINDOW_COUNT)
            .find(|index| self.proc_pids[*index] == pid && self.windows[*index].open);
        let Some(index) = target else {
            self.term_push_line("error: no such process");
            return;
        };
        if index == WIN_TERMINAL {
            self.term_push_line("error: cannot kill the shell it runs in");
            return;
        }
        let name = self.proc_name(index);
        self.windows[index].open = false;
        self.windows[index].minimized = false;
        self.proc_release(index);
        self.damage(self.screen_rect());
        self.term_push_parts(&["killed ", &format!("{} ({})", pid, name)]);
        crate::serial_println!("TERM: killed {} {}", pid, name);
    }

    /// `free` / `mem`: heap usage from the allocator.
    fn term_free(&mut self) {
        let (used, total) = crate::allocator::usage();
        let percent = used * 100 / total.max(1);
        self.term_push_parts(&["heap used . . : ", &format!("{} kb", used / 1024)]);
        self.term_push_parts(&["heap total  . : ", &format!("{} kb", total / 1024)]);
        self.term_push_parts(&["heap free . . : ", &format!("{} kb", (total - used) / 1024)]);
        let line = format!("used {}%  (bump allocator, never reclaims)", percent);
        self.term_push_line(&line);
        crate::serial_println!("TERM: heap {} of {} bytes", used, total);
    }

    /// `whoami` and `users` read the account the VFS checks against.
    fn term_whoami(&mut self) {
        let line = format!("rust-os\\{}", vfs::user_name(vfs::uid()));
        self.term_push_line(&line);
    }

    fn term_users(&mut self) {
        self.term_push_line("user  uid   home");
        self.term_push_line("root      0   /root");
        self.term_push_line("user      1   /home/user");
    }

    /// `su [root|user]`: switch account without a password prompt.
    fn term_su(&mut self, argument: &str) {
        let name = argument.trim().to_ascii_lowercase();
        let target = match name.as_str() {
            "root" => vfs::uid_root(),
            "user" | "" => vfs::uid_user(),
            _ => {
                self.term_push_line("error: unknown user");
                return;
            }
        };
        vfs::set_uid(target);
        let line = format!("now {}", vfs::user_name(target));
        self.term_push_line(&line);
        crate::serial_println!("TERM: su {}", vfs::user_name(target));
    }

    fn term_tasklist(&mut self) {
        self.term_push_line("open windows:");
        let mut any = false;
        for index in 0..WINDOW_COUNT {
            let window = self.windows[index];
            if !window.open || index == WIN_PACKAGES {
                continue;
            }
            let state = if window.minimized {
                "minimized"
            } else if self.active_window() == Some(index) {
                "active"
            } else {
                "running"
            };
            self.term_push_parts(&[window.title, " - ", state]);
            any = true;
        }
        if !any {
            self.term_push_line("none.");
        }
    }

    fn term_history_list(&mut self) {
        if self.terminal_history_count == 0 {
            self.term_push_line("command history is empty.");
            return;
        }
        self.term_push_line("command history:");
        for slot in 0..self.terminal_history_count {
            let length = self.terminal_history_lens[slot] as usize;
            let mut line = [0u8; 108];
            line[0] = b' ';
            line[1] = b' ';
            let number = format!("{}", slot + 1);
            let mut cursor = 2usize;
            for byte in number.as_bytes() {
                if cursor < line.len() {
                    line[cursor] = *byte;
                    cursor += 1;
                }
            }
            while cursor < 6 {
                line[cursor] = b' ';
                cursor += 1;
            }
            let take = length.min(line.len() - cursor);
            line[cursor..cursor + take]
                .copy_from_slice(&self.terminal_history[slot][..take]);
            self.term_push_bytes(&line[..cursor + take]);
        }
    }

    fn term_ls(&mut self, argument: &str) {
        // `ls [-l] [path...]`: switches are skipped, every other word is a
        // target, so an expanded wildcard lists each match.
        let mut long = false;
        let mut targets: Vec<&str> = Vec::new();
        for token in argument.split_whitespace() {
            if token.starts_with('-') || (token.starts_with('/') && token.len() == 2) {
                if token.contains('l') {
                    long = true;
                }
            } else {
                targets.push(token);
            }
        }
        let multiple = targets.len() > 1;
        if targets.is_empty() {
            let path = self.term_path("");
            self.term_list_path(&path, long, false);
            return;
        }
        for target in targets {
            let path = self.term_path(target);
            self.term_list_path(&path, long, multiple);
        }
    }

    /// List one directory, or print a single file's name.
    fn term_list_path(&mut self, path: &str, long: bool, header: bool) {
        if !vfs::is_dir(path) {
            let Some(size) = vfs::file_len(path) else {
                self.term_push_parts(&["error: ", "no such file or directory: ", path]);
                return;
            };
            let name = path.rsplit('/').next().unwrap_or(path);
            if long {
                let mode = vfs::mode_string(path);
                let size = format!("{:>6}", size);
                self.term_push_parts(&[&mode, " ", &size, "  ", name]);
            } else {
                self.term_push_line(name);
            }
            return;
        }
        if header {
            let title = format!("{}:", path);
            self.term_push_line(&title);
        }
        if long {
            match vfs::list(&path) {
                Ok(entries) => {
                    crate::serial_println!("TERM: ls -l {} ({} entries)", path, entries.len());
                    for entry in entries {
                        let mut child = String::from(path);
                        if !child.ends_with('/') {
                            child.push('/');
                        }
                        child.push_str(&entry.name);
                        let mode = vfs::mode_string(&child);
                        let size = if entry.is_dir {
                            format!("{:>6}", "-")
                        } else {
                            format!("{:>6}", entry.size)
                        };
                        let name = if entry.is_dir {
                            format!("{}/", entry.name)
                        } else {
                            entry.name.clone()
                        };
                        self.term_push_parts(&[&mode, " ", &size, "  ", &name]);
                    }
                    return;
                }
                Err(error) => {
                    self.term_push_parts(&["error: ", error.message()]);
                    return;
                }
            }
        }
        match vfs::list(&path) {
            Ok(entries) => {
                if entries.is_empty() {
                    self.term_push_line("(empty)");
                    return;
                }
                let mut line = String::new();
                for entry in entries {
                    let item = if entry.is_dir {
                        format!("{}/", entry.name)
                    } else {
                        entry.name.clone()
                    };
                    if !line.is_empty() && line.len() + 1 + item.len() > TERM_COLS {
                        self.term_push_line(&line);
                        line.clear();
                    }
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    if item.len() > TERM_COLS {
                        line.push_str(&item[..TERM_COLS]);
                    } else {
                        line.push_str(&item);
                    }
                }
                if !line.is_empty() {
                    self.term_push_line(&line);
                }
            }
            Err(error) => self.term_push_parts(&["error: ", error.message()]),
        }
    }

    fn term_cd(&mut self, argument: &str) {
        if argument.is_empty() {
            // The Windows console prints the working directory for a bare CD.
            self.term_pwd();
            return;
        }
        let path = self.term_path(argument);
        if vfs::is_dir(&path) {
            self.cwd = path;
        } else if vfs::exists(&path) {
            self.term_push_line("error: not a directory");
        } else {
            self.term_push_line("error: no such directory");
        }
    }

    fn term_pwd(&mut self) {
        let cwd = self.cwd.clone();
        self.term_push_line(&cwd);
    }

    fn term_cat(&mut self, argument: &str) {
        let mut data: Vec<u8> = Vec::new();
        if argument.is_empty() {
            match self.term_stdin.as_ref() {
                Some(input) => data.extend_from_slice(input),
                None => {
                    self.term_push_line("usage: type <file>");
                    return;
                }
            }
        } else {
            for name in argument.split_whitespace() {
                let path = self.term_path(name);
                match vfs::read_file(&path) {
                    Ok(chunk) => data.extend_from_slice(&chunk),
                    Err(error) => {
                        self.term_push_parts(&["error: ", error.message()]);
                        return;
                    }
                }
            }
        }
        if self.term_capture_raw(&data) {
            // Pipes and redirection get the bytes exactly as stored.
            return;
        }
        let text = String::from_utf8_lossy(&data);
        for line in text.split('\n') {
            self.term_push_line(line);
        }
    }

    fn term_mkdir(&mut self, argument: &str) {
        if argument.is_empty() {
            self.term_push_line("usage: md <path>");
            return;
        }
        let path = self.term_path(argument);
        match vfs::mkdir(&path) {
            Ok(()) => self.term_push_parts(&["created ", &path]),
            Err(error) => self.term_push_parts(&["error: ", error.message()]),
        }
    }

    fn term_rm(&mut self, argument: &str) {
        let mut recursive = false;
        let mut targets: Vec<&str> = Vec::new();
        for token in argument.split_whitespace() {
            if token.starts_with('-') {
                if token.contains('r') || token.contains('R') {
                    recursive = true;
                }
            } else {
                targets.push(token);
            }
        }
        if targets.is_empty() {
            self.term_push_line(if recursive {
                "usage: del -r <path>"
            } else {
                "usage: del <path>"
            });
            return;
        }
        for target in targets {
            let path = self.term_path(target);
            let result = if recursive {
                vfs::remove_all(&path)
            } else {
                vfs::remove(&path)
            };
            match result {
                Ok(()) => self.term_push_parts(&["removed ", &path]),
                Err(error) => self.term_push_parts(&["error: ", error.message()]),
            }
        }
    }

    /// `mv <source> <target>`: rename or move a file or directory.
    fn term_move(&mut self, argument: &str) {
        let mut parts = argument.split_whitespace();
        let (Some(from), Some(to)) = (parts.next(), parts.next()) else {
            self.term_push_line("usage: mv <source> <target>");
            return;
        };
        let from_path = self.term_path(from);
        let to_path = self.term_path(to);
        match vfs::rename(&from_path, &to_path) {
            Ok(()) => self.term_push_parts(&["moved ", &from_path, " -> ", &to_path]),
            Err(error) => self.term_push_parts(&["error: ", error.message()]),
        }
    }

    /// `cp <source> <target>`: copy a file or a whole directory tree.
    fn term_copy(&mut self, argument: &str) {
        let mut parts = argument.split_whitespace();
        let (Some(from), Some(to)) = (parts.next(), parts.next()) else {
            self.term_push_line("usage: cp <source> <target>");
            return;
        };
        let from_path = self.term_path(from);
        let to_path = self.term_path(to);
        match vfs::copy(&from_path, &to_path) {
            Ok(()) => self.term_push_parts(&["copied ", &from_path, " -> ", &to_path]),
            Err(error) => self.term_push_parts(&["error: ", error.message()]),
        }
    }

    /// `edit <file>`: open the file (or an empty buffer) in the editor.
    fn term_edit(&mut self, argument: &str) {
        let path = if argument.is_empty() {
            String::new()
        } else {
            self.term_path(argument)
        };
        if !path.is_empty() && vfs::is_dir(&path) {
            self.term_push_line("error: is a directory");
            return;
        }
        self.editor_open(&path);
        if path.is_empty() {
            self.term_push_line("editor: untitled - ctrl+s saves to /home/user/untitled.txt");
        } else {
            self.term_push_parts(&["editing ", &path]);
        }
    }

    fn term_fm(&mut self, argument: &str) {
        let path = if argument.is_empty() {
            self.cwd.clone()
        } else {
            self.term_path(argument)
        };
        if !vfs::is_dir(&path) {
            if vfs::exists(&path) {
                self.term_push_line("error: not a directory");
            } else {
                self.term_push_line("error: no such directory");
            }
            return;
        }
        self.fm_path = path;
        self.fm_selected = 0;
        self.fm_scroll = 0;
        self.fm_prompt = None;
        self.fm_load();
        let old_top = self.z_order[WINDOW_COUNT - 1];
        self.windows[WIN_FM].open = true;
        self.bring_to_front(WIN_FM);
        self.damage_z_change(old_top, self.z_order[WINDOW_COUNT - 1]);
        let path_text = self.fm_path.clone();
        self.term_push_parts(&["file manager: ", &path_text]);
        crate::serial_println!("FM: opened {}", path_text);
    }

    fn term_firefox(&mut self, argument: &str) {
        if !pkg::app_installed(pkg::App::Firefox) {
            self.term_push_line("firefox is not installed.");
            self.term_push_line("run: pacman -s firefox");
            return;
        }
        // Relative paths resolve against the terminal's cwd; full URLs, host
        // names and search terms are left to the browser itself.
        let text = argument.trim();
        let target = if text.is_empty() {
            String::from(browser::START_PAGE)
        } else if text.starts_with('/') || text.starts_with("http://") || text.starts_with("https://")
        {
            String::from(text)
        } else {
            let local = vfs::normalize(&self.cwd, text);
            if vfs::exists(&local) {
                local
            } else {
                browser::resolve_input(text)
            }
        };
        self.term_push_parts(&["firefox: opening ", &target]);
        self.browser_navigate_from(&target, true, LoadOrigin::Terminal);
    }

    fn term_list(&mut self) {
        self.term_push_line("packages:");
        for (index, spec) in pkg::SPECS.iter().enumerate() {
            let status = if pkg::installed(index) {
                "[installed]"
            } else {
                "[available]"
            };
            self.term_push_parts(&[spec.name, " ", spec.version, " ", status]);
        }
    }

    fn term_apps(&mut self) {
        self.term_push_line("installed apps:");
        let mut any = false;
        for (index, spec) in pkg::SPECS.iter().enumerate() {
            if spec.app.is_some() && pkg::installed(index) {
                self.term_push_parts(&["- ", package_title(spec)]);
                any = true;
            }
        }
        if !any {
            self.term_push_line("none. use 'pacman -s <pkg>'.");
        }
    }

    fn term_about(&mut self) {
        self.term_push_line("rust os 0.3 - bare metal x86_64");
        self.term_push_line("pacman package manager (embedded)");
        if pkg::app_installed(pkg::App::Firefox) {
            self.term_push_line("firefox: installed by pacman");
        } else {
            self.term_push_line("firefox: not installed");
        }
        if net::ready() {
            self.term_push_line("net: up - 10.0.2.15/24 gw 10.0.2.2");
            self.term_push_line("virtio-net + smoltcp (tcp/ipv4/icmp)");
        } else {
            self.term_push_line("net: down - no virtio-net controller");
        }
        self.term_push_line("installs live in ram (no disk).");
    }

    fn term_ping(&mut self, argument: &str) {
        if argument.is_empty() {
            self.term_push_line("usage: ping <host or ip>");
            return;
        }
        let target = match net::lookup(argument) {
            Ok(ip) => ip,
            Err(error) => {
                self.term_push_parts(&["ping error: ", error]);
                return;
            }
        };
        let mut ip_buffer = [0u8; 15];
        let ip = ip_str(target, &mut ip_buffer);
        self.term_push_parts(&["ping ", ip, " (32 byte payload)"]);
        match net::ping(target, 4) {
            Ok(summary) => {
                let mut sent_buffer = [0u8; 10];
                let sent = u32_to_str(u32::from(summary.sent), &mut sent_buffer);
                let mut received_buffer = [0u8; 10];
                let received = u32_to_str(u32::from(summary.received), &mut received_buffer);
                let mut lost_buffer = [0u8; 10];
                let lost = u32_to_str(
                    u32::from(summary.sent.saturating_sub(summary.received)),
                    &mut lost_buffer,
                );
                self.term_push_parts(&[
                    "ping: ",
                    sent,
                    " sent, ",
                    received,
                    " received, ",
                    lost,
                    " lost",
                ]);
            }
            Err(message) => self.term_push_line(message),
        }
        self.damage(self.terminal_content_rect());
    }

    fn apply_package_action(&mut self, index: usize, action: PackageAction) {
        let spec = pkg::SPECS[index];
        let window = package_window(&spec);
        match action {
            PackageAction::Install => {
                if pkg::install(spec.name).is_err() {
                    crate::serial_println!("PACMAN: install failed {}", spec.name);
                }
            }
            PackageAction::Remove => match pkg::remove(spec.name) {
                Ok(()) => {
                    if let Some(window) = window {
                        self.damage(self.window_outer_rect(window));
                    }
                }
                Err(_) => crate::serial_println!("PACMAN: remove failed {}", spec.name),
            },
            PackageAction::Launch => {
                if let Some(window) = window {
                    self.windows[window].open = true;
                    self.bring_to_front(window);
                    crate::serial_println!("PACMAN: launched {}", spec.name);
                }
            }
        }
        self.sync_packages();
        self.damage(self.window_outer_rect(WIN_PACKAGES));
        self.damage_window_state();
    }

    fn term_install(&mut self, name: &str) {
        if name.is_empty() {
            self.term_push_line("usage: install <pkg>");
            return;
        }
        self.term_push_parts(&[":: installing ", name]);
        match pkg::install(name) {
            Ok(()) => {
                self.term_push_parts(&["package: installed ", name]);
                self.sync_packages();
                self.damage_window_state();
            }
            Err(error) => self.term_pkg_error(error),
        }
    }

    fn term_remove(&mut self, name: &str) {
        if name.is_empty() {
            self.term_push_line("usage: remove <pkg>");
            return;
        }
        match pkg::remove(name) {
            Ok(()) => {
                self.term_push_parts(&["package: removed ", name]);
                self.sync_packages();
                self.damage_window_state();
            }
            Err(error) => self.term_pkg_error(error),
        }
    }

    fn term_launch(&mut self, name: &str) {
        if name.is_empty() {
            self.term_push_line("usage: launch <pkg>");
            return;
        }
        let Some(index) = pkg::find(name) else {
            self.term_push_line("error: unknown package. type 'list'.");
            return;
        };
        let spec = pkg::SPECS[index];
        if !pkg::installed(index) {
            self.term_push_parts(&["not installed. run: pacman -s ", spec.name]);
            return;
        }
        match spec.app {
            Some(pkg::App::Firefox) => {
                self.term_firefox("");
                crate::serial_println!("PACMAN: launched firefox");
            }
            Some(pkg::App::Notes) => {
                self.editor_open("");
                self.term_push_parts(&["launching ", package_title(&spec), "..."]);
                crate::serial_println!("PACMAN: launched {}", spec.name);
                self.damage_window_state();
            }
            None => self.term_push_parts(&[spec.name, " is not an application."]),
        }
    }

    // ------------------------------------------------------------------
    // Pacman command line
    // ------------------------------------------------------------------

    fn term_pacman(&mut self, text: &str) {
        let rest = text.strip_prefix("pacman").unwrap_or("").trim();
        if rest.is_empty() || rest == "-h" || rest == "--help" {
            self.term_pacman_usage();
            return;
        }

        let mut words = rest.split_whitespace();
        let flag = words.next().unwrap_or("").to_ascii_lowercase();
        let mut target = "";
        for word in words {
            if word == "--noconfirm" || word.starts_with('-') {
                continue;
            }
            target = word;
            break;
        }

        match flag.as_str() {
            "-s" => self.term_pacman_install(target),
            "-r" | "-rn" | "-rns" => self.term_pacman_remove(target),
            "-q" => self.term_pacman_query(),
            "-qi" => self.term_pacman_info(target, true),
            "-ql" => self.term_pacman_files(target),
            "-ss" => self.term_pacman_search(target),
            "-si" => self.term_pacman_info(target, false),
            "-sy" | "-syy" => {
                self.term_push_line(":: synchronizing package databases...");
                if target.starts_with("http://") {
                    if pkg::set_repo_base_url(target) {
                        self.term_push_parts(&[":: server ", target]);
                    } else {
                        self.term_push_line("error: invalid repository url.");
                        return;
                    }
                }
                match pkg::sync() {
                    Ok(count) => {
                        let count_text = format!("{}", count);
                        self.term_push_parts(&[
                            ":: repository updated (",
                            &count_text,
                            " packages)",
                        ]);
                    }
                    Err(error) => self.term_pkg_error(error),
                }
            }
            "-syu" | "-syyu" => {
                self.term_push_line(":: synchronizing package databases...");
                match pkg::sync() {
                    Ok(count) => {
                        let count_text = format!("{}", count);
                        self.term_push_parts(&[
                            ":: repository updated (",
                            &count_text,
                            " packages)",
                        ]);
                    }
                    Err(error) => self.term_pkg_error(error),
                }
                self.term_push_line(":: starting full system upgrade...");
                self.term_push_line(" there is nothing to do");
            }
            _ => self.term_pacman_usage(),
        }
    }

    fn term_pacman_usage(&mut self) {
        self.term_push_line("pacman package manager:");
        self.term_push_line("pacman -sy [url]  sync repository");
        self.term_push_line("pacman -ss <q>    search repository");
        self.term_push_line("pacman -si <pkg>  show package info");
        self.term_push_line("pacman -s <pkg>   install package");
        self.term_push_line("pacman -r <pkg>   remove package");
        self.term_push_line("pacman -q         list installed");
        self.term_push_line("pacman -qi <pkg>  installed info");
        self.term_push_line("pacman -ql <pkg>  list package files");
    }

    fn term_pacman_query(&mut self) {
        let installed = pkg::installed_packages();
        if installed.is_empty() {
            self.term_push_line("no packages installed.");
            return;
        }
        for (name, version) in installed {
            self.term_push_parts(&[&name, " ", &version]);
        }
    }

    fn term_pacman_search(&mut self, query: &str) {
        if query.is_empty() {
            self.term_push_line("usage: pacman -ss <query>");
            return;
        }
        match pkg::search(query) {
            Ok(packages) => {
                if packages.is_empty() {
                    self.term_push_line("no matches found.");
                    return;
                }
                for package in packages {
                    let status = if pkg::is_installed(&package.name) {
                        " [installed]"
                    } else {
                        ""
                    };
                    self.term_push_parts(&[
                        "MVP/",
                        &package.name,
                        " ",
                        &package.version,
                        status,
                    ]);
                    self.term_push_parts(&["    ", &package.description]);
                }
            }
            Err(error) => self.term_pkg_error(error),
        }
    }

    fn term_pacman_info(&mut self, target: &str, installed_only: bool) {
        if target.is_empty() {
            self.term_push_line("usage: pacman -si <pkg>");
            return;
        }
        if installed_only && !pkg::is_installed(target) {
            self.term_push_line("error: package is not installed.");
            return;
        }
        match pkg::info(target) {
            Ok(package) => {
                self.term_push_parts(&["name: ", &package.name]);
                self.term_push_parts(&["version: ", &package.version]);
                self.term_push_parts(&["desc: ", &package.description]);
                let size = format!("{} kb", package.size_kb);
                self.term_push_parts(&["size: ", &size]);
                if package.depends.is_empty() {
                    self.term_push_line("depends: none");
                } else {
                    for dependency in &package.depends {
                        self.term_push_parts(&["depends: ", dependency]);
                    }
                }
                if pkg::is_installed(target) {
                    self.term_push_line("status: installed");
                } else {
                    self.term_push_line("status: not installed");
                }
            }
            Err(error) => self.term_pkg_error(error),
        }
    }

    fn term_pacman_files(&mut self, target: &str) {
        if target.is_empty() {
            self.term_push_line("usage: pacman -ql <pkg>");
            return;
        }
        if !pkg::is_installed(target) {
            self.term_push_line("error: package is not installed.");
            return;
        }
        for file in pkg::installed_files(target) {
            self.term_push_line(&file);
        }
    }

    fn term_pacman_install(&mut self, target: &str) {
        if target.is_empty() {
            self.term_push_line("usage: pacman -s <pkg>");
            return;
        }
        let order = match pkg::resolve_order(target) {
            Ok(order) => order,
            Err(error) => {
                self.term_pkg_error(error);
                return;
            }
        };
        self.term_push_line(":: resolving dependencies...");
        for name in &order {
            if pkg::is_installed(name) {
                self.term_push_parts(&[":: ", name, " is up to date"]);
                continue;
            }
            self.term_push_parts(&[":: installing ", name]);
            if let Err(error) = pkg::install(name) {
                self.term_pkg_error(error);
                return;
            }
        }
        self.term_push_parts(&["package: installed ", target]);
        self.sync_packages();
        self.damage_window_state();
        if target.eq_ignore_ascii_case("firefox") {
            self.term_push_line("browser set to /usr/bin/firefox");
            self.term_push_line("html/http associations in mimeapps.");
        }
    }

    fn term_pacman_remove(&mut self, target: &str) {
        if target.is_empty() {
            self.term_push_line("usage: pacman -r <pkg>");
            return;
        }
        match pkg::remove(target) {
            Ok(()) => {
                self.term_push_parts(&["package: removed ", target]);
                self.sync_packages();
                self.damage_window_state();
            }
            Err(error) => self.term_pkg_error(error),
        }
    }

    fn term_pkg_error(&mut self, error: pkg::Error) {
        let network = matches!(error, pkg::Error::Network(_));
        let message = error.message();
        self.term_push_parts(&["error: ", message.as_str()]);
        if network {
            self.term_push_line("tip: the repo server is unreachable.");
            self.term_push_line("start scripts/serve-repo.sh on the host,");
            self.term_push_line("then run 'pacman -sy' again.");
        }
    }

    fn term_packages(&mut self) {
        self.windows[WIN_PACKAGES].open = true;
        self.bring_to_front(WIN_PACKAGES);
        self.term_push_line("opening package manager...");
        crate::serial_println!("PACMAN: manager opened");
        self.damage_window_state();
    }

    fn term_close(&mut self) {
        self.windows[WIN_TERMINAL].open = false;
        self.drag = None;
        self.damage(self.window_outer_rect(WIN_TERMINAL));
        self.damage_window_state();
    }

    // ------------------------------------------------------------------
    // Pixel primitives
    // ------------------------------------------------------------------

    fn encode_pixel(&self, color: Rgb) -> [u8; 4] {
        match self.format {
            PixelFormat::Bgr => [color.2, color.1, color.0, 0],
            PixelFormat::Rgb => [color.0, color.1, color.2, 0],
            PixelFormat::U8 => {
                let luma = ((u16::from(color.0) * 77
                    + u16::from(color.1) * 150
                    + u16::from(color.2) * 29)
                    >> 8) as u8;
                [luma, 0, 0, 0]
            }
            _ => [color.2, color.1, color.0, 0],
        }
    }

    fn put_pixel(&self, buf: &mut [u8], x: usize, y: usize, color: Rgb) {
        if x >= self.width || y >= self.height || self.bpp == 0 {
            return;
        }
        let index = (y * self.stride + x) * self.bpp;
        let encoded = self.encode_pixel(color);
        if self.bpp == 3 {
            if index + 3 <= buf.len() {
                buf[index] = encoded[0];
                buf[index + 1] = encoded[1];
                buf[index + 2] = encoded[2];
            }
        } else {
            let bytes = self.bpp.min(encoded.len());
            if index + bytes <= buf.len() {
                buf[index..index + bytes].copy_from_slice(&encoded[..bytes]);
            }
        }
    }

    fn fill_rect(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        w: usize,
        h: usize,
        color: Rgb,
    ) {
        if w == 0 || h == 0 || self.bpp == 0 {
            return;
        }

        let target = Rect { x, y, w, h };
        let Some(area) = self.clip.intersect(target) else {
            return;
        };
        let x0 = area.x.max(0) as usize;
        let y0 = area.y.max(0) as usize;
        let x1 = (area.x + area.w as isize).clamp(0, self.width as isize) as usize;
        let y1 = (area.y + area.h as isize).clamp(0, self.height as isize) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let encoded = self.encode_pixel(color);
        let bpp = self.bpp;
        let span_bytes = (x1 - x0) * bpp;
        for py in y0..y1 {
            let row_start = (py * self.stride + x0) * bpp;
            let row_end = row_start + span_bytes;
            if row_end > buf.len() {
                continue;
            }
            let row = &mut buf[row_start..row_end];
            if bpp == 3 {
                fill_row_3(row, encoded[0], encoded[1], encoded[2]);
            } else {
                let bytes = bpp.min(encoded.len());
                for pixel in row.chunks_exact_mut(bpp) {
                    pixel[..bytes].copy_from_slice(&encoded[..bytes]);
                }
            }
        }
    }

    fn draw_rect_outline(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        w: usize,
        h: usize,
        color: Rgb,
    ) {
        if w == 0 || h == 0 {
            return;
        }
        self.fill_rect(buf, x, y, w, 1, color);
        self.fill_rect(buf, x, y + h as isize - 1, w, 1, color);
        self.fill_rect(buf, x, y, 1, h, color);
        self.fill_rect(buf, x + w as isize - 1, y, 1, h, color);
    }

    /// Fill a rectangle whose top two corners are rounded.
    fn fill_rounded_top(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        w: usize,
        h: usize,
        radius: usize,
        color: Rgb,
    ) {
        let radius = radius.min(w / 2).min(h) as isize;
        if radius == 0 {
            self.fill_rect(buf, x, y, w, h, color);
            return;
        }
        for row in 0..h as isize {
            let inset = top_corner_inset(row, radius) as usize;
            self.fill_rect(
                buf,
                x + inset as isize,
                y + row,
                w - inset * 2,
                1,
                color,
            );
        }
    }

    /// Fill a rectangle with all four corners rounded.
    fn fill_rounded(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        w: usize,
        h: usize,
        radius: usize,
        color: Rgb,
    ) {
        let radius = radius.min(w / 2).min(h / 2) as isize;
        if radius == 0 {
            self.fill_rect(buf, x, y, w, h, color);
            return;
        }
        for row in 0..h as isize {
            let inset = rounded_corner_inset(row, h as isize, radius) as usize;
            self.fill_rect(
                buf,
                x + inset as isize,
                y + row,
                w - inset * 2,
                1,
                color,
            );
        }
    }

    fn fill_circle(
        &self,
        buf: &mut [u8],
        cx: isize,
        cy: isize,
        radius: isize,
        color: Rgb,
    ) {
        if radius <= 0 {
            return;
        }
        for dy in -radius..=radius {
            let mut dx = 0isize;
            while (dx + 1) * (dx + 1) + dy * dy <= radius * radius {
                dx += 1;
            }
            self.fill_rect(
                buf,
                cx - dx,
                cy + dy,
                (dx * 2 + 1) as usize,
                1,
                color,
            );
        }
    }

    fn draw_snap_preview(&self, buf: &mut [u8], rect: Rect) {
        let edge = Rgb(206, 232, 255);
        let glow = Rgb(120, 176, 232);
        self.draw_rect_outline(buf, rect.x + 2, rect.y + 2, rect.w.saturating_sub(4), rect.h.saturating_sub(4), glow);
        self.draw_rect_outline(buf, rect.x + 3, rect.y + 3, rect.w.saturating_sub(6), rect.h.saturating_sub(6), edge);
        let label = Rect {
            x: rect.x + 3,
            y: rect.y + 3,
            w: rect.w.saturating_sub(6),
            h: 26,
        };
        self.fill_rect(buf, label.x, label.y, label.w, label.h, Rgb(176, 214, 248));
        self.draw_text(buf, label.x + 10, label.y + 6, 2, "move window here", Rgb(24, 52, 92));
    }

    fn draw_power_dialog(&self, buf: &mut [u8]) {
        let rect = self.power_dialog_rect();
        self.fill_rounded(buf, rect.x + 5, rect.y + 6, rect.w, rect.h, WINDOW_RADIUS, SHADOW);
        self.fill_rounded_top(buf, rect.x - 1, rect.y - 1, rect.w + 2, rect.h + 2, WINDOW_RADIUS + 1, WIN_BORDER);
        self.fill_rounded_top(buf, rect.x, rect.y, rect.w, rect.h, WINDOW_RADIUS, WIN_BG);
        for row in 0..26usize {
            let color = Rgb(
                lerp(TITLE_GLASS_TOP.0, TITLE_GLASS_BOTTOM.0, row as i32 * 255 / 25),
                lerp(TITLE_GLASS_TOP.1, TITLE_GLASS_BOTTOM.1, row as i32 * 255 / 25),
                lerp(TITLE_GLASS_TOP.2, TITLE_GLASS_BOTTOM.2, row as i32 * 255 / 25),
            );
            self.fill_rect(buf, rect.x + 1, rect.y + row as isize + 1, rect.w.saturating_sub(2), 1, color);
        }
        self.draw_text(buf, rect.x + 16, rect.y + 10, 2, "shut down rust os?", TITLE_TEXT);
        self.draw_text(
            buf,
            rect.x + 16,
            rect.y + 48,
            1,
            "choose what the computer should do.",
            TEXT_MUTED,
        );

        for action in PowerAction::ALL {
            let button = self.power_button_rect(action);
            let hovered = self.hover == Hover::Power(action);
            let fill = if action == PowerAction::ShutDown {
                if hovered {
                    CLOSE_HOVER
                } else {
                    CLOSE_BG
                }
            } else if hovered {
                BTN_HOVER
            } else {
                BTN_FACE
            };
            let text = if action == PowerAction::ShutDown {
                TEXT_LIGHT
            } else {
                TEXT_DARK
            };
            self.fill_rect(buf, button.x, button.y, button.w, button.h, fill);
            self.draw_rect_outline(buf, button.x, button.y, button.w, button.h, WIN_BORDER);
            self.draw_text_centered(buf, button, 1, action.label(), text);
        }
    }

    // ------------------------------------------------------------------
    // Text
    // ------------------------------------------------------------------

    fn draw_char(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        scale: usize,
        byte: u8,
        color: Rgb,
    ) {
        let rows = font_rows(byte);
        let s = scale as isize;
        for (row_index, &bits) in rows.iter().enumerate() {
            for col in 0..5usize {
                if (bits & (1 << (4 - col))) != 0 {
                    self.fill_rect(
                        buf,
                        x + col as isize * s,
                        y + row_index as isize * s,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
    }

    /// Draw one line of Unicode text. The glyph table is indexed by Latin-2
    /// code points, so each character is mapped before it is painted; this is
    /// what makes `áéíóöőúüű` show up inside web pages.
    fn draw_text(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        scale: usize,
        text: &str,
        color: Rgb,
    ) {
        if scale == 0 {
            return;
        }
        let step = (6 * scale) as isize;
        let mut cursor_x = x;
        for ch in text.chars() {
            let byte = latin2_for(ch).unwrap_or(b'?');
            self.draw_char(buf, cursor_x, y, scale, byte, color);
            cursor_x += step;
        }
    }

    /// Draw raw bytes: the glyph table also has Latin-2 accent code points.
    fn draw_text_bytes(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        scale: usize,
        bytes: &[u8],
        color: Rgb,
    ) {
        if scale == 0 {
            return;
        }
        let step = (6 * scale) as isize;
        let mut cursor_x = x;
        for &byte in bytes {
            self.draw_char(buf, cursor_x, y, scale, byte, color);
            cursor_x += step;
        }
    }

    fn draw_text_centered(
        &self,
        buf: &mut [u8],
        rect: Rect,
        scale: usize,
        text: &str,
        color: Rgb,
    ) {
        let text_w = (text.chars().count() * 6 * scale) as isize;
        let text_h = (7 * scale) as isize;
        let x = rect.x + ((rect.w as isize - text_w) / 2).max(0);
        let y = rect.y + ((rect.h as isize - text_h) / 2).max(0);
        self.draw_text(buf, x, y, scale, text, color);
    }

    /// Draw a run with the outline font, blending coverage into the frame.
    ///
    /// `y` is the top of the line box (the engine adds the ascent to find the
    /// baseline), and the return value is the measured width, so links can
    /// underline exactly the pixels they drew.
    pub(super) fn draw_rich_text(
        &self,
        buf: &mut [u8],
        x: isize,
        y: isize,
        px: usize,
        face: crate::text::Face,
        text: &str,
        color: Rgb,
    ) -> usize {
        if text.is_empty() || self.bpp == 0 {
            return 0;
        }
        let encoded = self.encode_pixel(color);
        let bpp = self.bpp;
        let stride = self.stride;
        let width = self.width as isize;
        let height = self.height as isize;
        let clip = self.clip;
        let bytes = bpp.min(encoded.len());
        let mut plot = |px: isize, py: isize, coverage: u8| {
            if px < clip.x
                || py < clip.y
                || px >= clip.x + clip.w as isize
                || py >= clip.y + clip.h as isize
                || px < 0
                || py < 0
                || px >= width
                || py >= height
            {
                return;
            }
            let offset = (py as usize * stride + px as usize) * bpp;
            let Some(pixel) = buf.get_mut(offset..offset + bytes) else {
                return;
            };
            if coverage >= 255 {
                pixel.copy_from_slice(&encoded[..bytes]);
            } else {
                let alpha = u32::from(coverage);
                for channel in 0..bytes {
                    let dst = u32::from(pixel[channel]);
                    let src = u32::from(encoded[channel]);
                    pixel[channel] = ((dst * (255 - alpha) + src * alpha) / 255) as u8;
                }
            }
        };
        crate::text::draw(text, x, y, px, face, &mut plot)
    }

    // ------------------------------------------------------------------
    // Full desktop rendering
    // ------------------------------------------------------------------

    fn draw_background(&self, buf: &mut [u8]) {
        let height = self.height;
        let y0 = self.clip.y.max(0) as usize;
        let y1 = (self.clip.y + self.clip.h as isize).clamp(0, height as isize) as usize;
        for y in y0..y1 {
            let t = if height > 1 {
                (y * 255 / (height - 1)) as i32
            } else {
                0
            };
            let color = if t < 128 {
                let t = t * 2;
                Rgb(
                    lerp(DESKTOP_TOP.0, DESKTOP_MID.0, t),
                    lerp(DESKTOP_TOP.1, DESKTOP_MID.1, t),
                    lerp(DESKTOP_TOP.2, DESKTOP_MID.2, t),
                )
            } else {
                let t = (t - 128) * 2;
                Rgb(
                    lerp(DESKTOP_MID.0, DESKTOP_BOTTOM.0, t),
                    lerp(DESKTOP_MID.1, DESKTOP_BOTTOM.1, t),
                    lerp(DESKTOP_MID.2, DESKTOP_BOTTOM.2, t),
                )
            };
            self.fill_rect(buf, 0, y as isize, self.width, 1, color);
        }

        let mark_x = self.width as isize - 108;
        self.draw_text(buf, mark_x, 16, 2, "rust os", DESKTOP_MARK);
        self.draw_text(buf, mark_x + 4, 38, 1, "desktop", DESKTOP_MARK);
    }

    fn draw_window(&self, buf: &mut [u8], idx: usize, active: bool) {
        let window = self.windows[idx];
        if self.clip.intersect(window_outer(window)).is_none() {
            return;
        }

        // Flat frame and body with rounded top corners. The frame doubles as
        // the focus ring: the active window gets a cool accent edge, the
        // others keep the neutral frame so focus is readable at a glance.
        let frame = if active { WIN_FRAME_ACTIVE } else { WIN_BORDER };
        self.fill_rounded_top(
            buf,
            window.x - 1,
            window.y - 1,
            window.w + 2,
            window.h + 2,
            WINDOW_RADIUS + 1,
            frame,
        );
        self.fill_rounded_top(
            buf,
            window.x,
            window.y,
            window.w,
            window.h,
            WINDOW_RADIUS,
            WIN_BG,
        );

        // Flat title bar: one solid colour, a hairline edge and a light text
        // tone on the active window.
        let (bar_bg, bar_edge, bar_text, glyph) = if active {
            (
                Rgb(44, 68, 100),
                Rgb(30, 48, 72),
                Rgb(240, 246, 252),
                Rgb(224, 236, 248),
            )
        } else {
            (
                Rgb(235, 239, 244),
                SEPARATOR,
                Rgb(104, 116, 132),
                Rgb(126, 138, 154),
            )
        };
        let title_h = TITLEBAR_H;
        for row in 0..title_h {
            let inset = top_corner_inset(row as isize, WINDOW_RADIUS as isize) as usize;
            self.fill_rect(
                buf,
                window.x + inset as isize,
                window.y + row as isize,
                window.w - inset * 2,
                1,
                bar_bg,
            );
        }
        self.fill_rect(
            buf,
            window.x + 1,
            window.y + TITLEBAR_H as isize - 1,
            window.w.saturating_sub(2),
            1,
            bar_edge,
        );

        // Application icon and title text.
        let icon_y = window.y + (TITLEBAR_H as isize - 16) / 2;
        self.fill_rounded(buf, window.x + 9, icon_y, 16, 16, 3, ICON_BG);
        if window.kind == WindowKind::Terminal {
            // Windows Command Prompt icon: a dark console with a white prompt.
            self.fill_rect(buf, window.x + 12, icon_y + 4, 10, 9, Rgb(16, 16, 16));
            self.fill_rect(buf, window.x + 12, icon_y + 4, 10, 2, Rgb(226, 226, 226));
            self.draw_text(buf, window.x + 14, icon_y + 7, 1, ">", Rgb(240, 240, 240));
            self.fill_rect(buf, window.x + 12, icon_y + 13, 10, 1, Rgb(150, 150, 150));
        } else {
            self.fill_rect(buf, window.x + 13, icon_y + 4, 8, 8, ICON_FG);
            self.fill_rect(buf, window.x + 13, icon_y + 4, 3, 3, ICON_BG);
        }
        self.draw_text(
            buf,
            window.x + 31,
            window.y + 8,
            2,
            window.title,
            bar_text,
        );

        // Window control buttons.
        for button in TitleButton::ALL {
            let rect = self.title_button_rect(idx, button);
            let hovered = self.hover == Hover::Title(idx, button);
            let close = button == TitleButton::Close;
            let fill = if close {
                if hovered {
                    CLOSE_HOVER
                } else {
                    CLOSE_BG
                }
            } else if hovered {
                if active {
                    Rgb(66, 94, 128)
                } else {
                    Rgb(214, 222, 232)
                }
            } else {
                bar_bg
            };
            if close || hovered {
                self.fill_rounded(buf, rect.x, rect.y, rect.w, rect.h, 4, fill);
                self.draw_rect_outline(buf, rect.x, rect.y, rect.w, rect.h, if close {
                    Rgb(140, 32, 30)
                } else {
                    bar_edge
                });
            }
            let glyph = if close { TEXT_LIGHT } else { glyph };
            match button {
                TitleButton::Minimize => {
                    self.fill_rect(buf, rect.x + 10, rect.y + rect.h as isize - 8, 10, 2, glyph);
                }
                TitleButton::Maximize => {
                    if window.state == WindowState::Maximized {
                        self.draw_rect_outline(buf, rect.x + 9, rect.y + 8, 9, 8, glyph);
                        self.fill_rect(buf, rect.x + 12, rect.y + 5, 9, 8, fill);
                        self.draw_rect_outline(buf, rect.x + 12, rect.y + 5, 9, 8, glyph);
                        self.fill_rect(buf, rect.x + 12, rect.y + 5, 9, 2, glyph);
                    } else {
                        self.draw_rect_outline(buf, rect.x + 9, rect.y + 7, 12, 9, glyph);
                        self.fill_rect(buf, rect.x + 9, rect.y + 7, 12, 2, glyph);
                    }
                }
                TitleButton::Close => {
                    let base_x = rect.x + 10;
                    let base_y = rect.y + 6;
                    for step in 0..10isize {
                        self.fill_rect(buf, base_x + step, base_y + step, 2, 2, glyph);
                        self.fill_rect(buf, base_x + 9 - step, base_y + step, 2, 2, glyph);
                    }
                }
            }
        }

        match window.kind {
            WindowKind::Welcome => {
                self.draw_text(buf, window.x + 24, window.y + 44, 3, "welcome", ACCENT);
                self.fill_rect(
                    buf,
                    window.x + 24,
                    window.y + 78,
                    window.w.saturating_sub(48),
                    1,
                    SEPARATOR,
                );
                self.draw_text(
                    buf,
                    window.x + 24,
                    window.y + 94,
                    2,
                    "drag the title bar to move",
                    TEXT_DARK,
                );
                self.draw_text(
                    buf,
                    window.x + 24,
                    window.y + 118,
                    2,
                    "click x to close a window",
                    TEXT_DARK,
                );
                self.draw_text(
                    buf,
                    window.x + 24,
                    window.y + 142,
                    2,
                    "menu or taskbar to reopen",
                    TEXT_DARK,
                );
                self.draw_text(
                    buf,
                    window.x + 24,
                    window.y + 166,
                    2,
                    "the counter logs to com1",
                    TEXT_DARK,
                );
            }
            WindowKind::Counter => {
                self.draw_text(
                    buf,
                    window.x + 26,
                    window.y + 46,
                    2,
                    "click count",
                    TEXT_DARK,
                );

                let mut number_buffer = [0u8; 10];
                let number = u32_to_str(self.clicks, &mut number_buffer);
                self.draw_text(buf, window.x + 26, window.y + 66, 4, number, ACCENT);

                let button = self.counter_button_rect(idx);
                let button_color = if self.hover == Hover::Counter {
                    BTN_HOVER
                } else {
                    BTN_FACE
                };
                self.fill_rect(
                    buf,
                    button.x,
                    button.y,
                    button.w,
                    button.h,
                    button_color,
                );
                self.draw_rect_outline(
                    buf,
                    button.x,
                    button.y,
                    button.w,
                    button.h,
                    WIN_BORDER,
                );
                self.draw_text_centered(buf, button, 2, "click me +1", TEXT_DARK);

                self.draw_text(
                    buf,
                    window.x + 26,
                    window.y + 188,
                    1,
                    "clicks are logged to com1 (0x3f8)",
                    TEXT_MUTED,
                );
            }
            WindowKind::Terminal => self.draw_terminal(buf, window),
            WindowKind::Browser => {
                self.draw_browser(buf, window);
                self.draw_browser_panel(buf, window);
            }
            WindowKind::Notes => self.draw_editor(buf, window),
            WindowKind::Packages => self.draw_packages(buf, window),
            WindowKind::Files => self.draw_files(buf, window),
        }
    }

    fn content_rect(&self, window: Window) -> Rect {
        Rect {
            x: window.x + 1,
            y: window.y + TITLEBAR_H as isize,
            w: window.w.saturating_sub(2),
            h: window.h.saturating_sub(TITLEBAR_H + 1),
        }
    }

    fn draw_terminal(&self, buf: &mut [u8], window: Window) {
        let content = self.content_rect(window);
        self.fill_rect(buf, content.x, content.y, content.w, content.h, TERM_BG);

        let scale = 2usize;
        let step = (6 * scale) as isize;
        let line_h = TERM_LINE_H;
        let left = content.x + 10;
        let top = content.y + 8;
        let rows = self.term_rows();
        let total = self.terminal_count;
        let max_scroll = total.saturating_sub(rows);
        let scroll = self.terminal_scroll.min(max_scroll);
        let end = total - scroll;
        let start = end.saturating_sub(rows);

        for row in 0..(end - start) {
            let line = self.term_line(start + row);
            self.draw_text_bytes(
                buf,
                left,
                top + (row * line_h) as isize,
                scale,
                line,
                TERM_TEXT,
            );
        }

        // The input line stays on the bottom row, like the Windows console.
        let input_y = top + (rows * line_h) as isize;
        let mut prompt = [0u8; 96];
        let prompt_len = self.term_prompt(&mut prompt);
        let prompt_text = core::str::from_utf8(&prompt[..prompt_len]).unwrap_or("c:\\>");
        let max_cols = (content
            .w
            .saturating_sub(20 + TERM_SCROLLBAR_W)
            / (6 * scale))
            .max(8);
        let shown_prompt = if prompt_text.len() > max_cols.saturating_sub(2) {
            &prompt_text[prompt_text.len() - (max_cols - 2)..]
        } else {
            prompt_text
        };
        self.draw_text(buf, left, input_y, scale, shown_prompt, TERM_PROMPT);
        let input_x = left + shown_prompt.len() as isize * step;
        let input_cols = max_cols.saturating_sub(shown_prompt.len()).max(4);
        let cursor = self.terminal_cursor.min(self.terminal_input_len);
        // Keep the insertion point visible on a long command line.
        let view_start = if cursor >= input_cols {
            cursor + 1 - input_cols
        } else {
            0
        };
        let view_end = (view_start + input_cols).min(self.terminal_input_len);
        self.draw_text_bytes(
            buf,
            input_x,
            input_y,
            scale,
            &self.terminal_input[view_start..view_end],
            TERM_TEXT,
        );
        let cursor_x = input_x + (cursor - view_start) as isize * step;
        self.fill_rect(buf, cursor_x, input_y, 3, 14, TERM_CURSOR);
        // A dim marker when the line scrolls under the prompt.
        if view_start > 0 {
            self.fill_rect(buf, left, input_y + 14, 14, 1, TERM_PROMPT);
        }

        self.draw_terminal_scrollbar(buf);
    }

    fn draw_terminal_scrollbar(&self, buf: &mut [u8]) {
        let (up, down, track) = self.term_scrollbar_rects();
        self.fill_rect(buf, up.x, up.y, up.w, up.h, TERM_SCROLL_TRACK);
        self.fill_rect(buf, down.x, down.y, down.w, down.h, TERM_SCROLL_TRACK);
        self.fill_rect(buf, track.x, track.y, track.w, track.h, TERM_SCROLL_TRACK);
        self.fill_rect(buf, up.x, up.y, up.w as usize, 1, TERM_SCROLL_EDGE);
        self.fill_rect(
            buf,
            up.x,
            up.y,
            1,
            up.h + track.h + down.h,
            TERM_SCROLL_EDGE,
        );

        // Classic Windows arrows: a small solid triangle in each end cap.
        let cx = up.x + up.w as isize / 2;
        for row in 0..5isize {
            let width = ((row + 1) * 2 - 1) as usize;
            let x = cx - width as isize / 2;
            self.fill_rect(buf, x, up.y + 4 + row, width, 1, TERM_SCROLL_ARROW);
            self.fill_rect(
                buf,
                x,
                down.y + down.h as isize - 5 - row,
                width,
                1,
                TERM_SCROLL_ARROW,
            );
        }

        let thumb = self.term_thumb_rect();
        let color = if matches!(self.drag, Some(Drag::TermScroll { .. })) {
            TERM_SCROLL_THUMB_HOT
        } else {
            TERM_SCROLL_THUMB
        };
        self.fill_rect(
            buf,
            thumb.x + 2,
            thumb.y,
            thumb.w.saturating_sub(4),
            thumb.h,
            color,
        );
        self.fill_rect(
            buf,
            thumb.x + 2,
            thumb.y,
            thumb.w.saturating_sub(4),
            1,
            TERM_SCROLL_EDGE,
        );
    }


    fn draw_packages(&self, buf: &mut [u8], window: Window) {
        let content = self.content_rect(window);
        self.fill_rect(buf, content.x, content.y, content.w, content.h, PAGE_BG);
        self.fill_rect(buf, content.x, content.y, content.w, 34, TOOLBAR_BG);
        self.draw_text(
            buf,
            content.x + 14,
            content.y + 10,
            2,
            "package manager",
            TEXT_DARK,
        );
        self.fill_rect(buf, content.x, content.y + 34, content.w, 2, FIREFOX_ORANGE);

        for (index, spec) in pkg::SPECS.iter().enumerate() {
            let row = self.package_row_rect(index);
            let installed = pkg::installed(index);
            self.fill_rect(buf, row.x, row.y, row.w, row.h, WIN_BG);
            self.draw_rect_outline(buf, row.x, row.y, row.w, row.h, WIN_BORDER);
            self.draw_text(
                buf,
                row.x + 12,
                row.y + 6,
                2,
                package_title(spec),
                TEXT_DARK,
            );
            self.draw_text(
                buf,
                row.x + 12,
                row.y + 26,
                1,
                spec.description,
                TEXT_MUTED,
            );
            if installed {
                if let Some(required) = pkg::required_by(spec.name) {
                    self.draw_text(buf, row.x + 12, row.y + 40, 1, "required by", TEXT_MUTED);
                    self.draw_text(buf, row.x + 84, row.y + 40, 1, required, TEXT_MUTED);
                } else {
                    self.draw_text(buf, row.x + 12, row.y + 40, 1, "installed", START_IDLE);
                    if spec.app.is_some() {
                        self.draw_package_button(
                            buf,
                            index,
                            PackageAction::Launch,
                            "launch",
                            ACCENT,
                        );
                    }
                    self.draw_package_button(
                        buf,
                        index,
                        PackageAction::Remove,
                        "remove",
                        CLOSE_BG,
                    );
                }
            } else {
                self.draw_text(buf, row.x + 12, row.y + 40, 1, "available", TEXT_MUTED);
                self.draw_package_button(buf, index, PackageAction::Install, "install", START_IDLE);
            }
        }

        self.draw_text(
            buf,
            content.x + 14,
            content.y + content.h as isize - 16,
            1,
            "embedded pacman repository",
            TEXT_MUTED,
        );
    }

    fn draw_files(&self, buf: &mut [u8], window: Window) {
        let content = self.content_rect(window);
        self.fill_rect(buf, content.x, content.y, content.w, content.h, PAGE_BG);
        self.fill_rect(
            buf,
            content.x,
            content.y,
            content.w,
            FM_TOOLBAR_H,
            TOOLBAR_BG,
        );

        for action in FmAction::ALL {
            let rect = self.fm_button_rect(action);
            let fill = if self.hover == Hover::FmButton(action) {
                BTN_HOVER
            } else {
                BTN_FACE
            };
            self.fill_rect(buf, rect.x, rect.y, rect.w, rect.h, fill);
            self.draw_rect_outline(buf, rect.x, rect.y, rect.w, rect.h, WIN_BORDER);
            self.draw_text_centered(buf, rect, 1, action.label(), TEXT_DARK);
        }
        self.fill_rect(
            buf,
            content.x,
            content.y + FM_TOOLBAR_H as isize,
            content.w,
            2,
            TASKBAR_ACCENT,
        );

        let bar = Rect {
            x: content.x + 8,
            y: content.y + FM_TOOLBAR_H as isize + 8,
            w: content.w.saturating_sub(16),
            h: 20,
        };
        self.fill_rect(buf, bar.x, bar.y, bar.w, bar.h, WIN_BG);
        self.draw_rect_outline(buf, bar.x, bar.y, bar.w, bar.h, SEPARATOR);
        let path_chars = (bar.w.saturating_sub(12) / 6).max(4);
        self.draw_text(
            buf,
            bar.x + 6,
            bar.y + 7,
            1,
            clip_text(&self.fm_path, path_chars),
            TEXT_DARK,
        );

        let list = self.fm_list_rect();
        self.fill_rect(buf, list.x, list.y, list.w, list.h, WIN_BG);
        self.draw_rect_outline(buf, list.x, list.y, list.w, list.h, SEPARATOR);

        let visible = self.fm_visible_rows();
        for slot in 0..visible {
            let index = self.fm_scroll + slot;
            if index >= self.fm_entries.len() {
                break;
            }
            let entry = &self.fm_entries[index];
            let row = self.fm_row_rect(slot);
            let selected = self.fm_is_selected(index);
            let hovered = self.hover == Hover::FmRow(index);
            let drop_target = self
                .fm_drag
                .as_ref()
                .and_then(|drag| drag.drop)
                .map(|dropped| dropped == index)
                .unwrap_or(false);
            let fill = if drop_target {
                DROP_TARGET
            } else if selected {
                ACCENT
            } else if hovered {
                BTN_HOVER
            } else {
                PAGE_BG
            };
            self.fill_rect(buf, row.x, row.y, row.w, row.h, fill);
            if drop_target {
                self.draw_rect_outline(buf, row.x, row.y, row.w, row.h, ACCENT);
            }
            if !selected && !drop_target {
                self.fill_rect(
                    buf,
                    row.x,
                    row.y + row.h as isize - 1,
                    row.w,
                    1,
                    SEPARATOR,
                );
            }
            // The focus row keeps a thin outline when Ctrl+click took it out
            // of the selection, so the keyboard target stays visible.
            if index == self.fm_selected && !selected && !drop_target {
                self.draw_rect_outline(buf, row.x, row.y, row.w, row.h, SEPARATOR);
            }

            let icon_x = row.x + 8;
            let icon_y = row.y + 7;
            if entry.is_dir {
                self.fill_rect(buf, icon_x, icon_y + 2, 13, 10, NOTE_HEADER);
                self.fill_rect(buf, icon_x, icon_y, 6, 3, NOTE_HEADER);
                self.draw_rect_outline(buf, icon_x, icon_y + 2, 13, 10, TEXT_MUTED);
            } else {
                self.fill_rect(buf, icon_x + 1, icon_y, 10, 13, WIN_BG);
                self.draw_rect_outline(buf, icon_x + 1, icon_y, 10, 13, TEXT_MUTED);
            }

            let text_color = if selected { TEXT_LIGHT } else { TEXT_DARK };
            let name_chars = (row.w.saturating_sub(150) / 6).max(4);
            self.draw_text(
                buf,
                row.x + 28,
                row.y + 8,
                1,
                clip_text(&entry.name, name_chars),
                text_color,
            );

            if !entry.is_dir {
                let mut size_buffer = [0u8; 10];
                let size = u32_to_str(entry.size as u32, &mut size_buffer);
                let width = (size.len() * 6) as isize;
                let color = if selected { TEXT_LIGHT } else { TEXT_MUTED };
                self.draw_text(
                    buf,
                    row.x + row.w as isize - width - 10,
                    row.y + 8,
                    1,
                    size,
                    color,
                );
            }
        }

        let status_y = content.y + content.h as isize - FM_STATUS_H as isize;
        self.fill_rect(buf, content.x, status_y, content.w, 1, SEPARATOR);
        let status_chars = (content.w.saturating_sub(20) / 6).max(4);
        // With a group selected the status line reports the count, which is
        // the quickest confirmation that Ctrl/Shift clicking worked.
        let count = self.fm_selection_count();
        let status = if count > 1 {
            format!("{} of {} selected", count, self.fm_entries.len())
        } else {
            self.fm_message.clone()
        };
        self.draw_text(
            buf,
            content.x + 10,
            status_y + 7,
            1,
            clip_text(&status, status_chars),
            TEXT_MUTED,
        );

        if let Some(prompt) = self.fm_prompt.as_ref() {
            self.draw_fm_prompt(buf, prompt);
        }
    }

    fn draw_fm_prompt(&self, buf: &mut [u8], prompt: &FmPrompt) {
        let rect = self.fm_prompt_rect();
        self.fill_rect(buf, rect.x + 4, rect.y + 5, rect.w, rect.h, SHADOW);
        self.fill_rect(
            buf,
            rect.x - 1,
            rect.y - 1,
            rect.w + 2,
            rect.h + 2,
            WIN_BORDER,
        );
        self.fill_rect(buf, rect.x, rect.y, rect.w, rect.h, WIN_BG);

        let (title, hint) = match prompt.kind {
            FmPromptKind::NewDir => ("new directory", "enter = create   esc = cancel"),
            FmPromptKind::Rename => ("rename to", "enter = rename   esc = cancel"),
            FmPromptKind::ConfirmDelete => ("delete?", "enter = delete   esc = cancel"),
        };
        self.draw_text(buf, rect.x + 12, rect.y + 10, 2, title, ACCENT);

        if prompt.kind != FmPromptKind::ConfirmDelete {
            let field = Rect {
                x: rect.x + 12,
                y: rect.y + 34,
                w: rect.w.saturating_sub(24),
                h: 20,
            };
            self.fill_rect(buf, field.x, field.y, field.w, field.h, PAGE_BG);
            self.draw_rect_outline(buf, field.x, field.y, field.w, field.h, WIN_BORDER);
            let chars = (field.w.saturating_sub(10) / 6).max(4);
            self.draw_text(
                buf,
                field.x + 5,
                field.y + 7,
                1,
                clip_text(&prompt.buffer, chars),
                TEXT_DARK,
            );
        } else {
            let chars = (rect.w.saturating_sub(80) / 6).max(4);
            let name = clip_text(&prompt.buffer, chars);
            self.draw_text(buf, rect.x + 12, rect.y + 38, 1, "remove", TEXT_DARK);
            self.draw_text(buf, rect.x + 13 + 7 * 6, rect.y + 38, 1, name, TEXT_DARK);
        }
        self.draw_text(buf, rect.x + 12, rect.y + 62, 1, hint, TEXT_MUTED);
    }

    fn draw_package_button(
        &self,
        buf: &mut [u8],
        index: usize,
        action: PackageAction,
        label: &str,
        color: Rgb,
    ) {
        let rect = self.package_button_rect(index, action);
        let hovered = self.hover == Hover::PackageButton(index, action);
        let fill = if hovered {
            match action {
                PackageAction::Install => START_HOVER,
                PackageAction::Remove => CLOSE_HOVER,
                PackageAction::Launch => TASKBAR_ACCENT,
            }
        } else {
            color
        };
        self.fill_rect(buf, rect.x, rect.y, rect.w, rect.h, fill);
        self.draw_text_centered(buf, rect, 1, label, TEXT_LIGHT);
    }

    fn draw_menu(&self, buf: &mut [u8]) {
        let menu = self.menu_rect();
        if self.clip.intersect(menu_outer(menu)).is_none() {
            return;
        }

        self.fill_rounded(buf, menu.x + 5, menu.y + 6, menu.w, menu.h, 10, SHADOW);
        self.fill_rounded_top(buf, menu.x - 1, menu.y - 1, menu.w + 2, menu.h + 2, 11, MENU_EDGE);
        self.fill_rounded_top(buf, menu.x, menu.y, menu.w, menu.h, 10, MENU_BG);

        // Aero glass header band.
        for row in 0..38usize {
            let color = Rgb(
                lerp(TITLE_GLASS_TOP.0, MENU_BG.0, row as i32 * 255 / 37),
                lerp(TITLE_GLASS_TOP.1, MENU_BG.1, row as i32 * 255 / 37),
                lerp(TITLE_GLASS_TOP.2, MENU_BG.2, row as i32 * 255 / 37),
            );
            self.fill_rect(buf, menu.x + 1, menu.y + row as isize + 1, menu.w - 2, 1, color);
        }
        self.fill_rect(buf, menu.x + 12, menu.y + 1, menu.w.saturating_sub(24), 1, GLASS);
        self.fill_rect(buf, menu.x + 2, menu.y + 38, menu.w.saturating_sub(4), 1, MENU_EDGE);

        // Profile block.
        self.fill_rounded(buf, menu.x + 12, menu.y + 9, 22, 22, 11, ACCENT);
        self.fill_rect(buf, menu.x + 18, menu.y + 15, 10, 10, TITLE_GLASS_TOP);
        self.draw_text(buf, menu.x + 44, menu.y + 10, 2, "rust os", TITLE_TEXT);
        self.draw_text(buf, menu.x + 44, menu.y + 26, 1, "user", TEXT_MUTED);

        // Left column: installed programs.
        self.draw_text(buf, menu.x + 12, menu.y + 44, 1, "programs", TEXT_MUTED);
        for slot in 0..self.menu_matches.len() {
            let item = self.menu_program_rect(slot);
            if item.y + item.h as isize > menu.y + menu.h as isize - 56 {
                break;
            }
            let window = self.windows[self.menu_matches[slot]];
            let selected = self.hover == Hover::StartItem(slot)
                || (slot == self.menu_selected && !self.menu_search.is_empty());
            let color = if slot == self.menu_selected {
                ACCENT
            } else if selected {
                BTN_HOVER
            } else {
                MENU_PANEL
            };
            self.fill_rect(buf, item.x, item.y, item.w, item.h, color);
            self.fill_rounded(buf, item.x + 6, item.y + (item.h as isize - 16) / 2, 16, 16, 3, if slot == self.menu_selected { TITLE_GLASS_TOP } else { ICON_BG });
            self.fill_rect(buf, item.x + 10, item.y + (item.h as isize - 16) / 2 + 4, 8, 8, ICON_FG);
            self.draw_text(
                buf,
                item.x + 30,
                item.y + 9,
                2,
                window.title,
                if slot == self.menu_selected { TEXT_LIGHT } else { TEXT_DARK },
            );
        }

        // Divider between the columns.
        let split_x = menu.x + menu.w as isize * 3 / 5;
        self.fill_rect(buf, split_x, menu.y + 62, 1, menu.h.saturating_sub(122), SEPARATOR);

        // Right column: shell links.
        for (slot, link) in MenuLink::ALL.iter().enumerate() {
            let item = self.menu_link_rect(slot);
            let hovered = self.hover == Hover::StartLink(slot);
            if hovered {
                self.fill_rect(buf, item.x, item.y, item.w, item.h, BTN_HOVER);
            }
            self.fill_rect(buf, item.x + 6, item.y + 8, 10, 8, ACCENT);
            self.draw_text(
                buf,
                item.x + 22,
                item.y + 6,
                1,
                link.label(),
                TEXT_DARK,
            );
        }

        // Search field.
        let search = self.menu_search_rect();
        self.fill_rect(buf, search.x, search.y, search.w, search.h, MENU_PANEL);
        self.draw_rect_outline(buf, search.x, search.y, search.w, search.h, WIN_BORDER);
        self.fill_rect(buf, search.x + 1, search.y + 1, search.w.saturating_sub(2), 1, GLASS);
        let search_chars = (search.w.saturating_sub(14) / 6).max(4);
        if self.menu_search.is_empty() {
            self.draw_text(
                buf,
                search.x + 7,
                search.y + 9,
                1,
                "search programs",
                TEXT_MUTED,
            );
        } else {
            self.draw_text(
                buf,
                search.x + 7,
                search.y + 9,
                1,
                clip_text(&self.menu_search, search_chars),
                TEXT_DARK,
            );
        }

        // Power button in the lower right corner.
        let power = self.menu_power_rect();
        let power_fill = if self.hover == Hover::MenuPower {
            Rgb(244, 220, 220)
        } else {
            MENU_PANEL
        };
        self.fill_rounded(buf, power.x, power.y, power.w, power.h, 6, power_fill);
        self.draw_rect_outline(buf, power.x, power.y, power.w, power.h, WIN_BORDER);
        self.fill_circle(buf, power.x + power.w as isize / 2, power.y + power.h as isize / 2, 8, Rgb(186, 72, 68));
        self.fill_rect(buf, power.x + power.w as isize / 2 - 1, power.y + 11, 2, 9, TEXT_LIGHT);
        self.fill_rect(buf, power.x + power.w as isize / 2 - 3, power.y + 9, 6, 2, TEXT_LIGHT);
    }

    fn draw_taskbar(&self, buf: &mut [u8], active: Option<usize>) {
        let y = self.taskbar_y();
        let bar = Rect {
            x: 0,
            y,
            w: self.width,
            h: TASKBAR_H,
        };
        if self.clip.intersect(bar).is_none() {
            return;
        }

        // Flat dark bar with a single hairline along the top edge.
        self.fill_rect(buf, 0, y, self.width, TASKBAR_H, TASKBAR_BOTTOM);
        self.fill_rect(buf, 0, y, self.width, 1, Rgb(52, 64, 82));

        // Round Start orb.
        let orb = self.menu_button_rect();
        let cx = orb.x + orb.w as isize / 2;
        let cy = y + TASKBAR_H as isize / 2;
        let orb_color = if self.menu_open {
            START_ACTIVE
        } else if self.hover == Hover::Menu {
            START_HOVER
        } else {
            START_IDLE
        };
        self.fill_circle(buf, cx, cy, 18, Rgb(38, 48, 62));
        self.fill_circle(buf, cx, cy, 16, orb_color);
        let pane = Rgb(240, 250, 255);
        for (dx, dy) in [(0isize, 0isize), (7, 0), (0, 7), (7, 7)] {
            self.fill_rect(buf, cx - 8 + dx, cy - 8 + dy, 6, 6, pane);
        }

        // Task buttons, positioned by their visible slot.
        for idx in 0..WINDOW_COUNT {
            if self.task_slot(idx).is_none() {
                continue;
            }
            let button = self.task_button_rect(idx);
            let is_active = self.windows[idx].open && !self.windows[idx].minimized && active == Some(idx);
            let hovered = self.hover == Hover::Task(idx);
            let fill = if is_active {
                Rgb(62, 86, 118)
            } else if self.windows[idx].open {
                if hovered {
                    Rgb(56, 70, 92)
                } else {
                    Rgb(44, 56, 74)
                }
            } else if hovered {
                Rgb(40, 52, 68)
            } else {
                Rgb(38, 48, 62)
            };
            self.fill_rounded(buf, button.x, button.y, button.w, button.h, 4, fill);
            let text_color = if is_active || self.windows[idx].open {
                Rgb(238, 246, 255)
            } else {
                Rgb(158, 172, 192)
            };
            let label_chars = (button.w.saturating_sub(20) / 12).max(3);
            let label = if idx == WIN_TERMINAL {
                "cmd"
            } else {
                self.windows[idx].title
            };
            self.draw_text_centered(
                buf,
                button,
                2,
                clip_text(label, label_chars),
                text_color,
            );
            if is_active {
                self.fill_rect(
                    buf,
                    button.x + 6,
                    button.y + button.h as isize - 2,
                    button.w.saturating_sub(12),
                    2,
                    Rgb(126, 178, 240),
                );
            }
        }

        // Tray clock (uptime since boot). Formatted into a stack buffer so the
        // bump-allocated heap is not consumed once per repaint.
        let clock = self.clock_rect();
        self.fill_rect(buf, clock.x - 6, y + 4, 1, TASKBAR_H.saturating_sub(8), Rgb(58, 70, 88));
        let seconds = crate::millis() / 1000;
        let minutes = (seconds / 60) % 100;
        let text = [
            b'0' + (minutes / 10) as u8,
            b'0' + (minutes % 10) as u8,
            b':',
            b'0' + (seconds / 10 % 10) as u8,
            b'0' + (seconds % 10) as u8,
        ];
        let label = core::str::from_utf8(&text).unwrap_or("00:00");
        self.draw_text_centered(buf, clock, 2, label, Rgb(226, 238, 250));
    }

    pub fn render_full(&mut self, buf: &mut [u8], mx: usize, my: usize) {
        self.dirty = None;
        self.clip = self.screen_rect();
        self.cursor_active = false;
        self.draw_background(buf);
        let active = self.active_window();
        for &idx in self.z_order.iter() {
            if self.windows[idx].open {
                self.draw_window(buf, idx, active == Some(idx));
            }
        }

        if self.menu_open {
            self.draw_menu(buf);
        }
        if let Some(snap) = self.snap {
            self.draw_snap_preview(buf, snap);
        }
        if self.switcher.is_some() {
            self.draw_switcher(buf);
        }

        self.draw_taskbar(buf, active);
        if self.power_menu {
            self.draw_power_dialog(buf);
        }
        if self.ctx.is_some() {
            self.draw_ctx(buf);
        }
        self.draw_cursor(buf, mx, my);
        self.present = self.screen_rect();
    }

    // ------------------------------------------------------------------
    // Cursor with a save-under buffer
    // ------------------------------------------------------------------

    fn restore_cursor(&mut self, buf: &mut [u8]) {
        if !self.cursor_active {
            return;
        }
        self.cursor_active = false;

        let bytes = self.bpp.min(4);
        for py in 0..self.cursor_saved_h {
            let row = ((self.cursor_y + py) * self.stride + self.cursor_x) * self.bpp;
            for px in 0..self.cursor_saved_w {
                let dst = row + px * self.bpp;
                let src = (py * CURSOR_W + px) * 4;
                if dst + bytes <= buf.len() {
                    buf[dst..dst + bytes].copy_from_slice(&self.cursor_saved[src..src + bytes]);
                }
            }
        }
    }

    pub fn draw_cursor(&mut self, buf: &mut [u8], mx: usize, my: usize) {
        self.restore_cursor(buf);
        if self.width == 0 || self.height == 0 {
            return;
        }

        let mx = mx.min(self.width - 1);
        let my = my.min(self.height - 1);
        let save_w = CURSOR_W.min(self.width - mx);
        let save_h = CURSOR_H.min(self.height - my);
        if save_w == 0 || save_h == 0 {
            return;
        }

        let bytes = self.bpp.min(4);
        for py in 0..save_h {
            let row = ((my + py) * self.stride + mx) * self.bpp;
            for px in 0..save_w {
                let src = row + px * self.bpp;
                let dst = (py * CURSOR_W + px) * 4;
                if src + bytes <= buf.len() {
                    self.cursor_saved[dst..dst + bytes].copy_from_slice(&buf[src..src + bytes]);
                }
            }
        }
        self.cursor_x = mx;
        self.cursor_y = my;
        self.cursor_saved_w = save_w;
        self.cursor_saved_h = save_h;
        self.cursor_active = true;

        for (row, line) in CURSOR_SHAPE.iter().enumerate() {
            for (col, &cell) in line.as_bytes().iter().enumerate() {
                if cell == b'.' && cursor_has_filled_neighbor(row, col) {
                    self.put_pixel(buf, mx + col, my + row, CURSOR_OUTLINE);
                }
            }
        }
        for (row, line) in CURSOR_SHAPE.iter().enumerate() {
            for (col, &cell) in line.as_bytes().iter().enumerate() {
                if cell == b'X' {
                    self.put_pixel(buf, mx + col, my + row, CURSOR_FILL);
                }
            }
        }
    }
}

/// Fill a row of 3-byte pixels. The 24-byte pattern covers eight pixels, so
/// the bulk of the row is written with three 64-bit stores per iteration.
fn fill_row_3(row: &mut [u8], red: u8, green: u8, blue: u8) {
    let mut pattern = [0u8; 24];
    let mut index = 0;
    while index < 24 {
        pattern[index] = red;
        pattern[index + 1] = green;
        pattern[index + 2] = blue;
        index += 3;
    }
    let first = u64::from_ne_bytes(pattern[0..8].try_into().unwrap());
    let second = u64::from_ne_bytes(pattern[8..16].try_into().unwrap());
    let third = u64::from_ne_bytes(pattern[16..24].try_into().unwrap());

    let pointer = row.as_mut_ptr();
    let mut offset = 0;
    let mut remaining = row.len();
    while remaining >= 24 {
        unsafe {
            let pixel = pointer.add(offset);
            core::ptr::write_unaligned(pixel as *mut u64, first);
            core::ptr::write_unaligned(pixel.add(8) as *mut u64, second);
            core::ptr::write_unaligned(pixel.add(16) as *mut u64, third);
        }
        offset += 24;
        remaining -= 24;
    }
    while remaining >= 3 {
        unsafe {
            let pixel = pointer.add(offset);
            *pixel = red;
            *pixel.add(1) = green;
            *pixel.add(2) = blue;
        }
        offset += 3;
        remaining -= 3;
    }
}


/// the top row, keeping both the cap line and the baseline contour.


fn tree_bytes(path: &str) -> (usize, usize) {
    let mut files = 0usize;
    let mut bytes = 0usize;
    if let Some(size) = vfs::file_len(path) {
        return (1, size);
    }
    if let Ok(entries) = vfs::list(path) {
        for entry in entries {
            let mut child = String::from(path);
            if !child.ends_with('/') {
                child.push('/');
            }
            child.push_str(&entry.name);
            let (child_files, child_bytes) = tree_bytes(&child);
            files += child_files;
            bytes += child_bytes;
        }
    }
    (files, bytes)
}

/// Collect a depth-limited directory tree, one entry per line.
fn tree_lines(path: &str, prefix: &str, depth: usize, out: &mut Vec<String>) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = vfs::list(path) else {
        return;
    };
    let count = entries.len();
    for (index, entry) in entries.iter().enumerate() {
        let last = index + 1 == count;
        let mut line = String::from(prefix);
        line.push_str(if last { "`-- " } else { "|-- " });
        line.push_str(&entry.name);
        if entry.is_dir {
            line.push('/');
        }
        out.push(line);

        if entry.is_dir {
            let mut child = String::from(path);
            if !child.ends_with('/') {
                child.push('/');
            }
            child.push_str(&entry.name);
            let mut next = String::from(prefix);
            next.push_str(if last { "    " } else { "|   " });
            tree_lines(&child, &next, depth + 1, out);
        }
    }
}
