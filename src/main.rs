//! Lumen — a wgpu terminal with a colour-graded post pass.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod font;
mod frosted;
mod history;
mod input;
mod menu;
#[cfg(target_os = "macos")]
mod native_menu;
mod popup_menu;
mod render;
mod session;
mod settings;
mod terminal;
mod theme;
mod transcript;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowId};

use font::FontSet;
use render::{PostParams, RectInstance, Renderer, TextInstance};
use session::Session;
use terminal::{CellColor, CursorStyle, MouseModes, Snapshot};
use theme::Theme;

const TITLE_H: f32 = 0.0;
const BREADCRUMB_H: f32 = 26.0;
const TAB_H: f32 = 26.0;
const LEFT_W: f32 = 240.0;
const RIGHT_W: f32 = 280.0;
/// Workspace card metrics (logical points).
const WORKSPACE_CARD_H: f32 = 68.0;
const WORKSPACE_GAP: f32 = 8.0;
const TRAFFIC_W: f32 = 70.0;
const ICON_BTN: f32 = 22.0;
const SCROLLBAR_W: f32 = 7.0;
const SCROLLBAR_W_MAX: f32 = 12.0;
const RIGHT_PAD: f32 = 12.0;
/// Fraction of the sidebar text colour used for inactive header tabs and the
/// session mode pills, so both read as the same muted state.
const MUTED_TEXT: f32 = 0.62;
const RIGHT_FIELD_H: f32 = 30.0;
const RIGHT_ROW_H: f32 = 28.0;
const VAULT_ROW_H: f32 = 46.0;
const ICON_GAP: f32 = 2.0;
/// Right margin of the three pane-action icons inside a pane's tab row.
const PANE_ICON_MARGIN: f32 = 4.0;
/// Distance from a tab chip's right edge to the close glyph's centre.
const TAB_CLOSE_RIGHT: f32 = 12.0;

pub enum Msg {
    Data(u64, Vec<u8>),
    Exited(u64),
    MenuCommand(menu::Command),
    FindResults(u64, Vec<FileEntry>),
    VaultResults(Vec<VaultRow>),
    Agents(HashMap<u64, AgentIcon>),
    TranscriptLoaded(u64, transcript::LoadState),
}

/// Lucide glyphs embedded from `assets/fonts/lucide.ttf`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    PanelLeft,
    FolderClosed,
    Terminal,
    TerminalPlain,
    Bell,
    ArrowLeft,
    ArrowRight,
    Columns2,
    Rows2,
    PanelRight,
    Plus,
    Folder,
    Search,
    LibraryBig,
    Dock,
    X,
    ArrowUp,
    File,
    Sun,
    Hexagon,
    GitBranch,
    Calendar,
    Users,
    Clock,
    ChevronDown,
    ChevronRight,
    Ellipsis,
    Check,
}

impl Icon {
    fn ch(self) -> char {
        match self {
            Icon::PanelLeft => '\u{e12a}',
            Icon::FolderClosed => '\u{e330}',
            Icon::Terminal => '\u{e20a}',
            Icon::TerminalPlain => '\u{e181}',
            Icon::Bell => '\u{e059}',
            Icon::ArrowLeft => '\u{e048}',
            Icon::ArrowRight => '\u{e049}',
            Icon::Columns2 => '\u{e098}',
            Icon::Rows2 => '\u{e439}',
            Icon::PanelRight => '\u{e431}',
            Icon::Plus => '\u{e13d}',
            Icon::Folder => '\u{e0d7}',
            Icon::Search => '\u{e151}',
            Icon::LibraryBig => '\u{e54e}',
            Icon::Dock => '\u{e5d3}',
            Icon::X => '\u{e1b2}',
            Icon::ArrowUp => '\u{e04a}',
            Icon::File => '\u{e0c0}',
            Icon::Sun => '\u{e178}',
            Icon::Hexagon => '\u{e0f3}',
            Icon::GitBranch => '\u{e0e2}',
            Icon::Calendar => '\u{e2b9}',
            Icon::Users => '\u{e1a4}',
            Icon::Clock => '\u{e087}',
            Icon::ChevronDown => '\u{e06d}',
            Icon::ChevronRight => '\u{e06f}',
            Icon::Ellipsis => '\u{e0b6}',
            Icon::Check => '\u{e06c}',
        }
    }
}

const PANE_GAP: f32 = 1.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitDir {
    /// Side-by-side panes.
    Columns,
    /// Stacked panes.
    Rows,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentKind {
    #[allow(dead_code)]
    Claude,
    #[allow(dead_code)]
    Codex,
    Terminal,
}

/// Provider marks shown for detected coding agents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentIcon {
    Claude,
    Codex,
    OpenCode,
}

impl AgentIcon {
    fn key(self) -> &'static str {
        match self {
            AgentIcon::Claude => "claude",
            AgentIcon::Codex => "codex",
            AgentIcon::OpenCode => "opencode",
        }
    }

    fn png(self) -> &'static [u8] {
        match self {
            AgentIcon::Claude => include_bytes!("../assets/agent-icons/claude.png"),
            AgentIcon::Codex => include_bytes!("../assets/agent-icons/codex.png"),
            AgentIcon::OpenCode => include_bytes!("../assets/agent-icons/opencode.png"),
        }
    }
}

/// Suspended terminal tree of a workspace that is not currently displayed.
#[derive(Default)]
struct WorkspaceState {
    /// `None` while the workspace is active (its tree lives in `Lumen::root`).
    root: Option<PaneNode>,
    focused_pane: u64,
    sel_session: u64,
}

#[derive(Clone)]
struct WorkspaceCard {
    kind: AgentKind,
    title: String,
    project: String,
    branch: String,
    /// User-given name; falls back to the live terminal/cwd title when unset.
    custom_title: Option<String>,
    /// Palette index from [`menu::WORKSPACE_COLORS`].
    color: Option<usize>,
}

struct RenameState {
    index: usize,
    text: String,
    /// Caret position in characters.
    cursor: usize,
    preedit: String,
    /// Input field rect from the last frame, in physical pixels.
    field: [f32; 4],
}

#[derive(Clone)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

#[derive(Clone)]
pub struct VaultRow {
    pub kind: String,
    pub title: String,
    pub project: String,
    pub folder: String,
    pub branch: String,
    pub session: String,
    pub modified: u64,
    /// JSONL transcript for Claude/Codex; `None` for SQLite-backed agents.
    pub path: Option<PathBuf>,
}

struct FilesPanel {
    dir: PathBuf,
    entries: Vec<FileEntry>,
    scroll: f32,
    hover: Option<usize>,
    error: Option<String>,
}

struct FindPanel {
    query: String,
    preedit: String,
    focused: bool,
    results: Vec<FileEntry>,
    scroll: f32,
    hover: Option<usize>,
    generation: u64,
}

#[derive(Clone, Copy)]
enum VaultGroupIcon {
    Date,
    Folder,
    Agent(Option<AgentIcon>),
}

enum VaultItem {
    Group {
        key: String,
        label: String,
        count: usize,
        collapsed: bool,
        icon: VaultGroupIcon,
    },
    Row {
        row: usize,
    },
    More {
        key: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VaultMode {
    Recent,
    Folder,
    Agent,
}

struct VaultPanel {
    rows: Vec<VaultRow>,
    scroll: f32,
    hover: Option<usize>,
    loading: bool,
    mode: VaultMode,
    mode_hover: Option<VaultMode>,
    /// Compact rows hide the project subtitle.
    compact: bool,
    menu_button_hover: bool,
    query: String,
    preedit: String,
    focused: bool,
    collapsed: std::collections::HashSet<String>,
    visible: HashMap<String, usize>,
    scrollbar: Option<ScrollbarGeom>,
    scroll_drag: Option<ScrollDrag>,
    last_scroll: Option<Instant>,
}

struct PaneTab {
    id: u64,
    session: Session,
    /// `(rows, cols, cell_w, cell_h)` last pushed to the PTY, so window
    /// resizes only send a SIGWINCH when the pane's grid really changed.
    grid: (u16, u16, u32, u32),
}

impl PaneTab {
    fn title(&self) -> String {
        self.session.title.clone()
    }
}

/// A terminal pane owns its own list of tabs and renders its own tab strip.
struct Pane {
    id: u64,
    tabs: Vec<PaneTab>,
    active: usize,
    /// Horizontal scroll offset of the pane's tab strip, in pixels.
    scroll: f32,
}

impl Pane {
    fn new(id: u64, tab: PaneTab) -> Self {
        Self {
            id,
            tabs: vec![tab],
            active: 0,
            scroll: 0.0,
        }
    }

    fn active_tab(&self) -> Option<&PaneTab> {
        self.tabs
            .get(self.active.min(self.tabs.len().saturating_sub(1)))
    }

    fn active_tab_mut(&mut self) -> Option<&mut PaneTab> {
        let active = self.active.min(self.tabs.len().saturating_sub(1));
        self.tabs.get_mut(active)
    }

    fn title(&self) -> String {
        self.active_tab().map(tab_display_title).unwrap_or_default()
    }

    fn add_tab(&mut self, tab: PaneTab) {
        self.active = self.tabs.len();
        self.tabs.push(tab);
    }
}

enum PaneNode {
    Leaf(Box<Pane>),
    Split {
        /// Stable key used while dragging this split's divider.
        key: u64,
        dir: SplitDir,
        ratio: f32,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
    /// Transient placeholder used while rebalancing the tree in place.
    Empty,
}

impl PaneNode {
    fn pane(&self, id: u64) -> Option<&Pane> {
        match self {
            PaneNode::Leaf(p) => (p.id == id).then_some(p.as_ref()),
            PaneNode::Split { first, second, .. } => first.pane(id).or_else(|| second.pane(id)),
            PaneNode::Empty => None,
        }
    }

    fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        match self {
            PaneNode::Leaf(p) if p.id == id => Some(p.as_mut()),
            PaneNode::Leaf(_) => None,
            PaneNode::Split { first, second, .. } => {
                first.pane_mut(id).or_else(|| second.pane_mut(id))
            }
            PaneNode::Empty => None,
        }
    }

    fn tab_mut(&mut self, id: u64) -> Option<&mut PaneTab> {
        match self {
            PaneNode::Leaf(p) => p.tabs.iter_mut().find(|t| t.id == id),
            PaneNode::Split { first, second, .. } => {
                first.tab_mut(id).or_else(|| second.tab_mut(id))
            }
            PaneNode::Empty => None,
        }
    }

    /// Remove a tab from whichever pane owns it. Returns the pane id and
    /// whether the pane is now empty.
    fn remove_tab(&mut self, id: u64) -> Option<(u64, bool)> {
        match self {
            PaneNode::Leaf(p) => {
                let pos = p.tabs.iter().position(|t| t.id == id)?;
                p.tabs.remove(pos);
                if p.active > pos {
                    p.active -= 1;
                }
                if p.active >= p.tabs.len() {
                    p.active = p.tabs.len().saturating_sub(1);
                }
                Some((p.id, p.tabs.is_empty()))
            }
            PaneNode::Split { first, second, .. } => {
                first.remove_tab(id).or_else(|| second.remove_tab(id))
            }
            PaneNode::Empty => None,
        }
    }

    fn first_pane(&self) -> &Pane {
        match self {
            PaneNode::Leaf(p) => p.as_ref(),
            PaneNode::Split { first, .. } => first.first_pane(),
            PaneNode::Empty => unreachable!("empty pane tree"),
        }
    }
}

/// Replace `target`'s leaf with a split holding the old leaf and `new`.
fn split_node(node: &mut PaneNode, target: u64, dir: SplitDir, new: &mut Option<Pane>) -> bool {
    match node {
        PaneNode::Leaf(p) if p.id == target => {
            let old = std::mem::replace(node, PaneNode::Empty);
            let PaneNode::Leaf(old) = old else {
                unreachable!()
            };
            let old: Box<PaneNode> = Box::new(PaneNode::Leaf(old));
            let pane = new.take().expect("new pane consumed once");
            let key = pane.id;
            let new: Box<PaneNode> = Box::new(PaneNode::Leaf(Box::new(pane)));
            *node = PaneNode::Split {
                key,
                dir,
                ratio: 0.5,
                first: old,
                second: new,
            };
            true
        }
        PaneNode::Leaf(_) => false,
        PaneNode::Split { first, second, .. } => {
            split_node(first, target, dir, new) || split_node(second, target, dir, new)
        }
        PaneNode::Empty => false,
    }
}

fn set_split_ratio(node: &mut PaneNode, key: u64, ratio: f32) -> bool {
    match node {
        PaneNode::Split {
            key: k,
            ratio: r,
            first,
            second,
            ..
        } => {
            if *k == key {
                *r = ratio;
                true
            } else {
                set_split_ratio(first, key, ratio) || set_split_ratio(second, key, ratio)
            }
        }
        _ => false,
    }
}

/// Remove a leaf from the tree, collapsing its parent split into the sibling.
fn remove_node(node: PaneNode, target: u64) -> Option<PaneNode> {
    match node {
        PaneNode::Leaf(p) => (p.id != target).then_some(PaneNode::Leaf(p)),
        PaneNode::Split {
            key,
            dir,
            ratio,
            first,
            second,
        } => match (remove_node(*first, target), remove_node(*second, target)) {
            (None, None) => None,
            (Some(first), None) => Some(first),
            (None, Some(second)) => Some(second),
            (Some(first), Some(second)) => Some(PaneNode::Split {
                key,
                dir,
                ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
        },
        PaneNode::Empty => None,
    }
}

#[derive(Clone, Copy)]
struct DividerGeom {
    key: u64,
    dir: SplitDir,
    /// The 1pt gap line between the two panes.
    rect: [f32; 4],
    /// Full area of the split node, used to compute the drag ratio.
    area: [f32; 4],
}

#[derive(Clone, Copy)]
struct PaneGeom {
    id: u64,
    focused: bool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// Absolute left inset of the cell grid.
    pad_l: f32,
    /// Top inset relative to `y`.
    pad_t: f32,
    cell_w: f32,
    cell_h: f32,
    cols: u16,
    rows: u16,
}

impl PaneGeom {
    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn cell_y(&self, row: u16) -> f32 {
        self.y + self.pad_t + row as f32 * self.cell_h
    }
}

#[derive(Clone, Copy)]
struct Selection {
    start: (u16, u16),
    end: (u16, u16),
}

#[derive(Clone, Copy)]
struct ScrollbarGeom {
    track_y: f32,
    track_h: f32,
    thumb_y: f32,
    thumb_h: f32,
    total: f32,
    visible: f32,
}

#[derive(Clone, Copy)]
struct ScrollDrag {
    grab: f32,
}

#[derive(Clone, Copy)]
struct RightTabDrag {
    id: usize,
    press_x: f32,
    pointer_x: f32,
    /// Pill left at drag start; the tab follows the pointer from here.
    origin_x: f32,
}

const SCROLLBAR_HIDE_DELAY: Duration = Duration::from_millis(500);
/// Linear fade applied after the hide deadline.
const SCROLLBAR_FADE: Duration = Duration::from_millis(220);

fn scrollbar_alpha(dragging: bool, deadline: Option<Instant>) -> f32 {
    if dragging {
        return 1.0;
    }
    let Some(until) = deadline else {
        return 0.0;
    };
    let now = Instant::now();
    if now <= until {
        return 1.0;
    }
    let elapsed = now.duration_since(until);
    if elapsed >= SCROLLBAR_FADE {
        0.0
    } else {
        1.0 - elapsed.as_secs_f32() / SCROLLBAR_FADE.as_secs_f32()
    }
}

struct ScrollbarPaint {
    right: f32,
    track_y: f32,
    track_h: f32,
    /// Content size and viewport size in the same units (rows, pixels, ...).
    total: f32,
    visible: f32,
    offset: f32,
    opacity: f32,
    s: f32,
}

/// Paint the shared scrollbar (7pt, flush right, bright thumb, no track) and
/// return its geometry for hit testing.
fn draw_scroll_thumb(
    rects: &mut Vec<RectInstance>,
    theme: &Theme,
    p: ScrollbarPaint,
) -> Option<ScrollbarGeom> {
    let ScrollbarPaint {
        right,
        track_y,
        track_h,
        total,
        visible,
        offset,
        opacity,
        s,
    } = p;
    if total <= visible || visible <= 0.0 || track_h <= 0.0 || opacity <= 0.0 {
        return None;
    }
    let mut color = theme.scrollbar_thumb_hover;
    color[3] *= opacity.clamp(0.0, 1.0);
    let bar_w = (SCROLLBAR_W * s).max(4.0);
    let thumb_h = (track_h * visible / total).clamp(24.0 * s, track_h);
    let frac = (offset / (total - visible).max(1.0)).clamp(0.0, 1.0);
    let thumb_y = track_y + (track_h - thumb_h) * frac;
    rects.push(RectInstance {
        rect: [right - bar_w, thumb_y, bar_w, thumb_h],
        color,
        params: [bar_w * 0.5, 0.0, 0.0, 0.0],
        border_color: [0.0; 4],
    });
    Some(ScrollbarGeom {
        track_y,
        track_h,
        thumb_y,
        thumb_h,
        total,
        visible,
    })
}

fn scrollbar_grab(g: &ScrollbarGeom, right: f32, x: f32, y: f32, s: f32) -> Option<(f32, bool)> {
    if x < right - 16.0 * s || x > right || y < g.track_y || y > g.track_y + g.track_h {
        return None;
    }
    let on_thumb = y >= g.thumb_y && y <= g.thumb_y + g.thumb_h;
    let grab = if on_thumb {
        y - g.thumb_y
    } else {
        g.thumb_h * 0.5
    };
    Some((grab, on_thumb))
}

fn scrollbar_offset_for(g: &ScrollbarGeom, y: f32, grab: f32) -> f32 {
    let max = (g.total - g.visible).max(0.0);
    if max <= 0.0 {
        return 0.0;
    }
    let travel = (g.track_h - g.thumb_h).max(1.0);
    let top = (y - g.track_y - grab).clamp(0.0, travel);
    top / travel * max
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy)]
struct SidebarDrag {
    side: Side,
    start_x: f32,
    start_width: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Copy,
    Paste,
    SplitRow,
    SplitColumn,
    Autofill,
}

#[derive(Clone, Copy)]
struct PaneDrag {
    key: u64,
    dir: SplitDir,
    area: [f32; 4],
    gap: f32,
}

struct Lumen {
    proxy: EventLoopProxy<Msg>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    font: FontSet,
    theme: Theme,
    light_theme: bool,
    root: PaneNode,
    focused_pane: u64,
    next_id: u64,
    scale: f32,
    font_pt: f32,
    mods: ModifiersState,
    focused: bool,
    cursor_on: bool,
    blink_at: Instant,
    post: PostParams,
    hud: Option<(String, Instant)>,
    /// Last title pushed to the OS window, to avoid redundant updates.
    window_title: String,
    /// Detected agent per session id, refreshed from the process tree.
    agents: HashMap<u64, AgentIcon>,
    last_agent_scan: Instant,
    agent_scan_inflight: bool,
    workspace_cards: Vec<WorkspaceCard>,
    workspaces: Vec<WorkspaceState>,
    workspace_selected: usize,
    workspace_close_hover: Option<usize>,
    workspace_scroll: f32,
    workspace_scrollbar: Option<ScrollbarGeom>,
    workspace_scroll_drag: Option<ScrollDrag>,
    workspace_last_click: Option<(Instant, f32, f32)>,
    workspace_scrollbar_visible_until: Option<Instant>,
    files_panel: FilesPanel,
    find_panel: FindPanel,
    vault_panel: VaultPanel,
    mouse: PhysicalPosition<f64>,
    chip_hover: Option<(u64, usize)>,
    chip_close_hover: Option<(u64, usize)>,
    pane_icon_hover: Option<(u64, Icon)>,
    selection: Option<Selection>,
    press_cell: Option<(u16, u16)>,
    /// Button currently reported to a mouse-tracking application.
    terminal_mouse_button: Option<u8>,
    /// Last cell sent to a mouse-tracking application (for releases that
    /// land outside the grid).
    terminal_mouse_cell: Option<(u16, u16)>,
    /// Last pointer position forwarded as a move/drag. macOS can deliver a
    /// redundant CursorMoved when a button goes down; forwarding it makes
    /// OpenTUI-based TUIs (OpenCode) treat the click as a drag and cancel it.
    terminal_mouse_pos: Option<(f64, f64)>,
    sel_session: u64,
    scrollbar: Option<ScrollbarGeom>,
    scrollbar_hover: bool,
    scrollbar_needed: bool,
    scrollbar_visible_until: Option<Instant>,
    scroll_drag: Option<ScrollDrag>,
    sidebar_hover: usize,
    icon_hover: Option<Icon>,
    right_hover: usize,
    right_selected: usize,
    /// Display order of the right-panel tabs (item ids 0..3).
    right_order: Vec<usize>,
    /// Active tab drag (pointer tracking for a smooth follow).
    right_tab_drag: Option<RightTabDrag>,
    /// Animated x position per tab id while tabs glide.
    right_tab_anim: HashMap<usize, f32>,
    /// Show the session-view menu once the current click is released.
    vault_menu_pending: bool,
    /// In-window menu used on platforms without a native one.
    popup: Option<popup_menu::PopupMenu>,
    /// Session history popover.
    history: Option<history::Panel>,
    /// Live frosted-glass material, tuned from the Cmd+, window.
    glass_params: frosted::FrostedGlass,
    /// Separate material-tuning window.
    settings: Option<settings::SettingsWindow>,
    next_history_request: u64,
    /// Inline workspace rename.
    rename: Option<RenameState>,
    sidebar_collapsed: bool,
    right_collapsed: bool,
    /// Whether the window currently occupies less than the full screen; used
    /// to restore the traffic-light offset before macOS finishes its
    /// fullscreen exit animation.
    was_fullscreen: bool,
    /// While set, keep the traffic-light offset even if `fullscreen()` still
    /// reports true during the macOS exit animation.
    traffic_exit_until: Option<Instant>,
    last_window_size: (u32, u32),
    left_width: Option<f32>,
    right_width: Option<f32>,
    sidebar_drag: Option<SidebarDrag>,
    pane_drag: Option<PaneDrag>,
    divider_hover: Option<Side>,
    last_tab_click: Option<(Instant, (f32, f32))>,
    pty_redraw_deadline: Option<Instant>,
    pty_redraw_cap: Option<Instant>,
    click_move_until: Option<Instant>,
    preedit: String,
    ime_area: Option<(u16, u16, u16, u16)>,
}

impl Lumen {
    fn new(proxy: EventLoopProxy<Msg>) -> Self {
        #[cfg(target_os = "macos")]
        native_menu::set_proxy(proxy.clone());
        Self {
            proxy,
            window: None,
            renderer: None,
            font: FontSet::new(2.0),
            theme: Theme::default(),
            light_theme: false,
            root: PaneNode::Empty,
            focused_pane: 0,
            next_id: 1,
            scale: 1.0,
            font_pt: 16.0,
            mods: ModifiersState::empty(),
            focused: true,
            cursor_on: true,
            blink_at: Instant::now() + Duration::from_millis(530),
            post: PostParams::default(),
            hud: None,
            window_title: String::new(),
            agents: HashMap::new(),
            last_agent_scan: Instant::now() - Duration::from_secs(10),
            agent_scan_inflight: false,
            // A fresh launch starts with one workspace card.
            workspace_cards: vec![WorkspaceCard {
                kind: AgentKind::Terminal,
                title: "Terminal".into(),
                project: "~".into(),
                branch: "main".into(),
                custom_title: None,
                color: None,
            }],
            workspaces: vec![WorkspaceState::default()],
            workspace_selected: 0,
            workspace_close_hover: None,
            workspace_scroll: 0.0,
            workspace_scrollbar: None,
            workspace_scroll_drag: None,
            workspace_last_click: None,
            workspace_scrollbar_visible_until: None,
            files_panel: {
                let dir = home_dir();
                let (entries, error) = read_dir_entries(&dir);
                FilesPanel {
                    dir,
                    entries,
                    scroll: 0.0,
                    hover: None,
                    error,
                }
            },
            find_panel: FindPanel {
                query: String::new(),
                preedit: String::new(),
                focused: false,
                results: Vec::new(),
                scroll: 0.0,
                hover: None,
                generation: 0,
            },
            vault_panel: VaultPanel {
                rows: Vec::new(),
                scroll: 0.0,
                hover: None,
                loading: false,
                mode: VaultMode::Recent,
                mode_hover: None,
                compact: false,
                menu_button_hover: false,
                query: String::new(),
                preedit: String::new(),
                focused: false,
                collapsed: std::collections::HashSet::new(),
                visible: HashMap::new(),
                scrollbar: None,
                scroll_drag: None,
                last_scroll: None,
            },
            mouse: PhysicalPosition::new(0.0, 0.0),
            chip_hover: None,
            chip_close_hover: None,
            pane_icon_hover: None,
            selection: None,
            press_cell: None,
            terminal_mouse_button: None,
            terminal_mouse_cell: None,
            terminal_mouse_pos: None,
            sel_session: 0,
            scrollbar: None,
            scrollbar_hover: false,
            scrollbar_needed: false,
            scrollbar_visible_until: None,
            scroll_drag: None,
            sidebar_hover: usize::MAX,
            icon_hover: None,
            right_hover: usize::MAX,
            right_selected: 2,
            right_order: vec![0, 1, 2, 3],
            right_tab_drag: None,
            right_tab_anim: HashMap::new(),
            vault_menu_pending: false,
            popup: None,
            history: None,
            next_history_request: 0,
            glass_params: frosted::FrostedGlass::default(),
            settings: None,
            rename: None,
            sidebar_collapsed: false,
            right_collapsed: false,
            was_fullscreen: false,
            traffic_exit_until: None,
            last_window_size: (0, 0),
            left_width: None,
            right_width: None,
            sidebar_drag: None,
            pane_drag: None,
            divider_hover: None,
            last_tab_click: None,
            pty_redraw_deadline: None,
            pty_redraw_cap: None,
            click_move_until: None,
            preedit: String::new(),
            ime_area: None,
        }
    }

    fn layout(&self) -> Layout {
        let (w, h) = self
            .window
            .as_ref()
            .map(|w| {
                let s = w.inner_size();
                (s.width as f32, s.height as f32)
            })
            .unwrap_or((1920.0, 1200.0));
        let s = self.scale;
        let title_h = TITLE_H * s;
        let breadcrumb_h = BREADCRUMB_H * s;
        // Three vertical panes: sidebar, terminal, panel.
        let left_pt = self.left_width.unwrap_or(LEFT_W);
        let right_pt = self.right_width.unwrap_or(RIGHT_W);
        let left_w = if self.sidebar_collapsed {
            0.0
        } else {
            (left_pt * s).min(w * 0.45)
        };
        let right_w = if self.right_collapsed {
            0.0
        } else {
            (right_pt * s).min(w * 0.45)
        };
        let center_x = left_w;
        let center_w = (w - left_w - right_w).max(200.0 * s);

        // Every pane owns its own tab row, so the split tree covers the whole
        // area below the global breadcrumb row.
        let area = [
            center_x,
            breadcrumb_h,
            center_w,
            (h - breadcrumb_h).max(1.0),
        ];
        let metrics = PaneMetrics {
            s,
            cell_w: self.font.cell_w,
            cell_h: self.font.cell_h,
            header_h: TAB_H * s,
        };
        let mut panes = Vec::new();
        let mut dividers = Vec::new();
        collect_panes(
            &self.root,
            area,
            metrics,
            self.focused_pane,
            &mut panes,
            &mut dividers,
        );
        if panes.is_empty() {
            panes.push(pane_geom(0, area, metrics, true));
        }
        let focus = panes
            .iter()
            .find(|p| p.focused)
            .copied()
            .unwrap_or(panes[0]);
        let focus_id = focus.id;
        let focus_session = self
            .root
            .pane(focus_id)
            .and_then(|p| p.active_tab())
            .map(|t| t.id)
            .unwrap_or(0);
        Layout {
            h,
            s,
            title_h,
            breadcrumb_h,
            left_w,
            right_w,
            center_x,
            center_w,
            pad_l: focus.pad_l,
            pad_t: focus.pad_t,
            cell_w: focus.cell_w,
            cell_h: focus.cell_h,
            cols: focus.cols,
            rows: focus.rows,
            focus_id,
            focus_session,
            focus_y: focus.y,
            focus_right: focus.right(),
            focus_bottom: focus.cell_y(focus.rows),
            panes,
            dividers,
        }
    }

    fn focused_pane(&self) -> Option<&Pane> {
        self.root.pane(self.focused_pane).or_else(|| {
            if matches!(self.root, PaneNode::Empty) {
                None
            } else {
                Some(self.root.first_pane())
            }
        })
    }

    fn focused_pane_mut(&mut self) -> Option<&mut Pane> {
        if self.root.pane(self.focused_pane).is_none() {
            if matches!(self.root, PaneNode::Empty) {
                return None;
            }
            self.focused_pane = self.root.first_pane().id;
        }
        self.root.pane_mut(self.focused_pane)
    }

    fn focused_pane_id(&self) -> Option<u64> {
        self.focused_pane().map(|p| p.id)
    }

    fn focused_tab(&self) -> Option<&PaneTab> {
        self.focused_pane().and_then(|p| p.active_tab())
    }

    fn focused_tab_mut(&mut self) -> Option<&mut PaneTab> {
        self.focused_pane_mut()?.active_tab_mut()
    }

    fn focused_session(&self) -> u64 {
        self.focused_tab().map(|t| t.id).unwrap_or(0)
    }

    /// `(index, title, width)` for every tab in a pane's strip.
    fn pane_chip_widths(&mut self, pid: u64, s: f32) -> Vec<(usize, String, f32)> {
        let tab_px = (13.0 * s).round();
        let Some(pane) = self.root.pane(pid) else {
            return Vec::new();
        };
        let titles: Vec<String> = pane.tabs.iter().map(tab_display_title).collect();
        // Tab labels are capped at 20 monospace cells; longer titles are
        // ellipsised at the end.
        let max_label_w = self.font.text_width(&"M".repeat(20), tab_px);
        titles
            .into_iter()
            .enumerate()
            .map(|(i, raw)| {
                let title = self.fit_label(&raw, tab_px, max_label_w);
                // 30pt left inset + room for the close glyph on the right.
                let w = (self.font.text_width(&title, tab_px) + 54.0 * s).max(96.0 * s);
                (i, title, w)
            })
            .collect()
    }

    /// Chips of a pane that fit fully inside its visible strip, honouring the
    /// pane's horizontal scroll offset.
    fn visible_chips(&mut self, geom: &PaneGeom, s: f32) -> Vec<(usize, String, f32, f32)> {
        let widths = self.pane_chip_widths(geom.id, s);
        let chips_end = pane_chips_end(geom, s);
        let avail = (chips_end - geom.x).max(1.0);
        let total: f32 = widths.iter().map(|(_, _, w)| *w).sum();
        let max_scroll = (total - avail).max(0.0);
        let scroll = {
            let Some(pane) = self.root.pane_mut(geom.id) else {
                return Vec::new();
            };
            pane.scroll = pane.scroll.clamp(0.0, max_scroll);
            pane.scroll
        };
        let mut x = geom.x - scroll;
        let mut out = Vec::new();
        for (i, title, w) in widths {
            if x + w > geom.x && x < chips_end {
                out.push((i, title, x, w));
            }
            x += w;
        }
        out
    }

    /// Scroll a pane's strip so its active tab is fully visible.
    fn ensure_active_tab_visible(&mut self, pid: u64) {
        let layout = self.layout();
        let s = layout.s;
        let Some(geom) = layout.panes.iter().find(|g| g.id == pid).copied() else {
            return;
        };
        let widths = self.pane_chip_widths(pid, s);
        let chips_end = pane_chips_end(&geom, s);
        let avail = (chips_end - geom.x).max(1.0);
        let total: f32 = widths.iter().map(|(_, _, w)| *w).sum();
        let max_scroll = (total - avail).max(0.0);
        let Some(pane) = self.root.pane_mut(pid) else {
            return;
        };
        let active = pane.active;
        let before: f32 = widths.iter().take(active).map(|(_, _, w)| *w).sum();
        let active_w = widths.get(active).map(|(_, _, w)| *w).unwrap_or(0.0);
        if before < pane.scroll {
            pane.scroll = before;
        } else if before + active_w > pane.scroll + avail {
            pane.scroll = before + active_w - avail;
        }
        pane.scroll = pane.scroll.clamp(0.0, max_scroll);
    }

    /// Push every pane's grid size to every tab's PTY when it changed.
    fn sync_pane_sizes(&mut self, layout: &Layout) {
        let s = layout.s;
        let area = [
            layout.center_x,
            layout.breadcrumb_h,
            layout.center_w,
            (layout.h - layout.breadcrumb_h).max(1.0),
        ];
        let metrics = PaneMetrics {
            s,
            cell_w: self.font.cell_w,
            cell_h: self.font.cell_h,
            header_h: TAB_H * s,
        };
        let mut panes = Vec::new();
        let mut dividers = Vec::new();
        collect_panes(
            &self.root,
            area,
            metrics,
            self.focused_pane,
            &mut panes,
            &mut dividers,
        );
        for geom in panes {
            let cw = geom.cell_w.max(1.0) as u32;
            let ch = geom.cell_h.max(1.0) as u32;
            let sig = (geom.rows, geom.cols, cw, ch);
            if let Some(pane) = self.root.pane_mut(geom.id) {
                for tab in &mut pane.tabs {
                    if tab.grid != sig {
                        tab.session.resize(geom.rows, geom.cols, cw, ch);
                        tab.grid = sig;
                    }
                }
            }
        }
    }

    fn sync_grid(&mut self, el: &ActiveEventLoop) {
        self.was_fullscreen = self
            .window
            .as_ref()
            .is_some_and(|w| w.fullscreen().is_some());
        let layout = self.layout();
        self.sync_pane_sizes(&layout);
        let ids: Vec<u64> = layout.panes.iter().map(|g| g.id).collect();
        for id in ids {
            self.ensure_active_tab_visible(id);
        }
        let _ = el;
    }

    /// Open a new tab inside the focused pane.
    fn new_tab(&mut self, el: &ActiveEventLoop) {
        self.sync_grid(el);
        let layout = self.layout();
        let rows = layout.rows;
        let cols = layout.cols;
        let cw = layout.cell_w.max(1.0) as u32;
        let ch = layout.cell_h.max(1.0) as u32;
        let id = self.next_id;
        self.next_id += 1;
        match Session::open(id, rows, cols, cw, ch, self.proxy.clone()) {
            Ok(session) => {
                let tab = PaneTab {
                    id,
                    session,
                    grid: (rows, cols, cw, ch),
                };
                if let Some(pane) = self.focused_pane_mut() {
                    pane.add_tab(tab);
                } else {
                    let pane = Pane::new(id, tab);
                    self.root = PaneNode::Leaf(Box::new(pane));
                    self.focused_pane = id;
                }
                self.selection = None;
                self.press_cell = None;
                self.sel_session = id;
                self.sync_title();
                if self.right_selected <= 1 {
                    self.sync_files_to_cwd();
                }
                if let Some(pid) = self.focused_pane_id() {
                    self.ensure_active_tab_visible(pid);
                }
                let layout = self.layout();
                self.sync_pane_sizes(&layout);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            Err(e) => eprintln!("failed to spawn shell: {e}"),
        }
    }

    /// Split `target`, focusing the freshly spawned shell.
    fn split_pane(&mut self, dir: SplitDir, target: u64) {
        if self.root.pane(target).is_none() {
            return;
        }
        self.focus_pane(target);
        let layout = self.layout();
        let rows = layout.rows;
        let cols = layout.cols;
        let cw = layout.cell_w.max(1.0) as u32;
        let ch = layout.cell_h.max(1.0) as u32;
        let id = self.next_id;
        self.next_id += 1;
        let session = match Session::open(id, rows, cols, cw, ch, self.proxy.clone()) {
            Ok(session) => session,
            Err(e) => {
                eprintln!("failed to spawn shell: {e}");
                return;
            }
        };
        let tab = PaneTab {
            id,
            session,
            grid: (rows, cols, cw, ch),
        };
        let pane = Pane::new(id, tab);
        let mut slot = Some(pane);
        if !split_node(&mut self.root, target, dir, &mut slot) {
            return;
        }
        self.focused_pane = id;
        self.selection = None;
        self.press_cell = None;
        self.sel_session = id;
        self.sync_title();
        let layout = self.layout();
        self.sync_pane_sizes(&layout);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Exit after handing the input context back to the system. winit
    /// 0.30.13 can abort if `insertText` arrives while the window is being
    /// torn down with an active composition (upstream #4626).
    fn request_exit(&mut self, el: &ActiveEventLoop) {
        if let Some(w) = &self.window {
            w.set_ime_allowed(false);
        }
        self.preedit.clear();
        el.exit();
    }

    /// Close the active tab of the focused pane.
    fn close_active(&mut self, el: &ActiveEventLoop) {
        let Some(pid) = self.focused_pane_id() else {
            if self.workspaces.len() > 1 {
                self.close_workspace(self.workspace_selected, el);
            } else {
                self.request_exit(el);
            }
            return;
        };
        let idx = self
            .root
            .pane(pid)
            .map(|p| p.active.min(p.tabs.len().saturating_sub(1)))
            .unwrap_or(0);
        self.close_tab(pid, idx, el);
    }

    fn close_tab(&mut self, pid: u64, idx: usize, el: &ActiveEventLoop) {
        let empty = {
            let Some(pane) = self.root.pane_mut(pid) else {
                return;
            };
            if idx >= pane.tabs.len() {
                return;
            }
            pane.tabs.remove(idx);
            if pane.active > idx {
                pane.active -= 1;
            }
            if pane.active >= pane.tabs.len() {
                pane.active = pane.tabs.len().saturating_sub(1);
            }
            pane.tabs.is_empty()
        };
        if empty {
            self.remove_pane(pid, el);
            return;
        }
        if self.focused_pane == pid {
            self.sel_session = self.focused_session();
            self.sync_title();
        }
        self.ensure_active_tab_visible(pid);
        self.selection = None;
        self.press_cell = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn remove_pane(&mut self, pid: u64, el: &ActiveEventLoop) {
        let was_focused = self.focused_pane == pid;
        let old = std::mem::replace(&mut self.root, PaneNode::Empty);
        match remove_node(old, pid) {
            Some(root) => {
                self.root = root;
                if was_focused || self.root.pane(self.focused_pane).is_none() {
                    self.focused_pane = self.root.first_pane().id;
                }
                self.selection = None;
                self.press_cell = None;
                self.scrollbar = None;
                self.scrollbar_hover = false;
                self.scroll_drag = None;
                self.ime_area = None;
                self.sel_session = self.focused_session();
                self.sync_title();
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            None => {
                self.root = PaneNode::Empty;
                // The workspace just lost its last terminal. Only quit when
                // it is the only workspace; otherwise close its card and
                // switch to a neighbour.
                if self.workspaces.len() > 1 {
                    self.close_workspace(self.workspace_selected, el);
                } else {
                    self.request_exit(el);
                }
            }
        }
    }

    fn focus_pane(&mut self, id: u64) {
        if self.focused_pane != id && self.root.pane(id).is_some() {
            self.focused_pane = id;
            self.selection = None;
            self.press_cell = None;
            self.scrollbar = None;
            self.scrollbar_hover = false;
            self.scroll_drag = None;
            self.ime_area = None;
            self.sel_session = self.focused_session();
            self.sync_title();
            if self.right_selected <= 1 {
                self.sync_files_to_cwd();
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn select_tab(&mut self, idx: usize) {
        let selected = {
            let Some(pane) = self.focused_pane_mut() else {
                return;
            };
            if idx >= pane.tabs.len() || idx == pane.active {
                return;
            }
            pane.active = idx;
            pane.tabs[idx].id
        };
        self.sel_session = selected;
        self.selection = None;
        self.press_cell = None;
        self.sync_title();
        if self.right_selected <= 1 {
            self.sync_files_to_cwd();
        }
        if let Some(pid) = self.focused_pane_id() {
            self.ensure_active_tab_visible(pid);
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cycle_tab(&mut self, delta: isize) {
        let Some(pane) = self.focused_pane() else {
            return;
        };
        let n = pane.tabs.len();
        if n == 0 {
            return;
        }
        let next = (pane.active as isize + delta).rem_euclid(n as isize) as usize;
        self.select_tab(next);
    }

    fn sync_title(&mut self) {
        let title = self
            .focused_pane()
            .map(|pane| pane.title())
            .unwrap_or_default();
        if title == self.window_title {
            return;
        }
        self.window_title = title;
        if let Some(w) = &self.window {
            let title = self.window_title.clone();
            w.set_title(&title);
        }
    }

    fn reset_scroll(&mut self) {
        if let Some(tab) = self.focused_tab_mut() {
            tab.session.scroll_bottom();
        }
    }

    fn zoom_font(&mut self, delta: f32) {
        let size = (self.font_pt + delta).clamp(9.0, 48.0);
        if (size - self.font_pt).abs() < f32::EPSILON {
            return;
        }
        self.font_pt = size;
        self.font.base_pt = size;
        self.font.set_scale(self.scale);
        self.selection = None;
        self.press_cell = None;
        self.hud = Some((
            format!("font {:.0} pt", size),
            Instant::now() + Duration::from_millis(1200),
        ));
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn toggle_theme(&mut self) {
        self.light_theme = !self.light_theme;
        let (theme, window_theme, label) = if self.light_theme {
            (
                Theme::light(),
                winit::window::Theme::Light,
                "light background",
            )
        } else {
            (
                Theme::default(),
                winit::window::Theme::Dark,
                "dark background",
            )
        };
        self.theme = theme;
        self.hud = Some((
            label.to_string(),
            Instant::now() + Duration::from_millis(1200),
        ));
        if let Some(w) = &self.window {
            w.set_theme(Some(window_theme));
            w.request_redraw();
        }
    }

    fn traffic_offset(&self, s: f32) -> f32 {
        let fullscreen = self
            .window
            .as_ref()
            .is_some_and(|w| w.fullscreen().is_some());
        if self.traffic_exit_until.is_some_and(|t| t > Instant::now()) {
            return TRAFFIC_W * s;
        }
        if fullscreen {
            8.0 * s
        } else {
            TRAFFIC_W * s
        }
    }

    /// Right edge of the header icon row, so content that normally starts at
    /// the pane's left edge can avoid the traffic lights when the sidebar is
    /// collapsed.
    fn header_icons_end(&self, s: f32) -> f32 {
        let count = 6.0;
        self.traffic_offset(s) + 4.0 * s + count * (ICON_BTN + ICON_GAP) * s - ICON_GAP * s
    }

    fn header_left_icons(&self, layout: &Layout) -> Vec<(Icon, [f32; 4])> {
        let s = layout.s;
        let size = ICON_BTN * s;
        let gap = ICON_GAP * s;
        let y = (layout.breadcrumb_h - size) * 0.5;
        let mut x = self.traffic_offset(s) + 4.0 * s;
        let items = [
            Icon::PanelLeft,
            Icon::PanelRight,
            Icon::Bell,
            Icon::Plus,
            Icon::ArrowLeft,
            Icon::ArrowRight,
        ];
        let mut out = Vec::with_capacity(items.len());
        for icon in items {
            out.push((icon, [x, y, size, size]));
            x += size + gap;
        }
        out
    }

    /// The three pane actions (new tab, split columns, split rows) aligned
    /// to the right edge of one pane's header.
    fn pane_center_icons(&self, geom: &PaneGeom, s: f32) -> Vec<(Icon, [f32; 4])> {
        let size = ICON_BTN * s;
        let gap = ICON_GAP * s;
        let y = geom.y + (TAB_H * s - size) * 0.5;
        let mut x = geom.x + geom.w - PANE_ICON_MARGIN * s - size * 3.0 - gap * 2.0;
        let mut out = Vec::with_capacity(3);
        for icon in [Icon::Terminal, Icon::Columns2, Icon::Rows2] {
            out.push((icon, [x, y, size, size]));
            x += size + gap;
        }
        out
    }

    /// Target layout of the right-panel tabs (no drag animation applied).
    fn right_tab_layout(
        &mut self,
        layout: &Layout,
    ) -> Vec<(Icon, &'static str, [f32; 4], f32, usize)> {
        let s = layout.s;
        let icon_px = (13.5 * s).round();
        let label_px = (12.0 * s).round();
        let box_h = 20.0 * s;
        let y = (layout.breadcrumb_h - box_h) * 0.5;
        let pad = 5.0 * s;
        let mut rx = layout.center_x + layout.center_w + 12.0 * s;
        let tabs = [
            (Icon::Folder, "文件"),
            (Icon::Search, "查找"),
            (Icon::LibraryBig, "会话"),
            (Icon::Dock, "Dock"),
        ];
        let mut out = Vec::with_capacity(4);
        for &id in &self.right_order {
            let (icon, label) = tabs[id.min(tabs.len() - 1)];
            let icon_w = self
                .font
                .icon(icon.ch(), icon_px)
                .map(|g| g.w)
                .unwrap_or(box_h);
            let tw = self.font.text_width(label, label_px);
            let pill = [
                rx - pad,
                y - 0.5 * s,
                icon_w + 6.0 * s + tw + 2.0 * pad,
                box_h + s,
            ];
            out.push((icon, label, pill, icon_w, id));
            rx += icon_w + 6.0 * s + tw + 20.0 * s;
        }
        out
    }

    /// Tabs at their animated x positions; the dragged tab follows the pointer.
    fn header_right_items(
        &mut self,
        layout: &Layout,
    ) -> Vec<(Icon, &'static str, [f32; 4], f32, usize)> {
        let mut items = self.right_tab_layout(layout);
        for item in &mut items {
            if let Some(x) = self.right_tab_anim.get(&item.4) {
                item.2[0] = *x;
            }
        }
        items
    }

    fn animate_right_tabs(&mut self, layout: &Layout) {
        if self.right_order.is_empty() {
            return;
        }
        let targets = self.right_tab_layout(layout);
        let drag = self.right_tab_drag;
        let mut next = self.right_tab_anim.clone();
        let mut unsettled = false;
        for (_, _, pill, _, id) in &targets {
            let target = pill[0];
            if let Some(d) = drag {
                if d.id == *id {
                    next.insert(*id, d.origin_x + (d.pointer_x - d.press_x));
                    continue;
                }
            }
            let current = next.get(id).copied().unwrap_or(target);
            let eased = current + (target - current) * 0.35;
            if (target - eased).abs() > 0.5 {
                unsettled = true;
                next.insert(*id, eased);
            } else {
                next.insert(*id, target);
            }
        }
        self.right_tab_anim = next;
        if (unsettled || drag.is_some()) && self.window.is_some() {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn header_right_x(&mut self, layout: &Layout) -> [f32; 4] {
        let s = layout.s;
        let size = ICON_BTN * s;
        let y = (layout.breadcrumb_h - size) * 0.5;
        // Pinned to the window edge so resizing the right sidebar does not
        // drag the close button along with its labels.
        [
            layout.center_x + layout.center_w + layout.right_w - 8.0 * s - size,
            y,
            size,
            size,
        ]
    }

    fn fit_label(&mut self, text: &str, px: f32, max_w: f32) -> String {
        if self.font.text_width(text, px) <= max_w {
            return text.to_string();
        }
        let mut out: String = text.to_string();
        while !out.is_empty() {
            out.pop();
            let probe = format!("{out}…");
            if self.font.text_width(&probe, px) <= max_w {
                return probe;
            }
        }
        String::new()
    }

    fn push_icon(
        &mut self,
        texts: &mut Vec<TextInstance>,
        icon: Icon,
        rect: [f32; 4],
        px: f32,
        color: [f32; 4],
    ) {
        if let Some(g) = self.font.icon(icon.ch(), px) {
            if g.w > 0.0 {
                let cx = rect[0] + rect[2] * 0.5;
                let cy = rect[1] + rect[3] * 0.5;
                texts.push(TextInstance {
                    rect: [(cx - g.w * 0.5).round(), (cy - g.h * 0.5).round(), g.w, g.h],
                    uv: g.uv,
                    color,
                });
            }
        }
    }

    fn show_hud(&mut self) {
        let p = &self.post;
        self.hud = Some((
            format!(
                "gamma {:.2}    contrast {:.2}    saturation {:.2}    brightness {:.2}",
                p.gamma, p.contrast, p.saturation, p.brightness
            ),
            Instant::now() + Duration::from_millis(1800),
        ));
    }

    fn wake_cursor(&mut self) {
        let was_off = !self.cursor_on;
        self.cursor_on = true;
        self.blink_at = Instant::now() + Duration::from_millis(530);
        if was_off {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn handle_popup_key(&mut self, el: &ActiveEventLoop, event: &winit::event::KeyEvent) -> bool {
        if self.popup.is_none() {
            return false;
        }
        match event.logical_key {
            Key::Named(NamedKey::Escape) => {
                let popped = self.popup.as_mut().is_some_and(|popup| popup.pop_level());
                if !popped {
                    self.popup = None;
                }
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if let Some(popup) = self.popup.as_mut() {
                    popup.pop_level();
                }
            }
            Key::Named(NamedKey::ArrowDown) => {
                if let Some(popup) = self.popup.as_mut() {
                    popup.step(true);
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if let Some(popup) = self.popup.as_mut() {
                    popup.step(false);
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(popup) = self.popup.as_mut() {
                    popup.open_hover_submenu();
                }
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                let submenu = self
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.hover_is_submenu());
                if submenu {
                    if let Some(popup) = self.popup.as_mut() {
                        popup.open_hover_submenu();
                    }
                } else if let Some(command) = self
                    .popup
                    .as_ref()
                    .and_then(|popup| popup.command_of_hover())
                {
                    self.popup = None;
                    self.run_menu_command(el, command);
                    return true;
                }
            }
            _ => {}
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
        true
    }

    fn handle_key(&mut self, el: &ActiveEventLoop, event: &winit::event::KeyEvent) {
        if self.history.is_some() {
            if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                self.history = None;
            } else if let Some(panel) = self.history.as_mut() {
                panel.key(&event.logical_key);
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        if self.handle_rename_key(event) {
            return;
        }
        if self.find_panel.focused {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.find_panel.focused = false;
                    self.vault_panel.focused = false;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                Key::Named(NamedKey::Backspace) => {
                    self.find_panel.query.pop();
                    self.start_find();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                _ => {}
            }
            if !self.mods.super_key() && !self.mods.control_key() {
                if let Some(text) = &event.text {
                    let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !filtered.is_empty() {
                        self.find_panel.query.push_str(&filtered);
                        self.start_find();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                        return;
                    }
                }
            }
            return;
        }
        if self.vault_panel.focused {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.vault_panel.focused = false;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                Key::Named(NamedKey::Backspace) => {
                    self.vault_panel.query.pop();
                    self.vault_panel.scroll = 0.0;
                    self.cursor_on = true;
                    self.blink_at = Instant::now() + Duration::from_millis(530);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                _ => {}
            }
            if !self.mods.super_key() && !self.mods.control_key() {
                if let Some(text) = &event.text {
                    let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !filtered.is_empty() {
                        self.vault_panel.query.push_str(&filtered);
                        self.vault_panel.scroll = 0.0;
                        self.cursor_on = true;
                        self.blink_at = Instant::now() + Duration::from_millis(530);
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                        return;
                    }
                }
            }
            return;
        }
        self.wake_cursor();
        let mods = self.mods;
        let named = match &event.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };

        if mods.super_key() {
            // Colour-grade controls use physical keys so Option's character
            // remapping (e.g. Option+] = ") can't break them.
            if mods.alt_key() {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let handled = match code {
                        KeyCode::ArrowUp => {
                            self.post.brightness = (self.post.brightness + 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::ArrowDown => {
                            self.post.brightness = (self.post.brightness - 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::ArrowRight => {
                            self.post.saturation = (self.post.saturation + 0.05).clamp(0.0, 2.0);
                            true
                        }
                        KeyCode::ArrowLeft => {
                            self.post.saturation = (self.post.saturation - 0.05).clamp(0.0, 2.0);
                            true
                        }
                        KeyCode::BracketRight => {
                            self.post.gamma = (self.post.gamma + 0.02).clamp(0.4, 2.4);
                            true
                        }
                        KeyCode::BracketLeft => {
                            self.post.gamma = (self.post.gamma - 0.02).clamp(0.4, 2.4);
                            true
                        }
                        KeyCode::Period => {
                            self.post.contrast = (self.post.contrast + 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::Comma => {
                            self.post.contrast = (self.post.contrast - 0.02).clamp(0.5, 2.0);
                            true
                        }
                        KeyCode::Digit0 => {
                            self.post = PostParams::default();
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        self.show_hud();
                        return;
                    }
                }
            }

            // Font zoom: Cmd+= / Cmd+- (Shift for "+" works too).
            if let PhysicalKey::Code(code) = event.physical_key {
                match code {
                    KeyCode::Equal | KeyCode::NumpadAdd => {
                        self.zoom_font(1.0);
                        return;
                    }
                    KeyCode::Minus | KeyCode::NumpadSubtract => {
                        self.zoom_font(-1.0);
                        return;
                    }
                    _ => {}
                }
            }

            // ---- application chords -------------------------------------
            if mods.shift_key() {
                if let PhysicalKey::Code(code) = event.physical_key {
                    if code == KeyCode::BracketRight {
                        self.cycle_tab(1);
                        return;
                    } else if code == KeyCode::BracketLeft {
                        self.cycle_tab(-1);
                        return;
                    }
                }
            }
            if let PhysicalKey::Code(code) = event.physical_key {
                if code == KeyCode::KeyD {
                    let dir = if mods.shift_key() {
                        SplitDir::Rows
                    } else {
                        SplitDir::Columns
                    };
                    if let Some(pid) = self.focused_pane_id() {
                        self.split_pane(dir, pid);
                    }
                    return;
                }
            }
            if let Some(NamedKey::Tab) = named {
                if mods.shift_key() {
                    self.cycle_tab(-1);
                }
                return;
            }
            match event.logical_key.to_text() {
                Some("t") | Some("T") => {
                    self.new_tab(el);
                    return;
                }
                Some("l") | Some("L") => {
                    self.toggle_theme();
                    return;
                }
                Some(",") => {
                    self.toggle_settings(el);
                    return;
                }
                Some("w") | Some("W") => {
                    self.close_active(el);
                    return;
                }
                Some("q") | Some("Q") => {
                    self.request_exit(el);
                    return;
                }
                Some("c") | Some("C") => {
                    self.copy_selection();
                    return;
                }
                Some("v") | Some("V") => {
                    self.paste_clipboard();
                    return;
                }
                Some(s) if s.len() == 1 && s.as_bytes()[0].is_ascii_digit() => {
                    let d = s.as_bytes()[0] - b'0';
                    let n = self.focused_pane().map(|p| p.tabs.len()).unwrap_or(0);
                    if d >= 1 && (d as usize) <= n {
                        self.select_tab(d as usize - 1);
                    }
                    return;
                }
                _ => {}
            }
            return;
        }

        // ---- terminal input ---------------------------------------------
        let app_cursor = self
            .focused_tab()
            .map(|t| t.session.app_cursor())
            .unwrap_or(false);
        if let Some(bytes) = input::encode(event, mods, app_cursor) {
            self.selection = None;
            self.reset_scroll();
            if let Some(tab) = self.focused_tab_mut() {
                tab.session.write(&bytes);
            }
        }
    }

    fn ensure_settings_window(&mut self, event_loop: &ActiveEventLoop) {
        if self.settings.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("毛玻璃参数")
            .with_inner_size(LogicalSize::new(430.0, 700.0))
            .with_resizable(false)
            .with_visible(false);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("failed to create settings window: {e}");
                return;
            }
        };
        let renderer = Renderer::new(window.clone());
        let params = self.glass_params;
        self.settings = Some(settings::SettingsWindow::new(window, renderer, params));
    }

    fn toggle_settings(&mut self, event_loop: &ActiveEventLoop) {
        self.ensure_settings_window(event_loop);
        let visible = self
            .settings
            .as_ref()
            .map(|s| s.window.is_visible().unwrap_or(false))
            .unwrap_or(false);
        if visible {
            if let Some(s) = &self.settings {
                s.window.set_visible(false);
            }
            return;
        }
        if let Some(s) = &mut self.settings {
            s.window.set_visible(true);
            s.window.focus_window();
            // The window was created hidden and has never been mapped, so the
            // swapchain must be synced to its real size before the first
            // frame or the window opens blank.
            let size = s.window.inner_size();
            s.renderer.resize(size.width.max(1), size.height.max(1));
            s.start_pump(std::time::Duration::from_millis(700));
            s.window.request_redraw();
        }
        self.draw_settings();
    }

    fn settings_event(&mut self, event: WindowEvent) {
        let Some(settings) = self.settings.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => settings.window.set_visible(false),
            WindowEvent::Resized(size) => {
                settings
                    .renderer
                    .resize(size.width.max(1), size.height.max(1));
                settings.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => settings.window.request_redraw(),
            WindowEvent::CursorMoved { position, .. } => {
                // Layout is built in physical pixels, so keep the pointer in
                // the same space; dividing by the scale factor made every
                // slider miss its hit box on Retina displays.
                settings.set_cursor(position.x as f32, position.y as f32);
                settings.hover_at_cursor();
                settings.drag_to_cursor();
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => settings.press(),
                ElementState::Released => settings.release(),
            },
            WindowEvent::RedrawRequested => {
                // Draw whatever frame was asked for. Never request another one
                // here: a hidden window has no vsync, so a self-requesting
                // redraw handler becomes an unthrottled loop that starves the
                // main thread.
                let params = settings.params();
                self.glass_params = params;
                self.draw_settings();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                use winit::keyboard::{Key, NamedKey};
                let cmd = self.mods.super_key();
                let close = matches!(event.logical_key, Key::Named(NamedKey::Escape))
                    || (cmd && event.logical_key.to_text() == Some(","));
                if close {
                    settings.window.set_visible(false);
                    if let Some(w) = &self.window {
                        w.focus_window();
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(true) => settings.window.request_redraw(),
            _ => {}
        }
    }

    fn draw_settings(&mut self) {
        let Some(settings) = self.settings.as_mut() else {
            return;
        };
        let scale = settings.window.scale_factor() as f32;
        let uploads = self.font.take_uploads();
        let color_uploads = self.font.take_color_uploads();
        if let Some(r) = self.renderer.as_mut() {
            r.upload_glyphs(uploads.clone());
            r.upload_color_glyphs(color_uploads.clone());
        }
        settings.renderer.upload_glyphs(uploads);
        settings.renderer.upload_color_glyphs(color_uploads);
        let theme = self.theme.clone();
        settings.draw(&mut self.font, &theme, scale);
        // Repaint the popover only when the material actually changed.
        if settings.take_dirty() {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn draw(&mut self) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if self.renderer.is_none() {
            return;
        }
        let sf = window.scale_factor() as f32;
        if (sf - self.scale).abs() > 0.001 {
            self.scale = sf;
            self.font.set_scale(sf);
        }
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let needs_resize = self
            .renderer
            .as_ref()
            .map(|r| r.width() != size.width || r.height() != size.height)
            .unwrap_or(false);
        if needs_resize {
            if let Some(r) = self.renderer.as_mut() {
                r.resize(size.width, size.height);
            }
        }
        let layout = self.layout();
        self.sync_pane_sizes(&layout);

        let ascent = self.font.ascent_at(self.font.px);
        let descent = self.font.descent_at(self.font.px);
        let baseline_offset = ((layout.cell_h - (ascent + descent)) * 0.5 + ascent).round();

        let s = layout.s;
        let mut rects: Vec<RectInstance> = Vec::with_capacity(256);
        let mut texts: Vec<TextInstance> = Vec::with_capacity(512);
        let mut color_texts: Vec<TextInstance> = Vec::new();
        let mut over_rects: Vec<RectInstance> = Vec::new();
        let mut over_color_texts: Vec<TextInstance> = Vec::new();
        let mut over_texts: Vec<TextInstance> = Vec::new();
        let mut line_rects: Vec<[f32; 4]> = Vec::new();

        let solid = |r: [f32; 4], c: [f32; 4]| RectInstance {
            rect: r,
            color: c,
            params: [0.0; 4],
            border_color: [0.0; 4],
        };
        let round = |r: [f32; 4], c: [f32; 4], radius: f32| RectInstance {
            rect: r,
            color: c,
            params: [radius, 0.0, 0.0, 0.0],
            border_color: [0.0; 4],
        };
        // Axis-aligned fill with hard edges; used when many rects tile a
        // region (selection) so antialiased edges don't leave seams.
        let exact = |r: [f32; 4], c: [f32; 4]| RectInstance {
            rect: r,
            color: c,
            params: [0.0, 0.0, 1.0, 0.0],
            border_color: [0.0; 4],
        };

        // ---- chrome ----------------------------------------------------
        // A unified header spans all three panes; side panels run below it.
        // Native traffic lights overlay the left end of the header.
        let header_w = layout.center_x + layout.center_w + layout.right_w;
        if layout.left_w > 0.0 {
            rects.push(solid(
                [0.0, 0.0, layout.left_w, layout.h],
                self.theme.sidebar_bg,
            ));
        }
        if layout.right_w > 0.0 {
            rects.push(solid(
                [
                    layout.center_x + layout.center_w,
                    0.0,
                    layout.right_w,
                    layout.h,
                ],
                self.theme.sidebar_bg,
            ));
        }
        rects.push(solid(
            [0.0, 0.0, header_w, layout.breadcrumb_h],
            self.theme.sidebar_bg,
        ));
        // Keep the original terminal background on the focused pane; make
        // the other panes only slightly darker so their hairlines stay
        // visible.
        if layout.panes.len() > 1 {
            for geom in &layout.panes {
                if !geom.focused {
                    rects.push(solid(
                        [geom.x, geom.y, geom.w, geom.h],
                        self.theme.pane_inactive_bg,
                    ));
                }
            }
        }
        // Separator under the single global breadcrumb row. Drawn late so
        // no panel surface can cover part of it.
        line_rects.push([0.0, layout.breadcrumb_h - s, header_w, s]);

        // Header controls: left group, centre layout controls, right panel.
        let icon_px = (15.0 * s).round();
        let icon_color = self.theme.sidebar_text;
        for (icon, r) in self.header_left_icons(&layout) {
            if self.icon_hover == Some(icon) {
                rects.push(round(r, self.theme.sidebar_item_hover, 6.0 * s));
            }
            self.push_icon(&mut texts, icon, r, icon_px, icon_color);
        }
        if layout.right_w > 0.0 {
            self.animate_right_tabs(&layout);
            let label_px = (12.0 * s).round();
            let items = self.header_right_items(&layout);
            let mut order: Vec<usize> = (0..items.len()).collect();
            if let Some(drag) = self.right_tab_drag {
                if let Some(pos) = items.iter().position(|it| it.4 == drag.id) {
                    order.retain(|i| *i != pos);
                    order.push(pos);
                }
            }
            let tab_dim = [
                icon_color[0] * MUTED_TEXT,
                icon_color[1] * MUTED_TEXT,
                icon_color[2] * MUTED_TEXT,
                icon_color[3],
            ];
            let tab_hover_fill = if self.theme.window_bg[0] > 0.5 {
                [0.0, 0.0, 0.0, 0.08]
            } else {
                [1.0, 1.0, 1.0, 0.08]
            };
            for idx in order {
                let (icon, label, pill, icon_w, id) = &items[idx];
                let active = self.right_selected == *id;
                let hovered = self.right_hover == *id;
                if active {
                    rects.push(round(*pill, self.theme.sidebar_item_hover, 7.0 * s));
                } else if hovered {
                    rects.push(round(*pill, tab_hover_fill, 7.0 * s));
                }
                // Same active/muted pair as the session pills.
                let fg = if active || hovered {
                    self.theme.tab_text
                } else {
                    tab_dim
                };
                let box_h = 20.0 * s;
                let icon_rect = [pill[0] + 5.0 * s, pill[1] + 0.5 * s, *icon_w, box_h];
                self.push_icon(&mut texts, *icon, icon_rect, (13.5 * s).round(), fg);
                let text_x = icon_rect[0] + *icon_w + 6.0 * s;
                let base = icon_rect[1]
                    + (box_h + self.font.ui_ascent_at(label_px)
                        - self.font.ui_descent_at(label_px))
                        * 0.5;
                push_text(
                    &mut self.font,
                    &mut texts,
                    0,
                    label,
                    text_x.round(),
                    base.round(),
                    label_px,
                    fg,
                );
            }
            let xr = self.header_right_x(&layout);
            let x_hovered = self.icon_hover == Some(Icon::X);
            if x_hovered {
                rects.push(round(xr, self.theme.sidebar_item_hover, 6.0 * s));
            }
            // Same as the tabs: muted until hovered.
            let x_color = if x_hovered {
                self.theme.tab_text
            } else {
                tab_dim
            };
            self.push_icon(&mut texts, Icon::X, xr, icon_px, x_color);
        }

        // ---- breadcrumb row -------------------------------------------
        if layout.center_w > 0.0 {
            let crumb_px = (14.5 * s).round();
            let crumb_h = 14.0 * s;
            let crumb_y = (layout.breadcrumb_h - crumb_h) * 0.5;
            let crumb_color = self.theme.tab_text;
            // With the sidebar collapsed the pane starts at x = 0, so the
            // breadcrumb has to clear the traffic lights and the header icon
            // row instead of sliding underneath them.
            let crumb_x = layout.center_x.max(self.header_icons_end(s) + 8.0 * s);
            if let Some(g) = self.font.icon(Icon::FolderClosed.ch(), (15.0 * s).round()) {
                if g.w > 0.0 {
                    texts.push(TextInstance {
                        rect: [
                            (crumb_x + 8.0 * s).round(),
                            (crumb_y + (16.0 * s - g.h) * 0.5).round(),
                            g.w,
                            g.h,
                        ],
                        uv: g.uv,
                        color: self.theme.sidebar_text,
                    });
                }
            }
            let crumb_base = crumb_y
                + (crumb_h + self.font.ui_ascent_at(crumb_px) - self.font.ui_descent_at(crumb_px))
                    * 0.5;
            push_text(
                &mut self.font,
                &mut texts,
                0,
                "~",
                (crumb_x + 30.0 * s).round(),
                crumb_base.round(),
                crumb_px,
                crumb_color,
            );
        }

        // ---- left sidebar: workspace cards ------------------------
        if layout.left_w > 0.0 {
            let margin = 8.0 * s;
            let card_w = (layout.left_w - margin * 2.0).max(1.0);
            let card_h = WORKSPACE_CARD_H * s;
            let gap = 8.0 * s;
            let title_px = (15.0 * s).round();
            let project_px = (13.0 * s).round();
            let small_px = (11.5 * s).round();
            let avatar = 34.0 * s;
            let (top, viewport, content, max_scroll) = self.workspace_list_metrics(&layout);
            let slot = card_h + gap;
            self.workspace_scroll = self.workspace_scroll.clamp(0.0, max_scroll);
            let display = self.workspace_scroll;
            let text_start = texts.len();
            let first = if slot > 0.0 {
                (display / slot).floor() as usize
            } else {
                0
            };
            let mut y = top - (display - first as f32 * slot);
            let text_dim: [f32; 4] = [
                self.theme.sidebar_text[0] * 0.68,
                self.theme.sidebar_text[1] * 0.68,
                self.theme.sidebar_text[2] * 0.68,
                self.theme.sidebar_text[3],
            ];
            let text = self.theme.sidebar_text;

            let card_count = self.workspace_cards.len();
            for i in first.min(card_count)..card_count {
                let (kind, mut title_text, mut project_text, mut branch_text, custom_title, color) = {
                    let card = &self.workspace_cards[i];
                    (
                        card.kind,
                        card.title.clone(),
                        card.project.clone(),
                        card.branch.clone(),
                        card.custom_title.clone(),
                        card.color,
                    )
                };
                // Each card shows its own workspace's active shell: cwd and
                // git branch are read live (including suspended workspaces).
                if let Some(cwd) = self.workspace_cwd_at(i) {
                    title_text = workspace_title(&cwd);
                    project_text = display_workspace_path(&cwd);
                    branch_text = git_branch(&cwd).unwrap_or_default();
                }
                // While an agent is running its terminal title (OSC) becomes
                // the card title, matching the tab strip.
                if self.workspace_active_agent(i).is_some() {
                    if let Some(title) = self.workspace_active_tab_title(i) {
                        if !title.is_empty() {
                            title_text = title;
                        }
                    }
                }
                if let Some(custom) = custom_title {
                    title_text = custom;
                }
                if y >= layout.h {
                    break;
                }
                // Cards scrolled past the top are cut at the viewport edge
                // instead of being painted over the breadcrumb.
                let clipped = y < top;
                let draw_y = y.max(top);
                let draw_h = (y + card_h - draw_y).max(0.0);
                let radius = if clipped { 0.0 } else { 8.0 * s };
                let selected = i == self.workspace_selected;
                let hovered = i == self.sidebar_hover;
                if selected || hovered {
                    // Hover and selection share the same card background.
                    rects.push(round(
                        [margin, draw_y, card_w, draw_h],
                        self.theme.workspace_selected,
                        radius,
                    ));
                }
                if selected {
                    rects.push(RectInstance {
                        rect: [margin, draw_y, card_w, draw_h],
                        color: [0.0; 4],
                        params: [radius, 1.0 * s, 0.0, 0.0],
                        border_color: self.theme.tabbar_line,
                    });
                }

                if let Some(color) = color {
                    let dark = self.theme.window_bg[0] <= 0.5;
                    if let Some(rgb) = menu::workspace_color(color, dark) {
                        let bar_h = (draw_h - 24.0 * s).max(0.0);
                        if bar_h > 2.0 * s {
                            rects.push(round(
                                [margin + 4.0 * s, draw_y + 12.0 * s, 3.0 * s, bar_h],
                                rgb,
                                1.5 * s,
                            ));
                        }
                    }
                }

                // Agent avatar.
                let ax = margin + 12.0 * s;
                let ay = y + (WORKSPACE_CARD_H * s - avatar) * 0.5;
                let avatar_visible = ay >= top;
                let (avatar_bg, icon, icon_color) = match kind {
                    AgentKind::Claude => {
                        ([0.85, 0.47, 0.34, 1.0], Icon::Sun, [1.0, 0.97, 0.94, 1.0])
                    }
                    AgentKind::Codex => ([0.07, 0.07, 0.08, 1.0], Icon::Hexagon, [1.0; 4]),
                    AgentKind::Terminal => ([0.07, 0.07, 0.08, 1.0], Icon::TerminalPlain, [1.0; 4]),
                };
                if avatar_visible {
                    if let Some(agent) = self.workspace_active_agent(i) {
                        rects.push(round(
                            [ax, ay, avatar, avatar],
                            [0.07, 0.07, 0.08, 1.0],
                            avatar * 0.5,
                        ));
                        if let Some(g) = self.font.image_glyph(agent.key(), agent.png()) {
                            let side = avatar * 0.58;
                            color_texts.push(TextInstance {
                                rect: [
                                    (ax + (avatar - side) * 0.5).round(),
                                    (ay + (avatar - side) * 0.5).round(),
                                    side,
                                    side,
                                ],
                                uv: g.uv,
                                color: [1.0; 4],
                            });
                        }
                    } else {
                        rects.push(round([ax, ay, avatar, avatar], avatar_bg, avatar * 0.5));
                        self.push_icon(
                            &mut texts,
                            icon,
                            [ax, ay, avatar, avatar],
                            (18.0 * s).round(),
                            icon_color,
                        );
                    }
                }

                let tx = ax + avatar + 10.0 * s;
                let text_x = tx;
                let title_base = y + 8.0 * s + self.font.ui_ascent_at(title_px);
                // Leave room for the close button when it is visible.
                let title_right = if selected || hovered {
                    margin + card_w - 32.0 * s
                } else {
                    margin + card_w - 12.0 * s
                };
                if self.rename.as_ref().is_some_and(|rename| rename.index == i) {
                    let (edit_text, cursor, preedit) = self
                        .rename
                        .as_ref()
                        .map(|rename| (rename.text.clone(), rename.cursor, rename.preedit.clone()))
                        .unwrap();
                    let field_x = text_x;
                    let field_y = y + 4.0 * s;
                    let field_w = (title_right - field_x).max(10.0);
                    let field_h = 24.0 * s;
                    rects.push(round(
                        [field_x, field_y, field_w, field_h],
                        self.theme.panel_input_bg,
                        6.0 * s,
                    ));
                    let text_pad = 6.0 * s;
                    let edit_ascent = self.font.ui_ascent_at(title_px);
                    let edit_descent = self.font.ui_descent_at(title_px);
                    let base = field_y + (field_h + edit_ascent - edit_descent) * 0.5;
                    let byte = char_to_byte(&edit_text, cursor);
                    let before = &edit_text[..byte];
                    let after = &edit_text[byte..];
                    let start = texts.len();
                    let mut gx = field_x + text_pad;
                    push_text(
                        &mut self.font,
                        &mut texts,
                        0,
                        before,
                        gx.round(),
                        base.round(),
                        title_px,
                        text,
                    );
                    gx += self.font.text_width(before, title_px);
                    if !preedit.is_empty() {
                        push_text(
                            &mut self.font,
                            &mut texts,
                            0,
                            &preedit,
                            gx.round(),
                            base.round(),
                            title_px,
                            text_dim,
                        );
                        gx += self.font.text_width(&preedit, title_px);
                    }
                    let caret_x = gx;
                    push_text(
                        &mut self.font,
                        &mut texts,
                        0,
                        after,
                        gx.round(),
                        base.round(),
                        title_px,
                        text,
                    );
                    clip_texts_rect(
                        &mut texts,
                        start,
                        field_x + 4.0 * s,
                        field_y,
                        field_x + field_w - 4.0 * s,
                        field_y + field_h,
                    );
                    if self.cursor_on {
                        rects.push(RectInstance {
                            rect: [
                                caret_x.round(),
                                (field_y + 5.0 * s).round(),
                                1.5 * s,
                                (field_h - 10.0 * s).max(1.0),
                            ],
                            color: self.theme.cursor,
                            params: [0.0; 4],
                            border_color: [0.0; 4],
                        });
                    }
                    if let Some(rename) = self.rename.as_mut() {
                        rename.field = [field_x, field_y, field_w, field_h];
                    }
                    let area = (
                        field_x.round().max(0.0) as u16,
                        field_y.round().max(0.0) as u16,
                        field_w.max(1.0) as u16,
                        field_h.max(1.0) as u16,
                    );
                    if self.ime_area != Some(area) {
                        self.ime_area = Some(area);
                        if let Some(w) = &self.window {
                            w.set_ime_cursor_area(
                                PhysicalPosition::new(
                                    field_x.max(0.0) as f64,
                                    field_y.max(0.0) as f64,
                                ),
                                PhysicalSize::new(field_w.max(1.0) as f64, field_h.max(1.0) as f64),
                            );
                        }
                    }
                } else {
                    let title = self.fit_label(&title_text, title_px, title_right - text_x);
                    push_text(
                        &mut self.font,
                        &mut texts,
                        0,
                        &title,
                        text_x.round(),
                        title_base.round(),
                        title_px,
                        text,
                    );
                }
                let project_base = y + 31.0 * s + self.font.ui_ascent_at(project_px);
                let project_x = tx;
                let project = self.fit_label(
                    &project_text,
                    project_px,
                    margin + card_w - 12.0 * s - project_x,
                );
                push_text(
                    &mut self.font,
                    &mut texts,
                    0,
                    &project,
                    project_x.round(),
                    project_base.round(),
                    project_px,
                    text_dim,
                );

                if !branch_text.is_empty() {
                    let branch_base = y + 49.0 * s + self.font.ui_ascent_at(small_px);
                    self.push_icon(
                        &mut texts,
                        Icon::GitBranch,
                        [tx, y + 48.0 * s, 9.0 * s, 18.0 * s],
                        (9.0 * s).round(),
                        text_dim,
                    );
                    let branch_x = tx + 11.0 * s;
                    let branch_w = (margin + card_w - 12.0 * s - branch_x).max(0.0);
                    let branch = self.fit_label(&branch_text, small_px, branch_w);
                    push_text(
                        &mut self.font,
                        &mut texts,
                        0,
                        &branch,
                        branch_x.round(),
                        branch_base.round(),
                        small_px,
                        text_dim,
                    );
                }

                // Close affordance: only on the active or hovered card.
                if (selected || hovered) && y + 9.0 * s >= top {
                    let close = workspace_close_rect(margin, card_w, y, s);
                    if self.workspace_close_hover == Some(i) {
                        rects.push(round(close, self.theme.tab_hover, 5.0 * s));
                    }
                    self.push_icon(
                        &mut texts,
                        Icon::X,
                        close,
                        (14.0 * s).round(),
                        if self.workspace_close_hover == Some(i) {
                            [1.0, 1.0, 1.0, 1.0]
                        } else {
                            text_dim
                        },
                    );
                }

                y += card_h + gap;
            }

            // Clip card text/icon glyphs to the list viewport.
            clip_texts_rect(&mut texts, text_start, 0.0, top, layout.left_w, layout.h);

            // Card list scrollbar: fixed width, no track, bright thumb, and
            // only visible while scrolling/dragging.
            let scroll_alpha = scrollbar_alpha(
                self.workspace_scroll_drag.is_some(),
                self.workspace_scrollbar_visible_until,
            );
            if max_scroll > 0.0 && scroll_alpha > 0.0 {
                self.workspace_scrollbar = draw_scroll_thumb(
                    &mut rects,
                    &self.theme,
                    ScrollbarPaint {
                        right: layout.left_w,
                        track_y: top,
                        track_h: viewport,
                        total: content,
                        visible: viewport,
                        offset: self.workspace_scroll,
                        opacity: scroll_alpha,
                        s,
                    },
                );
            } else {
                self.workspace_scrollbar = None;
            }
        }

        // ---- right sidebar --------------------------------------------
        if layout.right_w > 0.0 {
            self.draw_right_panel(&layout, s, &mut rects, &mut texts, &mut color_texts);
        }

        // ---- pane tab rows --------------------------------------------
        let tab_px = (13.0 * s).round();
        let tab_row_h = TAB_H * s;
        for geom in &layout.panes {
            let focused = geom.id == layout.focus_id;
            let (active_idx, tab_count) = self
                .root
                .pane(geom.id)
                .map(|p| (p.active, p.tabs.len()))
                .unwrap_or((0, 0));
            let chips = self.visible_chips(geom, s);
            // The classic strip surface sits behind every pane's chips.
            rects.push(solid(
                [geom.x, geom.y, geom.w, tab_row_h],
                self.theme.sidebar_bg,
            ));

            let clip0 = geom.x;
            let clip1 = pane_chips_end(geom, s);
            for (i, _, x, w) in &chips {
                if *i != active_idx && self.chip_hover == Some((geom.id, *i)) {
                    let x0 = (*x).max(clip0);
                    let x1 = (*x + *w).min(clip1);
                    if x1 > x0 {
                        rects.push(solid(
                            [x0, geom.y, x1 - x0, tab_row_h],
                            self.theme.tab_hover,
                        ));
                    }
                }
            }

            // Bottom hairline segments; the active chip keeps its gap so
            // the active tab stays connected to the terminal.
            let line_y = geom.y + tab_row_h - s;
            let active_span = chips
                .iter()
                .find(|(i, _, _, _)| *i == active_idx)
                .map(|(_, _, x, w)| (*x, *w));
            if let Some((ax, aw)) = active_span {
                let ax0 = ax.max(geom.x);
                let ax1 = (ax + aw).min(geom.x + geom.w);
                if ax0 > geom.x {
                    line_rects.push([geom.x, line_y, ax0 - geom.x, s]);
                }
                if ax1 < geom.x + geom.w {
                    line_rects.push([ax1, line_y, geom.x + geom.w - ax1, s]);
                }
            } else {
                line_rects.push([geom.x, line_y, geom.w, s]);
            }
            if let Some((_, _, cx, cw)) = chips.iter().find(|(i, _, _, _)| *i == active_idx) {
                let x0 = (*cx).max(clip0);
                let x1 = (*cx + *cw).min(clip1);
                if x1 > x0 {
                    let bg = if focused {
                        self.theme.window_bg
                    } else {
                        self.theme.pane_inactive_bg
                    };
                    rects.push(solid([x0, geom.y, x1 - x0, tab_row_h], bg));
                    if focused {
                        rects.push(solid(
                            [x0, geom.y, x1 - x0, (1.5 * s).max(1.0)],
                            self.theme.folder_icon,
                        ));
                    }
                }
            }

            // Vertical separators on every chip edge. The trailing edge is
            // only drawn when there are multiple tabs, closing the strip
            // before the empty area.
            for (idx, (_, _, x, w)) in chips.iter().enumerate() {
                let right = *x + *w;
                let trailing = idx + 1 == chips.len();
                // The last visible chip may be clipped by the action icons;
                // close it off at the boundary so the strip still ends with
                // a divider.
                let edge = if trailing { right.min(clip1) } else { right };
                if edge > clip0 && edge <= clip1 + 0.5 * s && (!trailing || tab_count > 1) {
                    line_rects.push([edge - 0.5 * s, geom.y, s, tab_row_h]);
                }
            }

            for (i, title, cx, cw) in &chips {
                let color = self.theme.tab_text;
                let agent = self
                    .root
                    .pane(geom.id)
                    .and_then(|p| p.tabs.get(*i))
                    .and_then(|t| self.agents.get(&t.id).copied());
                let mut drew_agent = false;
                if let Some(agent) = agent {
                    if let Some(g) = self.font.image_glyph(agent.key(), agent.png()) {
                        let side = 15.0 * s;
                        color_texts.push(TextInstance {
                            rect: [
                                (*cx + 7.0 * s).round(),
                                (geom.y + (tab_row_h - side) * 0.5).round(),
                                side,
                                side,
                            ],
                            uv: g.uv,
                            color: [1.0; 4],
                        });
                        drew_agent = true;
                    }
                }
                if !drew_agent {
                    if let Some(g) = self.font.icon(Icon::Terminal.ch(), (15.0 * s).round()) {
                        if g.w > 0.0 {
                            let mut inst = TextInstance {
                                rect: [
                                    (*cx + 8.0 * s).round(),
                                    (geom.y + (tab_row_h - g.h) * 0.5).round(),
                                    g.w,
                                    g.h,
                                ],
                                uv: g.uv,
                                color,
                            };
                            if clip_text_x(&mut inst, clip0, clip1) {
                                texts.push(inst);
                            }
                        }
                    }
                }
                let tx = *cx + 30.0 * s;
                let base = geom.y
                    + (tab_row_h + self.font.ui_ascent_at(tab_px)
                        - self.font.ui_descent_at(tab_px))
                        * 0.5;
                let close_cx = *cx + *cw - TAB_CLOSE_RIGHT * s;
                let close_w = self
                    .font
                    .icon(Icon::X.ch(), (13.0 * s).round())
                    .map(|g| g.w)
                    .unwrap_or(0.0);
                let text_limit = (close_cx - close_w * 0.5 - 6.0 * s - tx).max(0.0);
                let title = self.fit_label(title, tab_px, text_limit);
                let start = texts.len();
                push_text(
                    &mut self.font,
                    &mut texts,
                    0,
                    &title,
                    tx.round(),
                    base.round(),
                    tab_px,
                    color,
                );
                clip_texts_since(&mut texts, start, clip0, clip1);

                let cy = geom.y + tab_row_h * 0.5;
                let glyph_px = (13.0 * s).round();
                // Only the active tab shows its close button; inactive tabs
                // reveal it on hover.
                let show_close = *i == active_idx
                    || self.chip_hover == Some((geom.id, *i))
                    || self.chip_close_hover == Some((geom.id, *i));
                if show_close {
                    if let Some(g) = self.font.icon(Icon::X.ch(), glyph_px) {
                        if g.w > 0.0 {
                            let mut inst = TextInstance {
                                rect: [
                                    (close_cx - g.w * 0.5).round(),
                                    (cy - g.h * 0.5).round(),
                                    g.w,
                                    g.h,
                                ],
                                uv: g.uv,
                                color: if self.chip_close_hover == Some((geom.id, *i)) {
                                    [1.0, 1.0, 1.0, 1.0]
                                } else {
                                    color
                                },
                            };
                            if clip_text_x(&mut inst, clip0, clip1) {
                                texts.push(inst);
                            }
                        }
                    }
                }
            }

            for (icon, r) in self.pane_center_icons(geom, s) {
                if self.pane_icon_hover == Some((geom.id, icon)) {
                    rects.push(round(r, self.theme.sidebar_item_hover, 6.0 * s));
                }
                self.push_icon(&mut texts, icon, r, icon_px, icon_color);
            }
        }

        // Panel edges and split dividers are collected here and painted
        // after the terminal content, so nothing can cover them.
        if layout.left_w > 0.0 {
            line_rects.push([layout.left_w - 0.5 * s, 0.0, s, layout.h]);
        }
        if layout.right_w > 0.0 {
            line_rects.push([
                layout.center_x + layout.center_w - 0.5 * s,
                0.0,
                s,
                layout.h,
            ]);
        }
        for d in &layout.dividers {
            line_rects.push(d.rect);
        }

        // ---- terminal grid --------------------------------------------
        let mut cursor_cell: Option<(u16, u16, CursorStyle, bool)> = None;
        let mut sb_geom: Option<ScrollbarGeom> = None;
        self.scrollbar_needed = false;
        let sel_range = self
            .selection
            .filter(|_| self.sel_session == layout.focus_session)
            .map(|s| {
                if s.start <= s.end {
                    (s.start, s.end)
                } else {
                    (s.end, s.start)
                }
            });
        for geom in &layout.panes {
            let Some(pane) = self.root.pane_mut(geom.id) else {
                continue;
            };
            let Some(ptab) = pane.active_tab_mut() else {
                continue;
            };
            let snap = ptab.session.terminal.snapshot();
            let rows = snap.rows.min(geom.rows);
            let cols = snap.cols.min(geom.cols);
            let pane_ascent = self.font.ascent_at(self.font.px);
            let pane_descent = self.font.descent_at(self.font.px);
            let pane_baseline =
                ((geom.cell_h - (pane_ascent + pane_descent)) * 0.5 + pane_ascent).round();
            for row in 0..rows {
                for col in 0..cols {
                    let cell = &snap.cells[(row * snap.cols + col) as usize];
                    let has_bg = cell.bg != CellColor::Default || cell.inverse();
                    let selected_here =
                        sel_range.is_some_and(|(a, b)| cell_in_selection(row, col, a, b));
                    if cell.text.is_empty()
                        && !has_bg
                        && !cell.underline()
                        && !cell.strike()
                        && !selected_here
                    {
                        continue;
                    }
                    let mut fg = resolve_color(&self.theme, cell.fg, self.theme.fg);
                    let mut bg = resolve_color(&self.theme, cell.bg, self.theme.window_bg);
                    let mut bold = cell.bold();
                    if cell.inverse() {
                        std::mem::swap(&mut fg, &mut bg);
                        bold = false;
                    }
                    let x = geom.pad_l + col as f32 * geom.cell_w;
                    let y = geom.cell_y(row);
                    if has_bg {
                        // Colour runs set by programs (diff, vim, ls) are
                        // adjacent cells; use hard edges and cover the full
                        // width of wide glyphs so they don't show seams.
                        let wide = cell.text.chars().next().is_some_and(is_wide_char);
                        rects.push(exact(
                            [
                                x,
                                y,
                                geom.cell_w * if wide { 2.0 } else { 1.0 },
                                geom.cell_h,
                            ],
                            bg,
                        ));
                    }
                    if let Some((a, b)) = sel_range {
                        if let Some((run_start, run_end)) = selection_run(row, a, b, cols) {
                            // Draw one merged rect per row at the run start
                            // instead of one rect per cell; per-cell alpha
                            // blending left a grid of seams.
                            if col == run_start {
                                let (mut s_col, mut e_col) = (run_start, run_end);
                                if s_col > 0 && cell_is_wide_tail(snap, row, s_col) {
                                    s_col -= 1;
                                }
                                if cell_is_wide(snap, row, e_col) && e_col + 1 < cols {
                                    e_col += 1;
                                }
                                let rx = geom.pad_l + s_col as f32 * geom.cell_w;
                                let rw = (e_col - s_col + 1) as f32 * geom.cell_w;
                                rects.push(exact([rx, y, rw, geom.cell_h], self.theme.selection));
                            }
                        }
                    }
                    if cell.faint() {
                        fg[0] *= 0.7;
                        fg[1] *= 0.7;
                        fg[2] *= 0.7;
                    }
                    if bold {
                        if let CellColor::Palette(i) = cell.fg {
                            if i < 8 {
                                fg = self.theme.indexed(i + 8);
                            }
                        }
                    }
                    let style = match (bold, cell.italic()) {
                        (true, true) => 3,
                        (true, false) => 1,
                        (false, true) => 2,
                        _ => 0,
                    };
                    let baseline = y + pane_baseline;
                    if !cell.text.is_empty() && !cell.invisible() {
                        if let Some(ch) = cell.text.chars().next() {
                            if ch != ' ' {
                                let g = self
                                    .font
                                    .glyph(style, ch, self.font.px)
                                    .filter(|g| g.w > 0.0);
                                if let Some(g) = g {
                                    let inst = TextInstance {
                                        rect: [
                                            (x + g.left).round(),
                                            (baseline - g.top).round(),
                                            g.w,
                                            g.h,
                                        ],
                                        uv: g.uv,
                                        color: fg,
                                    };
                                    if g.color {
                                        color_texts.push(inst);
                                    } else {
                                        texts.push(inst);
                                    }
                                }
                            }
                        }
                    }
                    if cell.underline() {
                        rects.push(solid(
                            [
                                x,
                                (baseline + 2.0 * s).round(),
                                geom.cell_w,
                                (1.2 * s).max(1.0),
                            ],
                            fg,
                        ));
                    }
                    if cell.strike() {
                        rects.push(solid(
                            [
                                x,
                                (baseline - self.font.px * 0.3).round(),
                                geom.cell_w,
                                (1.2 * s).max(1.0),
                            ],
                            fg,
                        ));
                    }
                }
            }
            if !geom.focused {
                continue;
            }
            if let Some((cx, cy)) = snap.cursor {
                // A wide (CJK/emoji) glyph occupies two cells; the block
                // cursor must cover both. If the cursor is on the trailing
                // cell, start it one cell earlier.
                let tail = snap.cursor_wide_tail;
                let col = if tail { cx.saturating_sub(1) } else { cx };
                let wide = tail
                    || snap
                        .cells
                        .get(cy as usize * snap.cols as usize + col as usize)
                        .and_then(|c| c.text.chars().next())
                        .is_some_and(is_wide_char);
                cursor_cell = Some((col, cy, snap.cursor_style, wide));
            }

            // Scrollbar: only when the grid holds more rows than the viewport.
            let total = snap.scroll.total as f32;
            let visible = snap.scroll.len as f32;
            self.scrollbar_needed = total > visible && visible > 0.0;
            let scroll_alpha =
                scrollbar_alpha(self.scroll_drag.is_some(), self.scrollbar_visible_until);
            if total > visible && visible > 0.0 && scroll_alpha > 0.0 {
                sb_geom = draw_scroll_thumb(
                    &mut rects,
                    &self.theme,
                    ScrollbarPaint {
                        right: geom.right(),
                        track_y: geom.y + geom.pad_t,
                        track_h: geom.rows as f32 * geom.cell_h,
                        total,
                        visible,
                        offset: snap.scroll.offset as f32,
                        opacity: scroll_alpha,
                        s,
                    },
                );
            }
        }
        self.scrollbar = sb_geom;
        if self.scrollbar.is_none() {
            self.scrollbar_hover = false;
            self.scroll_drag = None;
        }
        if let (true, Some((col, row, style, wide))) = (self.cursor_on && self.focused, cursor_cell)
        {
            let x = layout.pad_l + col as f32 * layout.cell_w;
            let y = layout.focus_y + layout.pad_t + row as f32 * layout.cell_h;
            let cover_w = layout.cell_w * if wide { 2.0 } else { 1.0 };
            let color = self.theme.cursor;
            match style {
                CursorStyle::Bar => rects.push(round(
                    [x, y, (2.0 * s).max(1.0), layout.cell_h],
                    color,
                    1.0 * s,
                )),
                CursorStyle::Underline => rects.push(round(
                    [x, y + layout.cell_h - 2.0 * s, cover_w, (2.0 * s).max(1.0)],
                    color,
                    1.0 * s,
                )),
                CursorStyle::Hollow => rects.push(RectInstance {
                    rect: [x, y, cover_w, layout.cell_h],
                    color: [0.0, 0.0, 0.0, 0.0],
                    params: [1.5 * s, (1.5 * s).max(1.0), 0.0, 0.0],
                    border_color: color,
                }),
                CursorStyle::Block => {
                    rects.push(round([x, y, cover_w, layout.cell_h], color, 1.5 * s))
                }
            }
        }

        // Keep the IME candidate window anchored to the terminal cursor and
        // draw the composition text inline while it is being composed.
        if let Some((col, row, _, _)) = cursor_cell.filter(|_| self.rename.is_none()) {
            let area = (
                col,
                row,
                layout.cell_w.round() as u16,
                layout.cell_h.round() as u16,
            );
            if self.ime_area != Some(area) {
                self.ime_area = Some(area);
                if let Some(w) = &self.window {
                    let x = layout.pad_l + col as f32 * layout.cell_w;
                    let y = layout.focus_y + layout.pad_t + row as f32 * layout.cell_h;
                    w.set_ime_cursor_area(
                        PhysicalPosition::new(x.round() as f64, y.round() as f64),
                        PhysicalSize::new(layout.cell_w.max(1.0), layout.cell_h.max(1.0)),
                    );
                }
            }
            if !self.preedit.is_empty() {
                let start_x = layout.pad_l + col as f32 * layout.cell_w;
                let y = layout.focus_y + layout.pad_t + row as f32 * layout.cell_h;
                let baseline = y + baseline_offset;
                let mut x = start_x;
                for ch in self.preedit.chars() {
                    if ch != ' ' {
                        let g = self.font.glyph(0, ch, self.font.px).filter(|g| g.w > 0.0);
                        if let Some(g) = g {
                            let inst = TextInstance {
                                rect: [(x + g.left).round(), (baseline - g.top).round(), g.w, g.h],
                                uv: g.uv,
                                color: self.theme.fg,
                            };
                            if g.color {
                                color_texts.push(inst);
                            } else {
                                texts.push(inst);
                            }
                        }
                    }
                    x += layout.cell_w * if is_wide_char(ch) { 2.0 } else { 1.0 };
                }
                if x > start_x {
                    rects.push(solid(
                        [
                            start_x,
                            (y + layout.cell_h - 2.0 * s).round(),
                            x - start_x,
                            (1.5 * s).max(1.0),
                        ],
                        self.theme.fg,
                    ));
                }
            }
        }

        // All chrome lines are painted last (hard edges) so they stay a
        // single consistent 1pt line regardless of what is behind them.
        for r in line_rects {
            // Match macOS/Cmux separators: a single physical-pixel hairline
            // using the translucent system separator colour.
            let vertical = r[2] <= r[3];
            let rect = if vertical {
                let x = (r[0] + r[2] * 0.5).round();
                [x, r[1].round(), 1.0, r[3].round().max(1.0)]
            } else {
                let y = (r[1] + r[3] * 0.5).round();
                [r[0].round(), y, r[2].round().max(1.0), 1.0]
            };
            rects.push(RectInstance {
                rect,
                color: self.theme.tabbar_line,
                params: [0.0, 0.0, 1.0, 0.0],
                border_color: [0.0; 4],
            });
        }

        // ---- HUD ------------------------------------------------------
        if let Some((t, until)) = &self.hud {
            if *until > Instant::now() {
                let hud_px = (12.5 * s).round();
                let tw = self.font.text_width(t, hud_px);
                let pad = 12.0 * s;
                let hw = tw + pad * 2.0;
                let hh = 28.0 * s;
                let hx = layout.center_x + layout.center_w - hw - 18.0 * s;
                let hy = layout.h - hh - 16.0 * s;
                over_rects.push(round([hx, hy, hw, hh], self.theme.hud_bg, 8.0 * s));
                let base = hy
                    + (hh + self.font.ui_ascent_at(hud_px) - self.font.ui_descent_at(hud_px)) * 0.5;
                push_text(
                    &mut self.font,
                    &mut over_texts,
                    0,
                    t,
                    (hx + pad).round(),
                    base.round(),
                    hud_px,
                    self.theme.hud_text,
                );
            }
        }

        self.draw_popup_menu(
            s,
            size.width as f32,
            size.height as f32,
            &mut over_rects,
            &mut over_texts,
        );
        self.draw_history(
            &layout,
            &mut over_rects,
            &mut over_color_texts,
            &mut over_texts,
        );

        let uploads = self.font.take_uploads();
        let color_uploads = self.font.take_color_uploads();
        if let Some(s) = self.settings.as_mut() {
            s.renderer.upload_glyphs(uploads.clone());
            s.renderer.upload_color_glyphs(color_uploads.clone());
        }
        if let Some(r) = self.renderer.as_mut() {
            r.upload_glyphs(uploads);
            r.upload_color_glyphs(color_uploads);
            r.set_glass(self.glass_params);
            r.render(
                self.theme.window_bg,
                &rects,
                &texts,
                &color_texts,
                &over_rects,
                &over_color_texts,
                &over_texts,
                self.post,
            );
        }
        self.sync_title();
        self.hover_hit(layout);
    }

    fn draw_popup_menu(
        &mut self,
        s: f32,
        w: f32,
        h: f32,
        over_rects: &mut Vec<RectInstance>,
        over_texts: &mut Vec<TextInstance>,
    ) {
        if let Some(popup) = self.popup.as_mut() {
            popup.draw(
                &mut self.font,
                &self.theme,
                s,
                [w, h],
                over_rects,
                over_texts,
            );
        }
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn draw_history(
        &mut self,
        layout: &Layout,
        rects: &mut Vec<RectInstance>,
        color_texts: &mut Vec<TextInstance>,
        texts: &mut Vec<TextInstance>,
    ) {
        if let Some(panel) = self.history.as_mut() {
            panel.glass = self.glass_params;
            panel.draw(
                &mut self.font,
                &self.theme,
                layout,
                rects,
                color_texts,
                texts,
            );
        }
    }

    fn open_history(&mut self, row: VaultRow, anchor_y: Option<f32>) {
        let request = self.next_history_request;
        self.next_history_request = self.next_history_request.wrapping_add(1);
        self.history = Some(history::Panel::new(row.clone(), request, anchor_y));
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let load = transcript::load(&row);
            let _ = proxy.send_event(Msg::TranscriptLoaded(request, load));
        });
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn open_popup(&mut self, rows: Vec<menu::Row>, anchor: [f32; 2], right_aligned: bool) {
        self.popup = Some(popup_menu::PopupMenu::new(rows, anchor, right_aligned, 0.0));
        if let Some(w) = &self.window {
            w.set_cursor(CursorIcon::Default);
            w.request_redraw();
        }
    }

    fn run_menu_command(&mut self, el: &ActiveEventLoop, command: menu::Command) {
        match command {
            menu::Command::Terminal(action) => self.run_menu_action(action),
            menu::Command::View(compact) => {
                self.vault_panel.compact = compact;
                self.vault_panel.scroll = 0.0;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            menu::Command::RenameWorkspace(index) => self.start_rename(index),
            menu::Command::CloseWorkspace(index) => self.close_workspace(index, el),
            menu::Command::NewWorkspace => self.add_workspace_card(el),
            menu::Command::SetWorkspaceColor(index, color) => {
                self.set_workspace_color(index, color)
            }
        }
    }

    fn draw_right_panel(
        &mut self,
        layout: &Layout,
        s: f32,
        rects: &mut Vec<RectInstance>,
        texts: &mut Vec<TextInstance>,
        color_texts: &mut Vec<TextInstance>,
    ) {
        let right_x = layout.center_x + layout.center_w;
        let inner_x = right_x + RIGHT_PAD * s;
        let inner_w = (layout.right_w - 2.0 * RIGHT_PAD * s).max(1.0);
        let px = (13.0 * s).round();
        let small = (11.0 * s).round();
        let icon_px = (14.0 * s).round();
        let text_color = self.theme.sidebar_text;
        let dim = [
            text_color[0] * 0.62,
            text_color[1] * 0.62,
            text_color[2] * 0.62,
            text_color[3],
        ];
        let bottom = layout.h - 8.0 * s;
        let field_y = layout.breadcrumb_h + 10.0 * s;
        let ascent = self.font.ui_ascent_at(px);
        let round = |r: [f32; 4], c: [f32; 4], radius: f32| RectInstance {
            rect: r,
            color: c,
            params: [radius, 0.0, 0.0, 0.0],
            border_color: [0.0; 4],
        };

        match self.right_selected {
            0 => {
                // Files: path header plus a directory listing.
                rects.push(round(
                    [inner_x, field_y, inner_w, RIGHT_FIELD_H * s],
                    self.theme.panel_input_bg,
                    7.0 * s,
                ));
                self.push_icon(
                    texts,
                    Icon::ArrowUp,
                    [inner_x + 8.0 * s, field_y, 16.0 * s, RIGHT_FIELD_H * s],
                    icon_px,
                    text_color,
                );
                let path_text = shorten_path(&self.files_panel.dir);
                let label = self.fit_label(&path_text, px, inner_w - 40.0 * s);
                let base =
                    field_y + (RIGHT_FIELD_H * s + ascent - self.font.ui_descent_at(px)) * 0.5;
                push_text(
                    &mut self.font,
                    texts,
                    0,
                    &label,
                    (inner_x + 30.0 * s).round(),
                    base.round(),
                    px,
                    text_color,
                );

                let top = right_list_top(0, s, layout.breadcrumb_h);
                let row_h = RIGHT_ROW_H * s;
                let count = self.files_panel.entries.len();
                let max_scroll = (count as f32 * row_h - (bottom - top)).max(0.0);
                self.files_panel.scroll = self.files_panel.scroll.clamp(0.0, max_scroll);
                let scroll = self.files_panel.scroll;
                if count == 0 {
                    let msg = self
                        .files_panel
                        .error
                        .clone()
                        .unwrap_or_else(|| "空目录".into());
                    let label = self.fit_label(&msg, px, inner_w - 16.0 * s);
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        &label,
                        (inner_x + 8.0 * s).round(),
                        (top + 8.0 * s + ascent).round(),
                        px,
                        dim,
                    );
                }
                for i in 0..count {
                    let (name, is_dir) = {
                        let entry = &self.files_panel.entries[i];
                        (entry.name.clone(), entry.is_dir)
                    };
                    let y = top + i as f32 * row_h - scroll;
                    if y >= bottom {
                        break;
                    }
                    if y + row_h <= top {
                        continue;
                    }
                    if self.files_panel.hover == Some(i) {
                        let y0 = y.max(top - 2.0 * s);
                        let y1 = (y + row_h).min(bottom + 2.0 * s);
                        if y1 > y0 {
                            rects.push(round(
                                [inner_x, y0, inner_w, y1 - y0],
                                self.theme.sidebar_item_hover,
                                6.0 * s,
                            ));
                        }
                    }
                    let start = texts.len();
                    let icon = if is_dir {
                        Icon::FolderClosed
                    } else {
                        Icon::File
                    };
                    self.push_icon(
                        texts,
                        icon,
                        [inner_x + 8.0 * s, y, 16.0 * s, row_h],
                        icon_px,
                        text_color,
                    );
                    let label = self.fit_label(&name, px, inner_w - 40.0 * s);
                    let base = y + (row_h + ascent - self.font.ui_descent_at(px)) * 0.5;
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        &label,
                        (inner_x + 30.0 * s).round(),
                        base.round(),
                        px,
                        text_color,
                    );
                    clip_texts_rect(texts, start, inner_x, top, inner_x + inner_w, bottom);
                }
            }
            1 => {
                // Find: filter field plus matching files.
                rects.push(round(
                    [inner_x, field_y, inner_w, RIGHT_FIELD_H * s],
                    self.theme.panel_input_bg,
                    7.0 * s,
                ));
                self.push_icon(
                    texts,
                    Icon::Search,
                    [inner_x + 8.0 * s, field_y, 16.0 * s, RIGHT_FIELD_H * s],
                    (13.0 * s).round(),
                    text_color,
                );
                let base =
                    field_y + (RIGHT_FIELD_H * s + ascent - self.font.ui_descent_at(px)) * 0.5;
                let text_x = inner_x + 28.0 * s;
                let query = format!("{}{}", self.find_panel.query, self.find_panel.preedit);
                if query.is_empty() {
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        "搜索文件",
                        text_x.round(),
                        base.round(),
                        px,
                        dim,
                    );
                } else {
                    let label = self.fit_label(&query, px, inner_w - 40.0 * s);
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        &label,
                        text_x.round(),
                        base.round(),
                        px,
                        text_color,
                    );
                }
                if self.find_panel.focused {
                    let width = if query.is_empty() {
                        0.0
                    } else {
                        self.font.text_width(&query, px)
                    };
                    let cx = (text_x + width + s).min(inner_x + inner_w - 6.0 * s);
                    rects.push(RectInstance {
                        rect: [
                            cx.round(),
                            (field_y + 7.0 * s).round(),
                            s.max(1.5),
                            (RIGHT_FIELD_H - 14.0) * s,
                        ],
                        color: self.theme.cursor,
                        params: [0.0; 4],
                        border_color: [0.0; 4],
                    });
                }

                let top = right_list_top(1, s, layout.breadcrumb_h);
                let row_h = RIGHT_ROW_H * s;
                if self.find_panel.query.is_empty() && self.find_panel.preedit.is_empty() {
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        "输入文件名搜索",
                        (inner_x + 8.0 * s).round(),
                        (top + 8.0 * s + ascent).round(),
                        px,
                        dim,
                    );
                } else {
                    let count = self.find_panel.results.len();
                    let max_scroll = (count as f32 * row_h - (bottom - top)).max(0.0);
                    self.find_panel.scroll = self.find_panel.scroll.clamp(0.0, max_scroll);
                    let scroll = self.find_panel.scroll;
                    if count == 0 {
                        push_text(
                            &mut self.font,
                            texts,
                            0,
                            "没有匹配的文件",
                            (inner_x + 8.0 * s).round(),
                            (top + 8.0 * s + ascent).round(),
                            px,
                            dim,
                        );
                    }
                    for i in 0..count {
                        let (name, is_dir) = {
                            let entry = &self.find_panel.results[i];
                            (entry.name.clone(), entry.is_dir)
                        };
                        let y = top + i as f32 * row_h - scroll;
                        if y >= bottom {
                            break;
                        }
                        if y + row_h <= top {
                            continue;
                        }
                        if self.find_panel.hover == Some(i) {
                            let y0 = y.max(top - 2.0 * s);
                            let y1 = (y + row_h).min(bottom + 2.0 * s);
                            if y1 > y0 {
                                rects.push(round(
                                    [inner_x, y0, inner_w, y1 - y0],
                                    self.theme.sidebar_item_hover,
                                    6.0 * s,
                                ));
                            }
                        }
                        let start = texts.len();
                        let icon = if is_dir {
                            Icon::FolderClosed
                        } else {
                            Icon::File
                        };
                        self.push_icon(
                            texts,
                            icon,
                            [inner_x + 8.0 * s, y, 16.0 * s, row_h],
                            icon_px,
                            text_color,
                        );
                        let name = self.fit_label(&name, px, inner_w - 40.0 * s);
                        let name_base = y + (row_h + ascent - self.font.ui_descent_at(px)) * 0.5;
                        push_text(
                            &mut self.font,
                            texts,
                            0,
                            &name,
                            (inner_x + 30.0 * s).round(),
                            name_base.round(),
                            px,
                            text_color,
                        );
                        clip_texts_rect(texts, start, inner_x, top, inner_x + inner_w, bottom);
                    }
                }
            }
            2 => {
                // Sessions: recent / folder / agent grouped browser.
                let seg_px = (12.5 * s).round();
                let seg_label_px = (12.0 * s).round();
                let hover_fill = if self.theme.window_bg[0] > 0.5 {
                    [0.0, 0.0, 0.0, 0.08]
                } else {
                    [1.0, 1.0, 1.0, 0.08]
                };
                let pill_dim = [
                    text_color[0] * MUTED_TEXT,
                    text_color[1] * MUTED_TEXT,
                    text_color[2] * MUTED_TEXT,
                    text_color[3],
                ];
                for (mode, icon, label, pill) in self.vault_mode_pills(layout) {
                    let selected = self.vault_panel.mode == mode;
                    let hovered = self.vault_panel.mode_hover == Some(mode);
                    if selected {
                        rects.push(round(pill, self.theme.sidebar_item_hover, 7.0 * s));
                    } else if hovered {
                        rects.push(round(pill, hover_fill, 7.0 * s));
                    }
                    // Same active/muted pair as the header tabs.
                    let fg = if selected || hovered {
                        self.theme.tab_text
                    } else {
                        pill_dim
                    };
                    self.push_icon(
                        texts,
                        icon,
                        [pill[0] + 8.0 * s, pill[1], 14.0 * s, pill[3]],
                        seg_px,
                        fg,
                    );
                    let base = pill[1]
                        + (pill[3] + self.font.ui_ascent_at(seg_label_px)
                            - self.font.ui_descent_at(seg_label_px))
                            * 0.5;
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        label,
                        (pill[0] + 26.0 * s).round(),
                        base.round(),
                        seg_label_px,
                        fg,
                    );
                }

                // Search field plus its trailing ellipsis menu button.
                let (search, button) = self.vault_search_rects(layout);
                let (search_x, search_y, search_w, search_h) =
                    (search[0], search[1], search[2], search[3]);
                rects.push(round(search, self.theme.panel_input_bg, 7.0 * s));
                self.push_icon(
                    texts,
                    Icon::Search,
                    [search_x + 7.0 * s, search_y, 14.0 * s, search_h],
                    (13.0 * s).round(),
                    text_color,
                );
                if self.vault_panel.menu_button_hover {
                    rects.push(round(button, self.theme.sidebar_item_hover, 7.0 * s));
                }
                self.push_icon(
                    texts,
                    Icon::Ellipsis,
                    [button[0] + 6.0 * s, button[1], 14.0 * s, button[3]],
                    (13.0 * s).round(),
                    if self.vault_panel.menu_button_hover {
                        text_color
                    } else {
                        dim
                    },
                );
                let text_x = search_x + 28.0 * s;
                let search_px = (12.0 * s).round();
                let search_base = search_y
                    + (search_h + self.font.ui_ascent_at(search_px)
                        - self.font.ui_descent_at(search_px))
                        * 0.5;
                let query = format!("{}{}", self.vault_panel.query, self.vault_panel.preedit);
                if query.is_empty() {
                    if !self.vault_panel.focused {
                        push_text(
                            &mut self.font,
                            texts,
                            0,
                            "搜索会话…",
                            text_x.round(),
                            search_base.round(),
                            search_px,
                            dim,
                        );
                    }
                    if self.vault_panel.focused && self.cursor_on {
                        rects.push(RectInstance {
                            rect: [
                                text_x.round(),
                                (search_y + 7.0 * s).round(),
                                1.5 * s,
                                14.0 * s,
                            ],
                            color: self.theme.sidebar_text,
                            params: [0.0; 4],
                            border_color: [0.0; 4],
                        });
                    }
                } else {
                    let label = self.fit_label(&query, search_px, search_w - 40.0 * s);
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        &label,
                        text_x.round(),
                        search_base.round(),
                        search_px,
                        text_color,
                    );
                    if self.vault_panel.focused && self.cursor_on {
                        let cx = (text_x + self.font.text_width(&label, search_px) + s)
                            .min(search_x + search_w - 28.0 * s);
                        rects.push(RectInstance {
                            rect: [cx.round(), (search_y + 7.0 * s).round(), 1.5 * s, 14.0 * s],
                            color: self.theme.sidebar_text,
                            params: [0.0; 4],
                            border_color: [0.0; 4],
                        });
                    }
                    self.push_icon(
                        texts,
                        Icon::X,
                        [search_x + search_w - 22.0 * s, search_y, 14.0 * s, search_h],
                        (12.0 * s).round(),
                        dim,
                    );
                }

                // Grouped list.
                let top = search_y + search_h + 6.0 * s;
                let items = self.vault_items();
                let total: f32 = items
                    .iter()
                    .map(|it| vault_item_height(it, s, self.vault_panel.compact))
                    .sum();
                let max_scroll = (total - (bottom - top)).max(0.0);
                self.vault_panel.scroll = self.vault_panel.scroll.clamp(0.0, max_scroll);
                let scroll = self.vault_panel.scroll;
                if items.is_empty() {
                    let msg = if self.vault_panel.loading {
                        "正在加载会话…"
                    } else if self.vault_panel.query.is_empty() {
                        "没有找到 AI 会话"
                    } else {
                        "没有匹配的会话"
                    };
                    push_text(
                        &mut self.font,
                        texts,
                        0,
                        msg,
                        (inner_x + 2.0 * s).round(),
                        (top + 4.0 * s + ascent).round(),
                        px,
                        dim,
                    );
                }
                let text_start = texts.len();
                let color_start = color_texts.len();
                let rect_start = rects.len();
                let mut y = top - scroll;
                for (idx, item) in items.iter().enumerate() {
                    let h = vault_item_height(item, s, self.vault_panel.compact);
                    if y >= bottom {
                        break;
                    }
                    if y + h > top {
                        match item {
                            VaultItem::Group {
                                label,
                                count,
                                collapsed,
                                icon,
                                ..
                            } => {
                                // 8pt breathing room above each group.
                                let gy = y + 8.0 * s;
                                let gh = 28.0 * s;
                                let cy = gy + gh * 0.5;
                                match icon {
                                    VaultGroupIcon::Agent(Some(agent)) => {
                                        if let Some(g) =
                                            self.font.image_glyph(agent.key(), agent.png())
                                        {
                                            let side = 15.0 * s;
                                            color_texts.push(TextInstance {
                                                rect: [
                                                    (inner_x + 2.0 * s).round(),
                                                    (cy - side * 0.5).round(),
                                                    side,
                                                    side,
                                                ],
                                                uv: g.uv,
                                                color: [1.0; 4],
                                            });
                                        }
                                    }
                                    VaultGroupIcon::Agent(None) => {
                                        self.push_icon(
                                            texts,
                                            Icon::Users,
                                            [inner_x + 2.0 * s, gy, 15.0 * s, gh],
                                            icon_px,
                                            dim,
                                        );
                                    }
                                    VaultGroupIcon::Folder => {
                                        self.push_icon(
                                            texts,
                                            Icon::FolderClosed,
                                            [inner_x + 4.0 * s, gy, 15.0 * s, gh],
                                            icon_px,
                                            dim,
                                        );
                                    }
                                    VaultGroupIcon::Date => {
                                        self.push_icon(
                                            texts,
                                            Icon::Calendar,
                                            [inner_x + 4.0 * s, gy, 15.0 * s, gh],
                                            icon_px,
                                            dim,
                                        );
                                    }
                                }
                                let base = gy + (gh + ascent - self.font.ui_descent_at(px)) * 0.5;
                                push_text(
                                    &mut self.font,
                                    texts,
                                    0,
                                    label,
                                    (inner_x + 24.0 * s).round(),
                                    base.round(),
                                    px,
                                    text_color,
                                );
                                let lw = self.font.text_width(label, px);
                                let count_x = inner_x + 30.0 * s + lw;
                                let count_text = count.to_string();
                                let count_w = self.font.text_width_bold(&count_text, small);
                                push_text_bold(
                                    &mut self.font,
                                    texts,
                                    &count_text,
                                    count_x.round(),
                                    base.round(),
                                    small,
                                    dim,
                                );
                                self.push_icon(
                                    texts,
                                    if *collapsed {
                                        Icon::ChevronRight
                                    } else {
                                        Icon::ChevronDown
                                    },
                                    [count_x + count_w + 4.0 * s, gy, 17.0 * s, gh],
                                    (15.0 * s).round(),
                                    dim,
                                );
                            }
                            VaultItem::Row { row } => {
                                let compact = self.vault_panel.compact;
                                let (kind, title, folder, branch, modified) = {
                                    let r = &self.vault_panel.rows[*row];
                                    (
                                        r.kind.clone(),
                                        r.title.clone(),
                                        r.folder.clone(),
                                        r.branch.clone(),
                                        r.modified,
                                    )
                                };
                                if self.vault_panel.hover == Some(idx) {
                                    let hy0 = y.max(top);
                                    let hy1 = (y + h).min(bottom);
                                    if hy1 > hy0 {
                                        rects.push(round(
                                            [inner_x, hy0, inner_w, hy1 - hy0],
                                            self.theme.sidebar_item_hover,
                                            6.0 * s,
                                        ));
                                    }
                                }
                                let title_px = (12.0 * s).round();
                                let title_ascent = self.font.ui_ascent_at(title_px);
                                let title_descent = self.font.ui_descent_at(title_px);
                                let title_base = if compact {
                                    y + (h + title_ascent - title_descent) * 0.5
                                } else {
                                    y + 20.0 * s
                                };
                                if let Some(agent) = agent_from_kind(&kind) {
                                    if let Some(g) = self.font.image_glyph(agent.key(), agent.png())
                                    {
                                        let side = 16.0 * s;
                                        let icon_y = if compact {
                                            y + (h - side) * 0.5
                                        } else {
                                            y + 7.0 * s
                                        };
                                        color_texts.push(TextInstance {
                                            rect: [
                                                (inner_x + 10.0 * s).round(),
                                                icon_y.round(),
                                                side,
                                                side,
                                            ],
                                            uv: g.uv,
                                            color: [1.0; 4],
                                        });
                                    }
                                }
                                let time = relative_time(modified);
                                let time_w = self.font.text_width(&time, small);
                                let time_ascent = self.font.ui_ascent_at(small);
                                let time_descent = self.font.ui_descent_at(small);
                                let time_base = if compact {
                                    y + (h + time_ascent - time_descent) * 0.5
                                } else {
                                    y + 20.0 * s
                                };
                                push_text(
                                    &mut self.font,
                                    texts,
                                    0,
                                    &time,
                                    (inner_x + inner_w - 8.0 * s - time_w).round(),
                                    time_base.round(),
                                    small,
                                    dim,
                                );
                                // Rounded rect dot, centred on the time text.
                                let time_center = time_base - (time_ascent - time_descent) * 0.5;
                                let dot = 5.0 * s;
                                rects.push(round(
                                    [
                                        (inner_x + inner_w - 19.0 * s - time_w).round(),
                                        (time_center - dot * 0.5).round(),
                                        dot,
                                        dot,
                                    ],
                                    dim,
                                    dot * 0.5,
                                ));
                                let title_w = (inner_w - 30.0 * s - 70.0 * s).max(10.0);
                                let title = self.fit_label(&title, title_px, title_w);
                                push_text(
                                    &mut self.font,
                                    texts,
                                    0,
                                    &title,
                                    (inner_x + 30.0 * s).round(),
                                    title_base.round(),
                                    title_px,
                                    text_color,
                                );
                                if !compact {
                                    let sub = if branch.is_empty() {
                                        folder.clone()
                                    } else {
                                        format!("{} · {}", folder, branch)
                                    };
                                    let sub = self.fit_label(&sub, small, inner_w - 38.0 * s);
                                    push_text(
                                        &mut self.font,
                                        texts,
                                        0,
                                        &sub,
                                        (inner_x + 30.0 * s).round(),
                                        (y + 36.0 * s).round(),
                                        small,
                                        dim,
                                    );
                                }
                            }
                            VaultItem::More { .. } => {
                                if self.vault_panel.hover == Some(idx) {
                                    let hy0 = y.max(top);
                                    let hy1 = (y + h).min(bottom);
                                    if hy1 > hy0 {
                                        rects.push(round(
                                            [inner_x, hy0, inner_w, hy1 - hy0],
                                            self.theme.sidebar_item_hover,
                                            6.0 * s,
                                        ));
                                    }
                                }
                                push_text(
                                    &mut self.font,
                                    texts,
                                    0,
                                    "显示更多",
                                    (inner_x + 30.0 * s).round(),
                                    (y + 16.0 * s).round(),
                                    px,
                                    dim,
                                );
                            }
                        }
                    }
                    y += h;
                }
                // Row backgrounds and the time dot must not creep over the
                // search field when the list is scrolled.
                clip_rects_rect(rects, rect_start, inner_x, top, inner_x + inner_w, bottom);
                clip_texts_rect(texts, text_start, inner_x, top, inner_x + inner_w, bottom);
                clip_texts_rect(
                    color_texts,
                    color_start,
                    inner_x,
                    top,
                    inner_x + inner_w,
                    bottom,
                );

                self.vault_panel.scrollbar = None;
                let viewport = (bottom - top).max(1.0);
                let scroll_alpha = scrollbar_alpha(
                    self.vault_panel.scroll_drag.is_some(),
                    self.vault_panel
                        .last_scroll
                        .map(|t| t + SCROLLBAR_HIDE_DELAY),
                );
                if scroll_alpha > 0.0 {
                    self.vault_panel.scrollbar = draw_scroll_thumb(
                        rects,
                        &self.theme,
                        ScrollbarPaint {
                            right: right_x + layout.right_w,
                            track_y: top,
                            track_h: viewport,
                            total,
                            visible: viewport,
                            offset: scroll,
                            opacity: scroll_alpha,
                            s,
                        },
                    );
                }
            }
            _ => {}
        }
    }

    fn hover_hit(&mut self, layout: Layout) {
        let mx = self.mouse.x as f32;
        let my = self.mouse.y as f32;
        if self.history.is_some() {
            if let Some(panel) = self.history.as_mut() {
                panel.hover(mx, my);
            }
            return;
        }
        if self.popup.is_some() {
            let changed = self
                .popup
                .as_mut()
                .is_some_and(|popup| popup.hover_at(mx, my));
            if changed {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return;
        }

        let mut icon_hover = None;
        for (icon, r) in self.header_left_icons(&layout) {
            if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                icon_hover = Some(icon);
            }
        }
        if layout.right_w > 0.0 {
            let r = self.header_right_x(&layout);
            if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                icon_hover = Some(Icon::X);
            }
        }
        let mut right_hover = usize::MAX;
        if layout.right_w > 0.0 {
            for (_, _, r, _, id) in self.header_right_items(&layout).iter() {
                if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                    right_hover = *id;
                }
            }
        }
        if self.right_selected == 2 {
            let (_, button_rect) = self.vault_search_rects(&layout);
            let button_hover = mx >= button_rect[0]
                && mx <= button_rect[0] + button_rect[2]
                && my >= button_rect[1]
                && my <= button_rect[1] + button_rect[3];
            if button_hover != self.vault_panel.menu_button_hover {
                self.vault_panel.menu_button_hover = button_hover;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            let mut mode_hover = None;
            for (mode, _, _, pill) in self.vault_mode_pills(&layout) {
                if mx >= pill[0]
                    && mx <= pill[0] + pill[2]
                    && my >= pill[1]
                    && my <= pill[1] + pill[3]
                {
                    mode_hover = Some(mode);
                }
            }
            if mode_hover != self.vault_panel.mode_hover {
                self.vault_panel.mode_hover = mode_hover;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
        } else if self.vault_panel.mode_hover.is_some() {
            self.vault_panel.mode_hover = None;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }

        // Chips and actions of every pane's own tab row.
        let mut chip_hover = None;
        let mut chip_close_hover = None;
        let mut pane_icon_hover = None;
        let s = layout.s;
        let tab_row_h = TAB_H * s;
        for geom in &layout.panes {
            if my < geom.y || my > geom.y + tab_row_h || mx < geom.x || mx > geom.x + geom.w {
                continue;
            }
            let chips_end = pane_chips_end(geom, s);
            let chips = self.visible_chips(geom, s);
            for (i, _, x, w) in &chips {
                let x0 = (*x).max(geom.x);
                let x1 = (*x + *w).min(chips_end);
                if mx >= x0 && mx <= x1 {
                    let close_cx = *x + *w - TAB_CLOSE_RIGHT * s;
                    if close_cx >= x0 && close_cx <= x1 && (mx - close_cx).abs() <= 9.0 * s {
                        chip_close_hover = Some((geom.id, *i));
                    } else {
                        chip_hover = Some((geom.id, *i));
                    }
                }
            }
            for (icon, r) in self.pane_center_icons(geom, s) {
                if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                    pane_icon_hover = Some((geom.id, icon));
                }
            }
        }

        let mut files_hover = None;
        let mut find_hover = None;
        let mut vault_hover = None;
        if layout.right_w > 0.0 && mx >= layout.center_x + layout.center_w {
            let top = right_list_top(self.right_selected, s, layout.breadcrumb_h);
            if my >= top {
                if self.right_selected == 2 {
                    let items = self.vault_items();
                    let mut y = top - self.vault_panel.scroll;
                    for (idx, item) in items.iter().enumerate() {
                        let h = vault_item_height(item, s, self.vault_panel.compact);
                        if my >= y && my < y + h {
                            if matches!(item, VaultItem::Row { .. } | VaultItem::More { .. }) {
                                vault_hover = Some(idx);
                            }
                            break;
                        }
                        y += h;
                    }
                } else {
                    let row_h = right_row_height(self.right_selected, s);
                    let (scroll, count) = match self.right_selected {
                        0 => (self.files_panel.scroll, self.files_panel.entries.len()),
                        1 => (self.find_panel.scroll, self.find_panel.results.len()),
                        _ => (0.0, 0),
                    };
                    let idx = ((my - top + scroll) / row_h).floor();
                    if idx >= 0.0 && (idx as usize) < count {
                        let idx = idx as usize;
                        match self.right_selected {
                            0 => files_hover = Some(idx),
                            1 => find_hover = Some(idx),
                            _ => {}
                        }
                    }
                }
            }
        }

        let card_h = WORKSPACE_CARD_H * s;
        let gap = 8.0 * s;
        let margin = 8.0 * s;
        let card_w = layout.left_w - margin * 2.0;
        let mut sidebar_hover = usize::MAX;
        let mut workspace_close_hover = None;
        if layout.left_w > 0.0 && mx >= margin && mx <= layout.left_w - margin {
            let top = layout.breadcrumb_h + 8.0 * s;
            if my >= top {
                let slot = card_h + gap;
                let scroll = self.workspace_scroll_offset(&layout);
                let idx = ((my - top + scroll) / slot).floor() as i64;
                let y0 = top + idx as f32 * slot - scroll;
                if idx >= 0 && my <= y0 + card_h && (idx as usize) < self.workspace_cards.len() {
                    let idx = idx as usize;
                    sidebar_hover = idx;
                    let close = workspace_close_rect(margin, card_w, y0, s);
                    if mx >= close[0]
                        && mx <= close[0] + close[2]
                        && my >= close[1]
                        && my <= close[1] + close[3]
                    {
                        workspace_close_hover = Some(idx);
                    }
                }
            }
        }
        if icon_hover != self.icon_hover
            || right_hover != self.right_hover
            || chip_hover != self.chip_hover
            || chip_close_hover != self.chip_close_hover
            || pane_icon_hover != self.pane_icon_hover
            || sidebar_hover != self.sidebar_hover
            || self.workspace_close_hover != workspace_close_hover
            || files_hover != self.files_panel.hover
            || find_hover != self.find_panel.hover
            || vault_hover != self.vault_panel.hover
        {
            self.icon_hover = icon_hover;
            self.right_hover = right_hover;
            self.chip_hover = chip_hover;
            self.chip_close_hover = chip_close_hover;
            self.pane_icon_hover = pane_icon_hover;
            self.sidebar_hover = sidebar_hover;
            self.workspace_close_hover = workspace_close_hover;
            self.files_panel.hover = files_hover;
            self.find_panel.hover = find_hover;
            self.vault_panel.hover = vault_hover;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn divider_at(&self, layout: &Layout, x: f32, y: f32) -> Option<Side> {
        let tol = 5.0 * layout.s;
        if y < 0.0 {
            return None;
        }
        if layout.left_w > 0.0 && (x - layout.left_w).abs() <= tol {
            return Some(Side::Left);
        }
        if layout.right_w > 0.0 {
            let edge = layout.center_x + layout.center_w;
            if (x - edge).abs() <= tol {
                return Some(Side::Right);
            }
        }
        None
    }

    fn pane_divider_at(&self, layout: &Layout, x: f32, y: f32) -> Option<DividerGeom> {
        let tol = 4.0 * layout.s;
        let header = TAB_H * layout.s;
        layout
            .dividers
            .iter()
            .find(|d| {
                let area = d.area;
                let rect = d.rect;
                match d.dir {
                    SplitDir::Columns => {
                        x >= rect[0] - tol
                            && x <= rect[0] + rect[2] + tol
                            && y >= area[1] + header
                            && y <= area[1] + area[3]
                    }
                    SplitDir::Rows => {
                        y >= rect[1] - tol
                            && y <= rect[1] + rect[3]
                            && x >= area[0]
                            && x <= area[0] + area[2]
                    }
                }
            })
            .copied()
    }

    fn apply_pane_drag(&mut self, layout: &Layout, x: f32, y: f32) {
        let Some(drag) = self.pane_drag else {
            return;
        };
        let s = layout.s;
        let (min_first, min_second) = match drag.dir {
            SplitDir::Columns => (260.0 * s, 260.0 * s),
            SplitDir::Rows => (120.0 * s, 120.0 * s),
        };
        let (start, extent, pos) = match drag.dir {
            SplitDir::Columns => (drag.area[0], (drag.area[2] - drag.gap).max(1.0), x),
            SplitDir::Rows => (drag.area[1], (drag.area[3] - drag.gap).max(1.0), y),
        };
        let lo = min_first.min(extent * 0.5) / extent;
        let hi = 1.0 - min_second.min(extent * 0.5) / extent;
        let ratio = ((pos - start) / extent).clamp(lo, hi);
        if set_split_ratio(&mut self.root, drag.key, ratio) {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn apply_sidebar_drag(&mut self, layout: &Layout, x: f32) {
        let Some(drag) = self.sidebar_drag else {
            return;
        };
        let s = layout.s;
        let total_w = (layout.center_x + layout.center_w + layout.right_w) / s;
        let other = match drag.side {
            Side::Left => layout.right_w / s,
            Side::Right => layout.left_w / s,
        };
        let (min, delta) = match drag.side {
            // Left grows when dragged right; right grows when dragged left.
            Side::Left => (LEFT_W, (x - drag.start_x) / s),
            Side::Right => (RIGHT_W, (drag.start_x - x) / s),
        };
        let max = (total_w - other - 320.0).clamp(min, 480.0);
        let value = (drag.start_width + delta).clamp(min, max);
        match drag.side {
            Side::Left => self.left_width = Some(value),
            Side::Right => self.right_width = Some(value),
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn update_divider_hover(&mut self, layout: &Layout, x: f32, y: f32) {
        let over_scrollbar = self.scrollbar_contains(layout, x, y);
        let side = if over_scrollbar {
            None
        } else {
            self.divider_at(layout, x, y)
        };
        let pane_div = if side.is_none() && !over_scrollbar {
            self.pane_divider_at(layout, x, y)
        } else {
            None
        };
        let cursor = if side.is_some() {
            CursorIcon::EwResize
        } else {
            match pane_div {
                Some(d) if d.dir == SplitDir::Columns => CursorIcon::EwResize,
                Some(_) => CursorIcon::NsResize,
                None => CursorIcon::Default,
            }
        };
        if let Some(w) = &self.window {
            w.set_cursor(cursor);
        }
        if side != self.divider_hover {
            self.divider_hover = side;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn scrollbar_contains(&self, layout: &Layout, x: f32, y: f32) -> bool {
        if !self.scrollbar_needed {
            return false;
        }
        let edge = layout.focus_right;
        let top = layout.focus_y + layout.pad_t;
        let bottom = layout.focus_bottom;
        x >= edge - (SCROLLBAR_W_MAX + 4.0) * layout.s && x <= edge && y >= top && y <= bottom
    }

    fn workspace_list_metrics(&self, layout: &Layout) -> (f32, f32, f32, f32) {
        let s = layout.s;
        let top = layout.breadcrumb_h + 8.0 * s;
        let slot = (WORKSPACE_CARD_H + WORKSPACE_GAP) * s;
        let gap = WORKSPACE_GAP * s;
        let viewport = (layout.h - 8.0 * s - top).max(1.0);
        let content = (self.workspace_cards.len() as f32 * slot - gap).max(0.0);
        (top, viewport, content, (content - viewport).max(0.0))
    }

    fn workspace_scroll_offset(&self, layout: &Layout) -> f32 {
        let (_, _, _, max) = self.workspace_list_metrics(layout);
        self.workspace_scroll.clamp(0.0, max)
    }

    fn try_begin_workspace_scrollbar_drag(&mut self, layout: &Layout, x: f32, y: f32) -> bool {
        let Some(g) = self.workspace_scrollbar else {
            return false;
        };
        let Some((grab, on_thumb)) = scrollbar_grab(&g, layout.left_w, x, y, layout.s) else {
            return false;
        };
        self.workspace_scroll_drag = Some(ScrollDrag { grab });
        self.workspace_scrollbar_visible_until = Some(Instant::now() + SCROLLBAR_HIDE_DELAY);
        if !on_thumb {
            self.apply_workspace_scrollbar_y(y, grab);
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
        true
    }

    fn apply_vault_scroll_y(&mut self, y: f32, grab: f32) {
        let Some(g) = self.vault_panel.scrollbar else {
            return;
        };
        self.vault_panel.scroll = scrollbar_offset_for(&g, y, grab);
        self.vault_panel.last_scroll = Some(Instant::now());
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn reorder_right_tab(&mut self, id: usize, mx: f32, layout: &Layout) {
        let items = self.right_tab_layout(layout);
        let Some(cur) = items.iter().position(|it| it.4 == id) else {
            return;
        };
        let mut target = 0usize;
        for item in &items {
            if item.4 == id {
                continue;
            }
            let center = item.2[0] + item.2[2] * 0.5;
            if mx > center {
                target += 1;
            }
        }
        if target == cur {
            return;
        }
        let mut order = self.right_order.clone();
        order.remove(cur);
        order.insert(target.min(order.len()), id);
        if order != self.right_order {
            self.right_order = order;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn apply_workspace_scrollbar_y(&mut self, y: f32, grab: f32) {
        let Some(g) = self.workspace_scrollbar else {
            return;
        };
        // Keep the raw offset (the draw snaps it to whole cards).
        self.workspace_scroll = scrollbar_offset_for(&g, y, grab);
        self.workspace_scrollbar_visible_until = Some(Instant::now() + SCROLLBAR_HIDE_DELAY);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn try_begin_scrollbar_drag(&mut self, layout: &Layout, x: f32, y: f32) -> bool {
        if !self.scrollbar_contains(layout, x, y) {
            return false;
        }
        let Some(g) = self.scrollbar else {
            return false;
        };
        let Some((grab, on_thumb)) = scrollbar_grab(&g, layout.focus_right, x, y, layout.s) else {
            return false;
        };
        self.selection = None;
        self.press_cell = None;
        self.scrollbar_hover = true;
        self.scroll_drag = Some(ScrollDrag { grab });
        self.scrollbar_visible_until = Some(Instant::now() + SCROLLBAR_HIDE_DELAY);
        if !on_thumb {
            self.apply_scrollbar_y(y, grab);
        }
        if let Some(w) = &self.window {
            w.focus_window();
            w.request_redraw();
        }
        true
    }

    fn apply_scrollbar_y(&mut self, y: f32, grab: f32) {
        let Some(g) = self.scrollbar else {
            return;
        };
        let row = scrollbar_offset_for(&g, y, grab).round() as u64;
        if let Some(tab) = self.focused_tab_mut() {
            tab.session.scroll_to(row);
        }
        self.scrollbar_visible_until = Some(Instant::now() + SCROLLBAR_HIDE_DELAY);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cell_at(&self, layout: &Layout, x: f32, y: f32) -> Option<(u16, u16)> {
        if x < layout.pad_l || y < layout.focus_y + layout.pad_t {
            return None;
        }
        let col = ((x - layout.pad_l) / layout.cell_w).floor();
        let row = ((y - layout.focus_y - layout.pad_t) / layout.cell_h).floor();
        if col < 0.0 || row < 0.0 {
            return None;
        }
        if row >= layout.rows as f32 || col >= layout.cols as f32 {
            return None;
        }
        Some((row as u16, col as u16))
    }

    fn terminal_mouse_modes(&self) -> MouseModes {
        self.focused_tab()
            .map(|t| t.session.terminal.mouse_modes())
            .unwrap_or_default()
    }

    /// Send a button press/release or motion to the focused application when
    /// it enabled mouse reporting. Returns true when the event was consumed.
    fn forward_terminal_mouse(&mut self, button: u8, press: bool, motion: bool) -> bool {
        let modes = self.terminal_mouse_modes();
        if !modes.tracking {
            return false;
        }
        let layout = self.layout();
        let mx = self.mouse.x as f32;
        let my = self.mouse.y as f32;
        let inside = self.cell_at(&layout, mx, my);
        let cell = match inside {
            Some(c) => c,
            None if !press && !motion => match self.terminal_mouse_cell {
                Some(c) => c,
                None => return false,
            },
            None => return false,
        };
        self.terminal_mouse_cell = Some(cell);
        let (row, col) = cell;
        let mut code = button;
        if motion {
            code |= 32;
        }
        if self.mods.shift_key() {
            code |= 4;
        }
        if self.mods.alt_key() {
            code |= 8;
        }
        if self.mods.control_key() {
            code |= 16;
        }
        let seq = mouse_sequence(modes, code, press, col, row);
        if let Some(tab) = self.focused_tab_mut() {
            tab.session.write(&seq);
        }
        true
    }

    fn forward_terminal_wheel(&mut self, up: bool) -> bool {
        let modes = self.terminal_mouse_modes();
        if !modes.tracking {
            return false;
        }
        let layout = self.layout();
        let Some((row, col)) = self.cell_at(&layout, self.mouse.x as f32, self.mouse.y as f32)
        else {
            return false;
        };
        let mut code = if up { 64u8 } else { 65u8 };
        if self.mods.shift_key() {
            code |= 4;
        }
        if self.mods.alt_key() {
            code |= 8;
        }
        if self.mods.control_key() {
            code |= 16;
        }
        let seq = mouse_sequence(modes, code, true, col, row);
        if let Some(tab) = self.focused_tab_mut() {
            tab.session.write(&seq);
        }
        true
    }

    /// Move the shell's line-editor cursor to the clicked cell. This mirrors
    /// Ghostty's "cursor-click-to-move": only active at a semantic prompt
    /// (OSC 133), never while a full-screen program or mouse-tracking app owns
    /// the screen, and it moves with arrow keys so the shell decides the edit.
    fn try_click_move(&mut self, cell: (u16, u16)) {
        let (left, count, app_cursor) = {
            let Some(tab) = self.focused_tab_mut() else {
                return;
            };
            let input_start = tab.session.terminal.input_start();
            let (left, count) = {
                let snap = tab.session.terminal.snapshot();
                if !snap.cursor_at_prompt || snap.mouse_tracking || !snap.scroll.active {
                    return;
                }
                let Some((ccol, crow)) = snap.cursor else {
                    return;
                };
                let cursor = (crow, ccol);

                // The input line may soft-wrap across several screen rows using
                // the cell (row, col) where the shell reported input start.
                let target = match input_start {
                    // A start row below the cursor means the recorded origin is
                    // stale (resize/scroll), so only same-row moves are safe.
                    Some((scol, srow)) if srow <= crow => {
                        if cell.0 < srow || (cell.0 == srow && cell.1 < scol) {
                            (srow, scol)
                        } else {
                            cell
                        }
                    }
                    // Without a usable semantic prompt origin only same-row
                    // moves are safe.
                    _ => {
                        if cell.0 != crow {
                            return;
                        }
                        cell
                    }
                };
                if target == cursor {
                    return;
                }
                if target < cursor {
                    (true, count_input_cells(snap, target, cursor, false))
                } else {
                    (false, count_input_cells(snap, cursor, target, true))
                }
            };
            if count == 0 {
                return;
            }
            (left, count, tab.session.app_cursor())
        };
        let seq: &[u8] = match (left, app_cursor) {
            (true, true) => b"\x1bOD",
            (true, false) => b"\x1b[D",
            (false, true) => b"\x1bOC",
            (false, false) => b"\x1b[C",
        };
        let mut bytes = Vec::with_capacity(count as usize * seq.len());
        for _ in 0..count {
            bytes.extend_from_slice(seq);
        }
        // The shell redraws once per arrow key. Hold frames until its output
        // settles so the cursor jumps straight to the target instead of
        // stepping across every intermediate cell.
        self.click_move_until = Some(Instant::now() + Duration::from_millis(400));
        self.pty_redraw_deadline = None;
        self.pty_redraw_cap = None;
        if let Some(tab) = self.focused_tab_mut() {
            tab.session.write(&bytes);
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn selected_text(&mut self) -> Option<String> {
        let sel = self.selection?;
        if self.sel_session == 0 {
            return None;
        }
        let (a, b) = if sel.start <= sel.end {
            (sel.start, sel.end)
        } else {
            (sel.end, sel.start)
        };
        let ptab = self.root.tab_mut(self.sel_session)?;
        let snap = ptab.session.terminal.snapshot();
        let cols = snap.cols;
        let rows = snap.rows;
        let mut out = String::new();
        for r in a.0..=b.0.min(rows.saturating_sub(1)) {
            let c0 = if r == a.0 { a.1 } else { 0 };
            let c1 = if r == b.0 {
                b.1.min(cols.saturating_sub(1))
            } else {
                cols.saturating_sub(1)
            };
            let mut line = String::new();
            for c in c0..=c1.min(cols.saturating_sub(1)) {
                let cell = &snap.cells[(r as usize) * (cols as usize) + c as usize];
                line.push_str(&cell.text);
            }
            out.push_str(line.trim_end());
            if r != b.0 {
                out.push('\n');
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    fn copy_selection(&mut self) {
        if let Some(text) = self.selected_text() {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                let _ = cb.set_text(text);
            }
        }
    }

    fn hud_text(&mut self, text: impl Into<String>, ms: u64) {
        self.hud = Some((text.into(), Instant::now() + Duration::from_millis(ms)));
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn current_input_text(&mut self) -> Option<(String, u64)> {
        let tab = self.focused_tab_mut()?;
        let id = tab.id;
        let input_start = tab.session.terminal.input_start()?;
        let snap = tab.session.terminal.snapshot();
        let (ccol, crow) = snap.cursor?;
        let (scol, srow) = input_start;
        if (srow, scol) > (crow, ccol) {
            return None;
        }
        let cols = snap.cols as usize;
        let mut out = String::new();
        for r in srow..=crow {
            let c0 = if r == srow { scol as usize } else { 0 };
            let c1 = if r == crow {
                ccol as usize
            } else {
                cols.saturating_sub(1)
            };
            for c in c0..c1.min(cols.saturating_sub(1)) {
                out.push_str(&snap.cells[r as usize * cols + c].text);
            }
        }
        Some((out, id))
    }

    fn autofill_command(&mut self) {
        let Some((input, _)) = self.current_input_text() else {
            self.hud_text("没有可填充的输入", 1600);
            return;
        };
        let history = zsh_history_commands();
        let candidate = if input.trim().is_empty() {
            history.last().cloned()
        } else {
            history
                .iter()
                .rev()
                .find(|cmd| cmd.starts_with(&input) && cmd.len() > input.len())
                .cloned()
        };
        let Some(cmd) = candidate else {
            self.hud_text("没有匹配的历史命令", 1600);
            return;
        };
        let suffix = &cmd[input.len()..];
        if let Some(tab) = self.focused_tab_mut() {
            tab.session.write(suffix.as_bytes());
        }
        let mut label = cmd.clone();
        if label.chars().count() > 40 {
            label = label.chars().take(40).collect::<String>() + "…";
        }
        self.hud_text(format!("自动填充: {label}"), 2000);
    }

    fn paste_clipboard(&mut self) {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            if let Ok(text) = cb.get_text() {
                let bracketed = self
                    .focused_tab()
                    .map(|t| t.session.bracketed_paste())
                    .unwrap_or(false);
                let payload = input::paste_payload(&text, bracketed);
                self.reset_scroll();
                if let Some(tab) = self.focused_tab_mut() {
                    tab.session.write(&payload);
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
        }
    }

    /// Park the active workspace's terminal tree so another one can be shown.
    fn park_active_workspace(&mut self) {
        if let Some(ws) = self.workspaces.get_mut(self.workspace_selected) {
            if ws.root.is_none() {
                ws.root = Some(std::mem::replace(&mut self.root, PaneNode::Empty));
                ws.focused_pane = self.focused_pane;
                ws.sel_session = self.sel_session;
            }
        }
    }

    /// Take a suspended workspace's tree back into the live slots.
    fn set_workspace_color(&mut self, index: usize, color: Option<usize>) {
        if let Some(card) = self.workspace_cards.get_mut(index) {
            card.color = color;
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// The title currently shown on a card, used as the rename seed.
    fn workspace_card_edit_title(&self, index: usize) -> String {
        let Some(card) = self.workspace_cards.get(index) else {
            return String::new();
        };
        if let Some(custom) = &card.custom_title {
            return custom.clone();
        }
        let mut title = card.title.clone();
        if let Some(cwd) = self.workspace_cwd_at(index) {
            title = workspace_title(&cwd);
        }
        if self.workspace_active_agent(index).is_some() {
            if let Some(active) = self.workspace_active_tab_title(index) {
                if !active.is_empty() {
                    title = active;
                }
            }
        }
        title
    }

    fn start_rename(&mut self, index: usize) {
        if index >= self.workspace_cards.len() {
            return;
        }
        let text = self.workspace_card_edit_title(index);
        let cursor = text.chars().count();
        self.rename = Some(RenameState {
            index,
            text,
            cursor,
            preedit: String::new(),
            field: [0.0; 4],
        });
        self.find_panel.focused = false;
        self.vault_panel.focused = false;
        self.preedit.clear();
        self.find_panel.preedit.clear();
        self.vault_panel.preedit.clear();
        self.selection = None;
        self.cursor_on = true;
        self.blink_at = Instant::now() + Duration::from_millis(530);
        self.ime_area = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn commit_rename(&mut self) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        let text = rename.text.trim().to_string();
        if let Some(card) = self.workspace_cards.get_mut(rename.index) {
            card.custom_title = if text.is_empty() { None } else { Some(text) };
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn rename_insert(&mut self, text: &str) {
        if let Some(rename) = &mut self.rename {
            let mut chars: Vec<char> = rename.text.chars().collect();
            let at = rename.cursor.min(chars.len());
            chars.splice(at..at, text.chars());
            rename.cursor = at + text.chars().count();
            rename.text = chars.into_iter().collect();
        }
    }

    fn rename_delete(&mut self, before: bool) {
        if let Some(rename) = &mut self.rename {
            let mut chars: Vec<char> = rename.text.chars().collect();
            if before {
                if rename.cursor > 0 {
                    rename.cursor -= 1;
                    chars.remove(rename.cursor);
                }
            } else if rename.cursor < chars.len() {
                chars.remove(rename.cursor);
            }
            rename.text = chars.into_iter().collect();
        }
    }

    fn handle_rename_key(&mut self, event: &winit::event::KeyEvent) -> bool {
        if self.rename.is_none() {
            return false;
        }
        match event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.rename = None;
            }
            Key::Named(NamedKey::Enter) => {
                self.commit_rename();
                return true;
            }
            Key::Named(NamedKey::Backspace) => self.rename_delete(true),
            Key::Named(NamedKey::Delete) => self.rename_delete(false),
            Key::Named(NamedKey::ArrowLeft) => {
                if let Some(rename) = &mut self.rename {
                    rename.cursor = rename.cursor.saturating_sub(1);
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(rename) = &mut self.rename {
                    rename.cursor = (rename.cursor + 1).min(rename.text.chars().count());
                }
            }
            Key::Named(NamedKey::Home) => {
                if let Some(rename) = &mut self.rename {
                    rename.cursor = 0;
                }
            }
            Key::Named(NamedKey::End) => {
                if let Some(rename) = &mut self.rename {
                    rename.cursor = rename.text.chars().count();
                }
            }
            _ => {
                if !self.mods.super_key() && !self.mods.control_key() {
                    if let Some(text) = &event.text {
                        let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
                        if !filtered.is_empty() {
                            self.rename_insert(&filtered);
                        }
                    }
                }
            }
        }
        self.cursor_on = true;
        self.blink_at = Instant::now() + Duration::from_millis(530);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
        true
    }

    fn workspace_card_at(&self, layout: &Layout, mx: f32, my: f32) -> Option<usize> {
        if layout.left_w <= 0.0 || mx >= layout.left_w || my < layout.breadcrumb_h {
            return None;
        }
        let s = layout.s;
        let card_h = WORKSPACE_CARD_H * s;
        let gap = WORKSPACE_GAP * s;
        let margin = 8.0 * s;
        if mx < margin || mx > layout.left_w - margin {
            return None;
        }
        let top = layout.breadcrumb_h + 8.0 * s;
        let slot = card_h + gap;
        let scroll = self.workspace_scroll_offset(layout);
        let index = ((my - top + scroll) / slot).floor();
        if index < 0.0 {
            return None;
        }
        let index = index as usize;
        let y = top + index as f32 * slot - scroll;
        (my <= y + card_h && index < self.workspace_cards.len()).then_some(index)
    }

    fn restore_workspace(&mut self, idx: usize) -> bool {
        let restored = self.workspaces.get_mut(idx).and_then(|ws| {
            ws.root
                .take()
                .map(|root| (root, ws.focused_pane, ws.sel_session))
        });
        match restored {
            Some((PaneNode::Empty, _, _)) => false,
            Some((root, focused, sel)) => {
                self.root = root;
                self.focused_pane = focused;
                self.sel_session = sel;
                if self.root.pane(self.focused_pane).is_none() {
                    self.focused_pane = self.root.first_pane().id;
                    self.sel_session = self.focused_session();
                }
                true
            }
            None => false,
        }
    }

    fn add_workspace_card(&mut self, el: &ActiveEventLoop) {
        self.rename = None;
        self.park_active_workspace();
        self.workspace_cards.push(WorkspaceCard {
            kind: AgentKind::Terminal,
            title: "Terminal".into(),
            project: "~".into(),
            branch: "main".into(),
            custom_title: None,
            color: None,
        });
        self.workspaces.push(WorkspaceState::default());
        self.workspace_selected = self.workspace_cards.len() - 1;
        // A new workspace starts with a fresh terminal, never inheriting the
        // previous workspace's tabs.
        self.root = PaneNode::Empty;
        self.new_tab(el);
        let layout = self.layout();
        let (_, _, _, max) = self.workspace_list_metrics(&layout);
        self.workspace_scroll = max;
        self.workspace_scrollbar_visible_until = Some(Instant::now() + SCROLLBAR_HIDE_DELAY);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn select_workspace(&mut self, idx: usize, el: &ActiveEventLoop) {
        self.rename = None;
        if idx == self.workspace_selected || idx >= self.workspaces.len() {
            return;
        }
        self.park_active_workspace();
        self.workspace_selected = idx;
        if !self.restore_workspace(idx) {
            self.root = PaneNode::Empty;
            self.new_tab(el);
        }
        self.selection = None;
        self.press_cell = None;
        self.scrollbar = None;
        self.scrollbar_hover = false;
        self.scroll_drag = None;
        self.ime_area = None;
        self.sel_session = self.focused_session();
        self.sync_title();
        self.sync_grid(el);
        if self.right_selected <= 1 {
            self.sync_files_to_cwd();
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn close_workspace(&mut self, idx: usize, el: &ActiveEventLoop) {
        self.rename = None;
        if idx >= self.workspaces.len() {
            return;
        }
        let was_active = idx == self.workspace_selected;
        if was_active {
            // Dropping the live tree terminates that workspace's shells.
            self.root = PaneNode::Empty;
        }
        self.workspace_cards.remove(idx);
        self.workspaces.remove(idx);
        if self.workspace_cards.is_empty() {
            self.workspace_cards.push(WorkspaceCard {
                kind: AgentKind::Terminal,
                title: "Terminal".into(),
                project: "~".into(),
                branch: "main".into(),
                custom_title: None,
                color: None,
            });
            self.workspaces.push(WorkspaceState::default());
            self.workspace_selected = 0;
            self.root = PaneNode::Empty;
            self.new_tab(el);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        if was_active {
            let next = idx.min(self.workspaces.len() - 1);
            self.workspace_selected = next;
            if !self.restore_workspace(next) {
                self.root = PaneNode::Empty;
                self.new_tab(el);
            }
            self.selection = None;
            self.press_cell = None;
            self.sel_session = self.focused_session();
            self.sync_title();
            self.sync_grid(el);
        } else if self.workspace_selected > idx {
            self.workspace_selected -= 1;
        }
        self.workspace_close_hover = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Session ids and shell pids for every tab in every workspace.
    fn all_session_pids(&self) -> Vec<(u64, u32)> {
        fn walk(node: &PaneNode, out: &mut Vec<(u64, u32)>) {
            match node {
                PaneNode::Leaf(pane) => {
                    for tab in &pane.tabs {
                        if let Some(pid) = tab.session.pid() {
                            out.push((tab.id, pid));
                        }
                    }
                }
                PaneNode::Split { first, second, .. } => {
                    walk(first, out);
                    walk(second, out);
                }
                PaneNode::Empty => {}
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        for ws in &self.workspaces {
            if let Some(root) = &ws.root {
                walk(root, &mut out);
            }
        }
        out
    }

    /// Match descendant processes of each shell against known coding agents.
    fn scan_agents(&mut self) {
        if self.agent_scan_inflight {
            return;
        }
        let sessions = self.all_session_pids();
        if sessions.is_empty() {
            if !self.agents.is_empty() {
                self.agents.clear();
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return;
        }
        // `ps` runs on a worker thread: running it on the UI thread stalls
        // scrolling every poll.
        self.agent_scan_inflight = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let found = detect_agents(&sessions);
            let _ = proxy.send_event(Msg::Agents(found));
        });
    }

    fn workspace_active_session(&self, idx: usize) -> Option<u64> {
        if idx == self.workspace_selected {
            return self.focused_tab().map(|t| t.id);
        }
        let ws = self.workspaces.get(idx)?;
        let root = ws.root.as_ref()?;
        let pane = root
            .pane(ws.focused_pane)
            .unwrap_or_else(|| root.first_pane());
        pane.active_tab().map(|t| t.id)
    }

    fn workspace_active_agent(&self, idx: usize) -> Option<AgentIcon> {
        let session = self.workspace_active_session(idx)?;
        self.agents.get(&session).copied()
    }

    /// Display title of a workspace's active tab (OSC title when the
    /// application set one, otherwise its cwd leaf).
    fn workspace_active_tab_title(&self, idx: usize) -> Option<String> {
        let tab = if idx == self.workspace_selected {
            self.focused_tab()?
        } else {
            let ws = self.workspaces.get(idx)?;
            let root = ws.root.as_ref()?;
            let pane = root
                .pane(ws.focused_pane)
                .unwrap_or_else(|| root.first_pane());
            pane.active_tab()?
        };
        Some(tab_display_title(tab))
    }

    /// Working directory of a workspace's active shell. `idx` may refer to a
    /// suspended workspace, whose tree is stored in `workspaces`.
    fn workspace_cwd_at(&self, idx: usize) -> Option<PathBuf> {
        let tab = if idx == self.workspace_selected {
            self.focused_tab()?
        } else {
            let ws = self.workspaces.get(idx)?;
            let root = ws.root.as_ref()?;
            let pane = root
                .pane(ws.focused_pane)
                .unwrap_or_else(|| root.first_pane());
            pane.active_tab()?
        };
        tab.session
            .terminal
            .pwd()
            .and_then(|raw| parse_pwd_uri(&raw))
    }

    fn tab_mut_anywhere(&mut self, id: u64) -> Option<&mut PaneTab> {
        if let Some(tab) = self.root.tab_mut(id) {
            return Some(tab);
        }
        for ws in &mut self.workspaces {
            if let Some(root) = ws.root.as_mut() {
                if let Some(tab) = root.tab_mut(id) {
                    return Some(tab);
                }
            }
        }
        None
    }

    fn sync_files_to_cwd(&mut self) {
        let cwd = self
            .focused_tab()
            .and_then(|tab| tab.session.pid())
            .and_then(shell_cwd);
        if let Some(cwd) = cwd {
            if cwd != self.files_panel.dir {
                let (entries, error) = read_dir_entries(&cwd);
                self.files_panel = FilesPanel {
                    dir: cwd,
                    entries,
                    scroll: 0.0,
                    hover: None,
                    error,
                };
            }
        }
    }

    fn files_go_up(&mut self) {
        let Some(parent) = self.files_panel.dir.parent().map(Path::to_path_buf) else {
            return;
        };
        let (entries, error) = read_dir_entries(&parent);
        self.files_panel = FilesPanel {
            dir: parent,
            entries,
            scroll: 0.0,
            hover: None,
            error,
        };
    }

    /// Content-sized rects for the three grouping pills; they keep their own
    /// width when the right panel is resized (like the top tab bar).
    fn vault_mode_pills(
        &mut self,
        layout: &Layout,
    ) -> Vec<(VaultMode, Icon, &'static str, [f32; 4])> {
        let s = layout.s;
        let inner_x = layout.center_x + layout.center_w + RIGHT_PAD * s;
        let seg_y = layout.breadcrumb_h + 8.0 * s;
        let seg_h = 24.0 * s;
        let label_px = (12.0 * s).round();
        let modes = [
            (VaultMode::Recent, Icon::Clock, "最近"),
            (VaultMode::Folder, Icon::FolderClosed, "文件夹"),
            (VaultMode::Agent, Icon::Users, "代理"),
        ];
        let mut x = inner_x;
        let mut out = Vec::with_capacity(3);
        for (mode, icon, label) in modes {
            let tw = self.font.text_width(label, label_px);
            let w = 26.0 * s + tw + 10.0 * s;
            out.push((mode, icon, label, [x, seg_y, w, seg_h]));
            x += w + 4.0 * s;
        }
        out
    }

    /// Search field gets a trailing ellipsis button, so it is slightly
    /// narrower than the panel.
    fn vault_search_rects(&self, layout: &Layout) -> ([f32; 4], [f32; 4]) {
        let s = layout.s;
        let inner_x = layout.center_x + layout.center_w + RIGHT_PAD * s;
        let inner_w = (layout.right_w - 2.0 * RIGHT_PAD * s).max(1.0);
        let search_y = layout.breadcrumb_h + 8.0 * s + 24.0 * s + 6.0 * s;
        let search_h = 26.0 * s;
        let button_w = 26.0 * s;
        // Nudge the ellipsis 4pt past the panel's inner edge so it sits closer
        // to the right side; the search field widens to match.
        let button_x = inner_x + inner_w + 4.0 * s - button_w;
        let search_w = (button_x - 4.0 * s - inner_x).max(40.0);
        (
            [inner_x, search_y, search_w, search_h],
            [button_x, search_y, button_w, search_h],
        )
    }

    fn vault_items(&self) -> Vec<VaultItem> {
        let panel = &self.vault_panel;
        let query = panel.query.trim().to_lowercase();
        let mut groups: Vec<(String, String, VaultGroupIcon, Vec<usize>)> = Vec::new();
        for (i, row) in panel.rows.iter().enumerate() {
            if !query.is_empty() {
                let title = row.title.to_lowercase();
                let folder = row.folder.to_lowercase();
                if !title.contains(&query) && !folder.contains(&query) {
                    continue;
                }
            }
            let (key, label, icon) = match panel.mode {
                VaultMode::Recent => {
                    let (key, label) = vault_date_bucket(row.modified);
                    (key, label, VaultGroupIcon::Date)
                }
                VaultMode::Folder => (
                    row.project.clone(),
                    row.folder.clone(),
                    VaultGroupIcon::Folder,
                ),
                VaultMode::Agent => {
                    let (key, label) = vault_agent_group(&row.kind);
                    let icon = agent_from_kind(&row.kind);
                    (key, label, VaultGroupIcon::Agent(icon))
                }
            };
            if let Some(group) = groups.iter_mut().find(|g| g.0 == key) {
                group.3.push(i);
            } else {
                groups.push((key, label, icon, vec![i]));
            }
        }
        if panel.mode == VaultMode::Agent {
            groups.sort_by_key(|g| vault_agent_rank(&g.0));
        }
        let mut items = Vec::new();
        for (key, label, icon, rows) in groups {
            let collapsed = panel.collapsed.contains(&key);
            items.push(VaultItem::Group {
                key: key.clone(),
                label,
                count: rows.len(),
                collapsed,
                icon,
            });
            if collapsed {
                continue;
            }
            let shown = panel
                .visible
                .get(&key)
                .copied()
                .unwrap_or(5)
                .min(rows.len());
            for row in rows.iter().take(shown) {
                items.push(VaultItem::Row { row: *row });
            }
            if shown < rows.len() {
                items.push(VaultItem::More { key });
            }
        }
        items
    }

    fn load_vault(&mut self) {
        self.vault_panel.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let rows = scan_vault();
            let _ = proxy.send_event(Msg::VaultResults(rows));
        });
    }

    fn start_find(&mut self) {
        self.find_panel.generation = self.find_panel.generation.wrapping_add(1);
        let generation = self.find_panel.generation;
        let mut query = self.find_panel.query.trim().to_string();
        query.push_str(self.find_panel.preedit.trim());
        if query.is_empty() {
            self.find_panel.results.clear();
            self.find_panel.scroll = 0.0;
            return;
        }
        let root = self.files_panel.dir.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(180));
            let results = scan_find(&root, &query);
            let _ = proxy.send_event(Msg::FindResults(generation, results));
        });
    }

    fn activate_entry(&mut self, entry: FileEntry) {
        if entry.is_dir {
            let (entries, error) = read_dir_entries(&entry.path);
            self.files_panel = FilesPanel {
                dir: entry.path,
                entries,
                scroll: 0.0,
                hover: None,
                error,
            };
            self.right_selected = 0;
        } else if let Ok(mut cb) = arboard::Clipboard::new() {
            let path = entry.path.display().to_string();
            let _ = cb.set_text(&path);
            self.hud_text(format!("已复制路径: {}", entry.name), 1800);
        }
    }

    fn on_vault_click(&mut self, layout: &Layout, mx: f32, my: f32) {
        let s = layout.s;
        let right_x = layout.center_x + layout.center_w;
        let seg_y = layout.breadcrumb_h + 8.0 * s;
        let seg_h = 24.0 * s;
        if my >= seg_y && my <= seg_y + seg_h {
            for (mode, _, _, pill) in self.vault_mode_pills(layout) {
                if mx >= pill[0] && mx <= pill[0] + pill[2] {
                    if self.vault_panel.mode != mode {
                        self.vault_panel.mode = mode;
                        self.vault_panel.scroll = 0.0;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    return;
                }
            }
            return;
        }
        let (search, button) = self.vault_search_rects(layout);
        // Ellipsis button opens the native session-view menu on release.
        if mx >= button[0]
            && mx <= button[0] + button[2]
            && my >= button[1]
            && my <= button[1] + button[3]
        {
            self.vault_menu_pending = true;
            return;
        }
        if mx >= search[0]
            && mx <= search[0] + search[2]
            && my >= search[1]
            && my <= search[1] + search[3]
        {
            if !self.vault_panel.query.is_empty() && mx >= search[0] + search[2] - 28.0 * s {
                self.vault_panel.query.clear();
                self.vault_panel.scroll = 0.0;
            } else {
                self.vault_panel.focused = true;
                self.cursor_on = true;
                self.blink_at = Instant::now() + Duration::from_millis(530);
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        let top = right_list_top(2, s, layout.breadcrumb_h);
        if my < top {
            self.vault_panel.focused = false;
            return;
        }
        if let Some(g) = self.vault_panel.scrollbar {
            if let Some((grab, on_thumb)) = scrollbar_grab(&g, right_x + layout.right_w, mx, my, s)
            {
                self.vault_panel.scroll_drag = Some(ScrollDrag { grab });
                self.vault_panel.last_scroll = Some(Instant::now());
                if !on_thumb {
                    self.apply_vault_scroll_y(my, grab);
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                return;
            }
        }
        let items = self.vault_items();
        let mut y = top - self.vault_panel.scroll;
        for item in items {
            let h = vault_item_height(&item, s, self.vault_panel.compact);
            if my >= y && my < y + h {
                match item {
                    VaultItem::Group { key, .. } => {
                        if !self.vault_panel.collapsed.remove(&key) {
                            self.vault_panel.collapsed.insert(key);
                        }
                    }
                    VaultItem::More { key } => {
                        let entry = self.vault_panel.visible.entry(key).or_insert(5);
                        *entry += 10;
                    }
                    VaultItem::Row { row } => {
                        if let Some(row) = self.vault_panel.rows.get(row).cloned() {
                            self.open_history(row, Some(y + h * 0.5));
                        }
                    }
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                return;
            }
            y += h;
        }
    }

    fn on_right_panel_click(&mut self, layout: &Layout, mx: f32, my: f32) {
        if self.right_selected == 2 {
            self.on_vault_click(layout, mx, my);
            return;
        }
        let s = layout.s;
        let right_x = layout.center_x + layout.center_w;
        let inner_x = right_x + RIGHT_PAD * s;
        let field_y = layout.breadcrumb_h + 10.0 * s;
        let field_h = RIGHT_FIELD_H * s;
        let top = right_list_top(self.right_selected, s, layout.breadcrumb_h);

        if my < top {
            match self.right_selected {
                0 => {
                    if my >= field_y && my <= field_y + field_h && mx <= inner_x + 30.0 * s {
                        self.files_go_up();
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                }
                1 if my >= field_y && my <= field_y + field_h => {
                    self.find_panel.focused = true;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                _ => {}
            }
            return;
        }

        let row_h = right_row_height(self.right_selected, s);
        let scroll = match self.right_selected {
            0 => self.files_panel.scroll,
            1 => self.find_panel.scroll,
            2 => self.vault_panel.scroll,
            _ => 0.0,
        };
        let index = ((my - top + scroll) / row_h).floor();
        if index < 0.0 {
            return;
        }
        let index = index as usize;

        match self.right_selected {
            0 => {
                if let Some(entry) = self.files_panel.entries.get(index).cloned() {
                    self.activate_entry(entry);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            1 => {
                self.find_panel.focused = true;
                if let Some(entry) = self.find_panel.results.get(index).cloned() {
                    self.activate_entry(entry);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            2 => {
                if let Some(row) = self.vault_panel.rows.get(index).cloned() {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(&row.session);
                    }
                    self.hud_text(format!("已复制 {} 会话 ID", row.kind), 1800);
                }
            }
            _ => {}
        }
    }

    fn on_right_click(&mut self) {
        let layout = self.layout();
        let mx = self.mouse.x as f32;
        let my = self.mouse.y as f32;

        if self.history.take().is_some() {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        if self.rename.is_some() {
            self.commit_rename();
        }
        if let Some(index) = self.workspace_card_at(&layout, mx, my) {
            let color = self.workspace_cards.get(index).and_then(|card| card.color);
            let dark = self.theme.window_bg[0] <= 0.5;
            #[cfg(target_os = "macos")]
            native_menu::show_workspace(self.window.as_deref(), index, color, dark);
            #[cfg(not(target_os = "macos"))]
            self.open_popup(menu::workspace(index, color), [mx, my], false);
            return;
        }

        // The context menu belongs to the terminal content only: panes all
        // live in the center column, so the tab row and the sidebars are
        // excluded here.
        let Some(geom) = layout
            .panes
            .iter()
            .find(|g| mx >= g.x && mx <= g.x + g.w && my >= g.y && my <= g.y + g.h)
            .copied()
        else {
            return;
        };
        if my < geom.y + geom.pad_t {
            return;
        }

        self.focus_pane(geom.id);
        let copy_enabled = self.selection.is_some();
        #[cfg(target_os = "macos")]
        native_menu::show(self.window.as_deref(), copy_enabled);
        #[cfg(not(target_os = "macos"))]
        self.open_popup(
            menu::terminal(copy_enabled),
            [self.mouse.x as f32, self.mouse.y as f32],
            false,
        );
    }

    fn run_menu_action(&mut self, action: MenuAction) {
        match action {
            MenuAction::Copy => self.copy_selection(),
            MenuAction::Paste => self.paste_clipboard(),
            MenuAction::SplitRow => {
                if let Some(pid) = self.focused_pane_id() {
                    self.split_pane(SplitDir::Rows, pid);
                }
            }
            MenuAction::SplitColumn => {
                if let Some(pid) = self.focused_pane_id() {
                    self.split_pane(SplitDir::Columns, pid);
                }
            }
            MenuAction::Autofill => self.autofill_command(),
        }
    }

    fn on_click(&mut self, el: &ActiveEventLoop) {
        let layout = self.layout();
        let mx = self.mouse.x as f32;
        let my = self.mouse.y as f32;
        if self.history.is_some() {
            let (action, inside) = {
                let panel = self.history.as_mut().unwrap();
                (panel.click(mx, my), panel.contains_point(mx, my))
            };
            match action {
                history::Action::Close => {
                    self.history = None;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    // Clicking outside closes the popover and still reaches
                    // the session row underneath, so switching sessions takes
                    // one click; the close button consumes the click.
                    if inside {
                        return;
                    }
                }
                history::Action::None => {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
            }
        }
        if self.popup.is_some() {
            let hit = self.popup.as_ref().and_then(|popup| popup.hit(mx, my));
            if let Some((level, Some(row))) = hit {
                if let Some(command) = self
                    .popup
                    .as_ref()
                    .and_then(|popup| popup.command_at(level, row))
                {
                    self.popup = None;
                    self.run_menu_command(el, command);
                } else if self
                    .popup
                    .as_mut()
                    .is_some_and(|popup| popup.open_submenu(level, row))
                {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                return;
            }
            if self
                .popup
                .as_ref()
                .is_some_and(|popup| popup.contains(mx, my))
            {
                return;
            }
            self.popup = None;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        // A click outside the rename field commits it and then acts normally.
        if let Some(field) = self.rename.as_ref().map(|rename| rename.field) {
            if rect_contains(field, mx, my) {
                return;
            }
            self.commit_rename();
        }
        self.find_panel.focused = false;
        self.vault_panel.focused = false;

        if self.try_begin_scrollbar_drag(&layout, mx, my) {
            return;
        }
        if self.try_begin_workspace_scrollbar_drag(&layout, mx, my) {
            return;
        }
        if let Some(side) = self.divider_at(&layout, mx, my) {
            let start_width = match side {
                Side::Left => self.left_width.unwrap_or(LEFT_W),
                Side::Right => self.right_width.unwrap_or(RIGHT_W),
            };
            self.sidebar_drag = Some(SidebarDrag {
                side,
                start_x: mx,
                start_width,
            });
            self.divider_hover = Some(side);
            if let Some(w) = &self.window {
                w.set_cursor(CursorIcon::EwResize);
                w.focus_window();
                w.request_redraw();
            }
            return;
        }
        if let Some(d) = self.pane_divider_at(&layout, mx, my) {
            self.pane_drag = Some(PaneDrag {
                key: d.key,
                dir: d.dir,
                area: d.area,
                gap: PANE_GAP * layout.s,
            });
            if let Some(w) = &self.window {
                w.set_cursor(match d.dir {
                    SplitDir::Columns => CursorIcon::EwResize,
                    SplitDir::Rows => CursorIcon::NsResize,
                });
                w.focus_window();
                w.request_redraw();
            }
            return;
        }

        if my < layout.title_h {
            #[cfg(target_os = "macos")]
            {
                if let Some(w) = &self.window {
                    let _ = w.drag_window();
                }
            }
            return;
        }
        // ---- global breadcrumb row ------------------------------------
        if my < layout.breadcrumb_h {
            // Native traffic lights own the very left of the header.
            if mx < self.traffic_offset(layout.s) {
                return;
            }
            for (icon, r) in self.header_left_icons(&layout) {
                if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                    match icon {
                        Icon::PanelLeft => self.sidebar_collapsed = !self.sidebar_collapsed,
                        Icon::PanelRight => self.right_collapsed = !self.right_collapsed,
                        Icon::Plus => self.add_workspace_card(el),
                        _ => {}
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
            }
            if layout.right_w > 0.0 {
                for (_, _, r, _, id) in self.header_right_items(&layout).iter() {
                    let id = *id;
                    if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                        self.right_selected = id;
                        self.right_tab_drag = Some(RightTabDrag {
                            id,
                            press_x: mx,
                            pointer_x: mx,
                            origin_x: r[0],
                        });
                        if id == 0 || id == 1 {
                            self.sync_files_to_cwd();
                        }
                        if id == 2 {
                            self.load_vault();
                        }
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                        return;
                    }
                }
                let r = self.header_right_x(&layout);
                if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                    self.right_collapsed = true;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
            }
            #[cfg(target_os = "macos")]
            {
                if let Some(w) = &self.window {
                    let _ = w.drag_window();
                }
            }
            return;
        }

        if layout.left_w > 0.0 && mx < layout.left_w {
            let card_h = WORKSPACE_CARD_H * layout.s;
            let gap = 8.0 * layout.s;
            let margin = 8.0 * layout.s;
            let card_w = layout.left_w - margin * 2.0;
            if mx >= margin && mx <= layout.left_w - margin && my >= layout.breadcrumb_h {
                let top = layout.breadcrumb_h + 8.0 * layout.s;
                let slot = card_h + gap;
                let scroll = self.workspace_scroll_offset(&layout);
                let idx = ((my - top + scroll) / slot).floor() as i64;
                let y0 = top + idx as f32 * slot - scroll;
                if idx >= 0 && my <= y0 + card_h && (idx as usize) < self.workspace_cards.len() {
                    self.workspace_last_click = None;
                    let idx = idx as usize;
                    let close = workspace_close_rect(margin, card_w, y0, layout.s);
                    if mx >= close[0]
                        && mx <= close[0] + close[2]
                        && my >= close[1]
                        && my <= close[1] + close[3]
                    {
                        self.close_workspace(idx, el);
                    } else {
                        self.select_workspace(idx, el);
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                } else {
                    // Double-clicking empty space creates a new card.
                    let now = Instant::now();
                    let double = matches!(
                        self.workspace_last_click,
                        Some((t, lx, ly))
                            if now.duration_since(t) < Duration::from_millis(400)
                                && (mx - lx).abs() < 6.0 * layout.s
                                && (my - ly).abs() < 6.0 * layout.s
                    );
                    if double {
                        self.workspace_last_click = None;
                        self.add_workspace_card(el);
                    } else {
                        self.workspace_last_click = Some((now, mx, my));
                    }
                }
            }
            return;
        }
        if layout.right_w > 0.0 && mx >= layout.center_x + layout.center_w {
            self.on_right_panel_click(&layout, mx, my);
            return;
        }

        // ---- pane tab rows --------------------------------------------
        let tab_row_h = TAB_H * layout.s;
        if let Some(geom) = layout
            .panes
            .iter()
            .find(|g| my >= g.y && my <= g.y + tab_row_h && mx >= g.x && mx <= g.x + g.w)
            .copied()
        {
            self.focus_pane(geom.id);
            for (icon, r) in self.pane_center_icons(&geom, layout.s) {
                if mx >= r[0] && mx <= r[0] + r[2] && my >= r[1] && my <= r[1] + r[3] {
                    match icon {
                        Icon::Terminal => self.new_tab(el),
                        Icon::Columns2 => self.split_pane(SplitDir::Columns, geom.id),
                        Icon::Rows2 => self.split_pane(SplitDir::Rows, geom.id),
                        _ => {}
                    }
                    return;
                }
            }
            let chips_end = pane_chips_end(&geom, layout.s);
            let mut action: Option<(u8, usize)> = None;
            for (i, _, x, w) in self.visible_chips(&geom, layout.s) {
                let x0 = x.max(geom.x);
                let x1 = (x + w).min(chips_end);
                if mx >= x0 && mx <= x1 {
                    let close_cx = x + w - TAB_CLOSE_RIGHT * layout.s;
                    if close_cx >= x0 && close_cx <= x1 && (mx - close_cx).abs() <= 9.0 * layout.s {
                        action = Some((1, i));
                    } else {
                        action = Some((0, i));
                    }
                    break;
                }
            }
            match action {
                Some((1, i)) => self.close_tab(geom.id, i, el),
                Some((0, i)) => self.select_tab(i),
                _ => {
                    // Double-clicking empty strip space opens a tab here.
                    let now = Instant::now();
                    let double = self.last_tab_click.is_some_and(|(t, (x0, y0))| {
                        now.duration_since(t) < Duration::from_millis(400)
                            && (mx - x0).abs() < 20.0
                            && (my - y0).abs() < 20.0
                    });
                    self.last_tab_click = Some((now, (mx, my)));
                    if double {
                        self.last_tab_click = None;
                        self.new_tab(el);
                    }
                }
            }
            return;
        }
        if let Some(geom) = layout
            .panes
            .iter()
            .find(|g| mx >= g.x && mx <= g.x + g.w && my >= g.y && my <= g.y + g.h)
            .copied()
        {
            self.focus_pane(geom.id);
        }
        let layout = self.layout();
        if let Some(cell) = self.cell_at(&layout, mx, my) {
            // Arm a potential drag; the selection is only materialised once the
            // mouse actually moves to a different cell. A simple click must not
            // flash the selection highlight.
            self.selection = None;
            self.press_cell = Some(cell);
            self.sel_session = layout.focus_session;
        } else {
            self.selection = None;
            self.press_cell = None;
        }
        if let Some(w) = &self.window {
            w.focus_window();
            w.request_redraw();
        }
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        if self.history.is_some() {
            let dy = match delta {
                MouseScrollDelta::LineDelta(_, y) => y,
                MouseScrollDelta::PixelDelta(p) => p.y as f32 / 10.0,
            };
            if let Some(panel) = self.history.as_mut() {
                panel.wheel(dy);
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        // Menus are short; keep the wheel from leaking to the terminal below.
        if self.popup.is_some() {
            return;
        }
        // Mouse-tracking applications (TUIs) receive wheel events themselves.
        let up = match delta {
            MouseScrollDelta::LineDelta(_, y) => y > 0.0,
            MouseScrollDelta::PixelDelta(p) => p.y > 0.0,
        };
        if self.forward_terminal_wheel(up) {
            return;
        }
        // Hovering the tab strip scrolls it horizontally instead of the
        // terminal.
        let layout = self.layout();
        let s = layout.s;
        let mx = self.mouse.x as f32;
        let my = self.mouse.y as f32;
        if layout.left_w > 0.0 && mx < layout.left_w {
            let (_, _, _, max) = self.workspace_list_metrics(&layout);
            let slot = (WORKSPACE_CARD_H + WORKSPACE_GAP) * s;
            if max > 0.0 {
                let delta_px = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        let d = if x.abs() > y.abs() { x } else { y };
                        d * slot
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        if p.x.abs() > p.y.abs() {
                            p.x as f32
                        } else {
                            p.y as f32
                        }
                    }
                };
                self.workspace_scroll = (self.workspace_scroll - delta_px).clamp(0.0, max);
                self.workspace_scrollbar_visible_until =
                    Some(Instant::now() + SCROLLBAR_HIDE_DELAY);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return;
        }
        if layout.right_w > 0.0 && mx >= layout.center_x + layout.center_w {
            let top = right_list_top(self.right_selected, s, layout.breadcrumb_h);
            let bottom = layout.h - 8.0 * s;
            let max_scroll = if self.right_selected == 2 {
                let items = self.vault_items();
                let total: f32 = items
                    .iter()
                    .map(|it| vault_item_height(it, s, self.vault_panel.compact))
                    .sum();
                (total - (bottom - top)).max(0.0)
            } else {
                let row_h = right_row_height(self.right_selected, s);
                let count = if self.right_selected == 0 {
                    self.files_panel.entries.len()
                } else {
                    self.find_panel.results.len()
                };
                (count as f32 * row_h - (bottom - top)).max(0.0)
            };
            if max_scroll > 0.0 {
                let delta_px = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        let d = if x.abs() > y.abs() { x } else { y };
                        d * 48.0 * s
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        if p.x.abs() > p.y.abs() {
                            p.x as f32
                        } else {
                            p.y as f32
                        }
                    }
                };
                match self.right_selected {
                    0 => {
                        self.files_panel.scroll =
                            (self.files_panel.scroll - delta_px).clamp(0.0, max_scroll);
                    }
                    1 => {
                        self.find_panel.scroll =
                            (self.find_panel.scroll - delta_px).clamp(0.0, max_scroll);
                    }
                    2 => {
                        self.vault_panel.scroll =
                            (self.vault_panel.scroll - delta_px).clamp(0.0, max_scroll);
                        self.vault_panel.last_scroll = Some(Instant::now());
                    }
                    _ => {}
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return;
        }
        if let Some(geom) = layout
            .panes
            .iter()
            .find(|g| my >= g.y && my <= g.y + TAB_H * s && mx >= g.x && mx <= g.x + g.w)
            .copied()
        {
            let widths = self.pane_chip_widths(geom.id, s);
            let chips_end = pane_chips_end(&geom, s);
            let avail = (chips_end - geom.x).max(1.0);
            let total: f32 = widths.iter().map(|(_, _, w)| *w).sum();
            let max_scroll = (total - avail).max(0.0);
            if max_scroll > 0.0 {
                let delta_px = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        let d = if x.abs() > y.abs() { x } else { y };
                        d * 48.0 * s
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        if p.x.abs() > p.y.abs() {
                            p.x as f32
                        } else {
                            p.y as f32
                        }
                    }
                };
                if let Some(pane) = self.root.pane_mut(geom.id) {
                    pane.scroll = (pane.scroll - delta_px).clamp(0.0, max_scroll);
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return;
        }
        self.scrollbar_visible_until = Some(Instant::now() + SCROLLBAR_HIDE_DELAY);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
        let cell_h = self.layout().cell_h;
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => y,
            MouseScrollDelta::PixelDelta(p) => (p.y as f32) / cell_h,
        };
        let step = (lines * 2.0).round() as i32;
        if step == 0 {
            return;
        }
        self.selection = None;
        if let Some(tab) = self.focused_tab_mut() {
            tab.session.scroll_lines(step);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }
}

struct Layout {
    h: f32,
    s: f32,
    title_h: f32,
    breadcrumb_h: f32,
    left_w: f32,
    right_w: f32,
    center_x: f32,
    center_w: f32,
    pad_l: f32,
    pad_t: f32,
    cell_w: f32,
    cell_h: f32,
    cols: u16,
    rows: u16,
    /// Pane that receives keyboard input and draws cursor/selection.
    focus_id: u64,
    /// Active tab of the focused pane.
    focus_session: u64,
    focus_y: f32,
    focus_right: f32,
    focus_bottom: f32,
    panes: Vec<PaneGeom>,
    dividers: Vec<DividerGeom>,
}

/// Right edge of the chip area, leaving equal padding on both sides of the
/// three pane-action icons.
fn pane_chips_end(geom: &PaneGeom, s: f32) -> f32 {
    let group_w = (ICON_BTN * s) * 3.0 + (ICON_GAP * s) * 2.0;
    geom.x + geom.w - (PANE_ICON_MARGIN * 2.0) * s - group_w
}

#[derive(Clone, Copy)]
struct PaneMetrics {
    s: f32,
    cell_w: f32,
    cell_h: f32,
    /// Height of the pane's own tab row (0 when it uses the global strip).
    header_h: f32,
}

/// Metrics for one pane's cell grid inside `rect` (absolute window pixels).
fn pane_geom(id: u64, rect: [f32; 4], m: PaneMetrics, focused: bool) -> PaneGeom {
    let s = m.s;
    let pad_l = 8.0 * s;
    let pad_r = (SCROLLBAR_W_MAX + 2.0) * s;
    let pad_t = m.header_h + 6.0 * s;
    let pad_b = 6.0 * s;

    // Fit an integer number of cells inside the fixed insets, then stretch
    // the cell pitch so the margins stay exact.
    let avail_w = (rect[2] - pad_l - pad_r).max(1.0);
    let cols = ((avail_w / m.cell_w).floor() as i64).max(4) as u16;
    let cell_w = avail_w / cols as f32;

    let avail_h = (rect[3] - pad_t - pad_b).max(1.0);
    let rows = ((avail_h / m.cell_h).floor() as i64).max(2) as u16;
    let cell_h = avail_h / rows as f32;

    PaneGeom {
        id,
        focused,
        x: rect[0],
        y: rect[1],
        w: rect[2],
        h: rect[3],
        pad_l: rect[0] + pad_l,
        pad_t,
        cell_w,
        cell_h,
        cols,
        rows,
    }
}

fn collect_panes(
    node: &PaneNode,
    rect: [f32; 4],
    m: PaneMetrics,
    focused: u64,
    panes: &mut Vec<PaneGeom>,
    dividers: &mut Vec<DividerGeom>,
) {
    match node {
        PaneNode::Leaf(p) => panes.push(pane_geom(p.id, rect, m, p.id == focused)),
        PaneNode::Split {
            key,
            dir,
            ratio,
            first,
            second,
        } => {
            let s = m.s;
            let gap = (PANE_GAP * s).max(1.0);
            let (a, b, divider) = match dir {
                SplitDir::Columns => {
                    let avail = (rect[2] - gap).max(1.0);
                    let min = (260.0 * s).min(avail * 0.5);
                    let w1 = (avail * ratio).clamp(min, avail - min);
                    (
                        [rect[0], rect[1], w1, rect[3]],
                        [rect[0] + w1 + gap, rect[1], avail - w1, rect[3]],
                        [rect[0] + w1, rect[1], gap, rect[3]],
                    )
                }
                SplitDir::Rows => {
                    let avail = (rect[3] - gap).max(1.0);
                    let min = (120.0 * s).min(avail * 0.5);
                    let h1 = (avail * ratio).clamp(min, avail - min);
                    (
                        [rect[0], rect[1], rect[2], h1],
                        [rect[0], rect[1] + h1 + gap, rect[2], avail - h1],
                        [rect[0], rect[1] + h1, rect[2], gap],
                    )
                }
            };
            dividers.push(DividerGeom {
                key: *key,
                dir: *dir,
                rect: divider,
                area: rect,
            });
            collect_panes(first, a, m, focused, panes, dividers);
            collect_panes(second, b, m, focused, panes, dividers);
        }
        PaneNode::Empty => {}
    }
}

/// Horizontal span of selected cells in `row`, or None when the row is not
/// selected at all.
fn selection_run(
    row: u16,
    (sr, sc): (u16, u16),
    (er, ec): (u16, u16),
    cols: u16,
) -> Option<(u16, u16)> {
    if cols == 0 || row < sr || row > er {
        return None;
    }
    let last = cols - 1;
    let (a, b) = if sr == er {
        (sc, ec)
    } else if row == sr {
        (sc, last)
    } else if row == er {
        (0, ec)
    } else {
        (0, last)
    };
    let a = a.min(last);
    let b = b.min(last);
    (a <= b).then_some((a, b))
}

fn cell_is_wide(snap: &Snapshot, row: u16, col: u16) -> bool {
    snap.cells
        .get(row as usize * snap.cols as usize + col as usize)
        .and_then(|c| c.text.chars().next())
        .is_some_and(is_wide_char)
}

fn cell_is_wide_tail(snap: &Snapshot, row: u16, col: u16) -> bool {
    snap.cells
        .get(row as usize * snap.cols as usize + col as usize)
        .is_some_and(|c| c.text.is_empty())
        && col > 0
        && cell_is_wide(snap, row, col - 1)
}

fn cell_in_selection(row: u16, col: u16, (sr, sc): (u16, u16), (er, ec): (u16, u16)) -> bool {
    if row < sr || row > er {
        return false;
    }
    if sr == er {
        col >= sc && col <= ec
    } else if row == sr {
        col >= sc
    } else if row == er {
        col <= ec
    } else {
        true
    }
}

fn resolve_color(theme: &Theme, c: CellColor, default: [f32; 4]) -> [f32; 4] {
    match c {
        CellColor::Default => default,
        CellColor::Palette(i) => theme.indexed(i),
        CellColor::Rgb(r, g, b) => [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0],
    }
}

/// Clip a glyph quad horizontally, adjusting its atlas UVs so partially
/// visible tabs render cleanly at the strip edges.
fn clip_text_x(inst: &mut TextInstance, x0: f32, x1: f32) -> bool {
    let [x, y, w, h] = inst.rect;
    if w <= 0.0 || x >= x1 || x + w <= x0 {
        return false;
    }
    let cx0 = x.max(x0);
    let cx1 = (x + w).min(x1);
    let f0 = (cx0 - x) / w;
    let f1 = (cx1 - x) / w;
    // `uv` is [u0, v0, u1, v1]; interpolate the horizontal range.
    let uv = inst.uv;
    let du = uv[2] - uv[0];
    inst.uv = [uv[0] + du * f0, uv[1], uv[0] + du * f1, uv[3]];
    inst.rect = [cx0, y, cx1 - cx0, h];
    true
}

fn clip_texts_since(texts: &mut Vec<TextInstance>, start: usize, x0: f32, x1: f32) {
    let mut i = start;
    while i < texts.len() {
        if clip_text_x(&mut texts[i], x0, x1) {
            i += 1;
        } else {
            texts.remove(i);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_text_bold(
    font: &mut FontSet,
    texts: &mut Vec<TextInstance>,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: [f32; 4],
) {
    let mut gx = x;
    for ch in text.chars() {
        let step = font.ui_bold_advance(ch, px);
        if ch == ' ' {
            gx += step;
            continue;
        }
        if let Some(g) = font.ui_bold_glyph(ch, px) {
            if g.w > 0.0 {
                texts.push(TextInstance {
                    rect: [(gx + g.left).round(), (baseline - g.top).round(), g.w, g.h],
                    uv: g.uv,
                    color,
                });
            }
        }
        gx += step;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_text(
    font: &mut FontSet,
    texts: &mut Vec<TextInstance>,
    style: u8,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: [f32; 4],
) {
    let mut gx = x;
    let _ = style;
    for ch in text.chars() {
        let step = font.ui_advance(ch, px);
        if ch == ' ' {
            gx += step;
            continue;
        }
        if let Some(g) = font.ui_glyph(ch, px) {
            if g.w > 0.0 {
                texts.push(TextInstance {
                    rect: [(gx + g.left).round(), (baseline - g.top).round(), g.w, g.h],
                    uv: g.uv,
                    color,
                });
            }
        }
        gx += step;
    }
}

impl ApplicationHandler<Msg> for Lumen {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes()
            .with_title("zsh")
            .with_inner_size(LogicalSize::new(1080.0, 720.0))
            .with_min_inner_size(LogicalSize::new(900.0, 480.0))
            .with_resizable(true);
        // Unified custom header: extend the content under a transparent
        // titlebar while keeping the native traffic lights.
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true);
        }

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("failed to create window: {e}");
                event_loop.exit();
                return;
            }
        };
        window.set_theme(Some(winit::window::Theme::Dark));
        // Required for CJK/IME input: without this winit never receives
        // preedit or commit events from the system input method.
        window.set_ime_allowed(true);
        self.scale = window.scale_factor() as f32;
        self.font.set_scale(self.scale);
        self.renderer = Some(Renderer::new(window.clone()));
        self.window = Some(window.clone());
        window.focus_window();
        #[cfg(target_os = "macos")]
        allow_header_drag(&window);
        self.sync_grid(event_loop);
        self.new_tab(event_loop);
        // Created hidden up front so its glyph atlas receives the same
        // uploads as the main window; Cmd+, only toggles visibility.
        self.ensure_settings_window(event_loop);
        // The session panel is the default tab: fill it on launch.
        self.load_vault();
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let Some(settings) = &self.settings {
            if settings.window.id() == _id {
                self.settings_event(event);
                return;
            }
        }
        match event {
            WindowEvent::CloseRequested => self.request_exit(event_loop),
            WindowEvent::Resized(size) => {
                self.selection = None;
                self.press_cell = None;
                self.scroll_drag = None;
                self.workspace_scroll_drag = None;
                self.sidebar_drag = None;
                self.pane_drag = None;
                self.divider_hover = None;
                self.scrollbar_hover = false;
                let grew =
                    size.width > self.last_window_size.0 || size.height > self.last_window_size.1;
                self.last_window_size = (size.width, size.height);
                if grew {
                    // Entering fullscreen (or enlarging): never let a stale
                    // exit guard keep the icons in the windowed position.
                    self.traffic_exit_until = None;
                } else if self.was_fullscreen {
                    self.traffic_exit_until = Some(Instant::now() + Duration::from_millis(700));
                }
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width.max(1), size.height.max(1));
                }
                self.sync_grid(event_loop);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                self.font.set_scale(self.scale);
                self.sync_grid(event_loop);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
            }
            WindowEvent::Focused(f) => {
                self.focused = f;
                self.popup = None;
                if !f && self.rename.is_some() {
                    self.commit_rename();
                }
                self.press_cell = None;
                self.scroll_drag = None;
                self.workspace_scroll_drag = None;
                self.sidebar_drag = None;
                self.pane_drag = None;
                self.divider_hover = None;
                self.scrollbar_hover = false;
                self.cursor_on = true;
                self.blink_at = Instant::now() + Duration::from_millis(530);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = position;
                let layout = self.layout();
                if self.history.is_some() {
                    let changed = if let Some(panel) = self.history.as_mut() {
                        if panel.scroll_drag.is_some() {
                            panel.drag_scroll(position.y as f32)
                        } else {
                            panel.hover(position.x as f32, position.y as f32)
                        }
                    } else {
                        false
                    };
                    if changed {
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    return;
                }
                if self.popup.is_some() {
                    let changed = self
                        .popup
                        .as_mut()
                        .is_some_and(|popup| popup.hover_at(position.x as f32, position.y as f32));
                    if changed {
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    return;
                }
                if let Some(mut drag) = self.right_tab_drag {
                    drag.pointer_x = position.x as f32;
                    self.right_tab_drag = Some(drag);
                    if (drag.pointer_x - drag.press_x).abs() > 4.0 * layout.s {
                        self.reorder_right_tab(drag.id, drag.pointer_x, &layout);
                    }
                }
                if self.sidebar_drag.is_some() {
                    self.apply_sidebar_drag(&layout, position.x as f32);
                    return;
                }
                if let Some(drag) = self.vault_panel.scroll_drag {
                    self.apply_vault_scroll_y(position.y as f32, drag.grab);
                    return;
                }
                if let Some(drag) = self.workspace_scroll_drag {
                    self.apply_workspace_scrollbar_y(position.y as f32, drag.grab);
                    return;
                }
                if let Some(drag) = self.scroll_drag {
                    self.scrollbar_hover = true;
                    self.apply_scrollbar_y(position.y as f32, drag.grab);
                    return;
                }
                if self.pane_drag.is_some() {
                    self.apply_pane_drag(&layout, position.x as f32, position.y as f32);
                    return;
                }
                let mouse_modes = self.terminal_mouse_modes();
                let moved = self.terminal_mouse_pos.is_none_or(|(x, y)| {
                    (x - position.x).abs() > 0.5 || (y - position.y).abs() > 0.5
                });
                self.terminal_mouse_pos = Some((position.x, position.y));
                if moved
                    && mouse_modes.tracking
                    && (mouse_modes.any_motion
                        || (mouse_modes.button_motion && self.terminal_mouse_button.is_some()))
                {
                    let btn = self.terminal_mouse_button.unwrap_or(3);
                    if self.forward_terminal_mouse(btn, true, true) {
                        return;
                    }
                }
                self.update_divider_hover(&layout, position.x as f32, position.y as f32);
                let sb_hover =
                    self.scrollbar_contains(&layout, position.x as f32, position.y as f32);
                if sb_hover != self.scrollbar_hover {
                    self.scrollbar_hover = sb_hover;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                if let Some(start) = self.press_cell {
                    if let Some(cell) = self.cell_at(&layout, position.x as f32, position.y as f32)
                    {
                        let mut changed = false;
                        match &mut self.selection {
                            Some(sel) => {
                                if sel.end != cell {
                                    sel.end = cell;
                                    changed = true;
                                }
                            }
                            None => {
                                if cell != start {
                                    self.selection = Some(Selection { start, end: cell });
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    }
                }
                self.hover_hit(layout);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if self.forward_terminal_mouse(0, true, false) {
                    self.terminal_mouse_button = Some(0);
                    return;
                }
                self.on_click(event_loop);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Middle,
                ..
            } => {
                if self.forward_terminal_mouse(1, true, false) {
                    self.terminal_mouse_button = Some(1);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                if let Some(popup) = self.popup.take() {
                    let inside = popup.contains(self.mouse.x as f32, self.mouse.y as f32);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    if !inside {
                        // Same as winc: a right-click outside closes the old
                        // menu and opens a new one at the pointer.
                        self.on_right_click();
                    }
                    return;
                }
                if self.forward_terminal_mouse(2, true, false) {
                    self.terminal_mouse_button = Some(2);
                    return;
                }
                self.on_right_click();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if self.vault_menu_pending {
                    self.vault_menu_pending = false;
                    let layout = self.layout();
                    let s = layout.s;
                    let (_, button) = self.vault_search_rects(&layout);
                    #[cfg(target_os = "macos")]
                    {
                        // Logical points, top-left origin.
                        let x = ((button[0] + button[2]) / s) as f64;
                        let y = ((button[1] + button[3]) / s + 4.0) as f64;
                        native_menu::show_view_menu(
                            self.window.as_deref(),
                            self.vault_panel.compact,
                            x,
                            y,
                        );
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        self.open_popup(
                            menu::view(self.vault_panel.compact),
                            [button[0] + button[2], button[1] + button[3] + 4.0 * s],
                            true,
                        );
                    }
                    return;
                }
                self.right_tab_drag = None;
                if let Some(btn) = self.terminal_mouse_button.take() {
                    self.press_cell = None;
                    self.forward_terminal_mouse(btn, false, false);
                    return;
                }
                if self.pane_drag.take().is_some() {
                    if let Some(w) = &self.window {
                        w.set_cursor(CursorIcon::Default);
                        w.request_redraw();
                    }
                    return;
                }
                if self.sidebar_drag.take().is_some() {
                    if let Some(w) = &self.window {
                        w.set_cursor(CursorIcon::Default);
                        w.request_redraw();
                    }
                    return;
                }
                if self.scroll_drag.take().is_some() {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                if self.workspace_scroll_drag.take().is_some() {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                if self.vault_panel.scroll_drag.take().is_some() {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                let pressed = self.press_cell.take();
                if self.selection.is_none() {
                    if let Some(cell) = pressed {
                        self.try_click_move(cell);
                    }
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.on_wheel(delta);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && !self.handle_popup_key(event_loop, &event)
                {
                    self.handle_key(event_loop, &event);
                }
            }
            WindowEvent::Ime(ime) => match ime {
                Ime::Commit(text) => {
                    if !text.is_empty() {
                        if self.rename.is_some() {
                            self.rename_insert(&text);
                            if let Some(rename) = &mut self.rename {
                                rename.preedit.clear();
                            }
                            self.cursor_on = true;
                            self.blink_at = Instant::now() + Duration::from_millis(530);
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        } else if self.find_panel.focused {
                            self.find_panel.query.push_str(&text);
                            self.find_panel.preedit.clear();
                            self.start_find();
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        } else if self.vault_panel.focused {
                            self.vault_panel.query.push_str(&text);
                            self.vault_panel.preedit.clear();
                            self.vault_panel.scroll = 0.0;
                            self.cursor_on = true;
                            self.blink_at = Instant::now() + Duration::from_millis(530);
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        } else {
                            self.preedit.clear();
                            self.wake_cursor();
                            self.selection = None;
                            self.reset_scroll();
                            if let Some(tab) = self.focused_tab_mut() {
                                tab.session.write(text.as_bytes());
                            }
                        }
                    }
                }
                Ime::Preedit(text, _) => {
                    if self.rename.is_some() {
                        if let Some(rename) = &mut self.rename {
                            if rename.preedit != text {
                                rename.preedit = text;
                                self.cursor_on = true;
                                self.blink_at = Instant::now() + Duration::from_millis(530);
                                if let Some(w) = &self.window {
                                    w.request_redraw();
                                }
                            }
                        }
                    } else if self.vault_panel.focused {
                        if self.vault_panel.preedit != text {
                            self.vault_panel.preedit = text;
                            self.cursor_on = true;
                            self.blink_at = Instant::now() + Duration::from_millis(530);
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    } else if self.find_panel.focused {
                        if self.find_panel.preedit != text {
                            self.find_panel.preedit = text;
                            self.start_find();
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                    } else if self.preedit != text {
                        self.preedit = text;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                }
                Ime::Disabled
                    if !self.preedit.is_empty()
                        || !self.find_panel.preedit.is_empty()
                        || self.rename.as_ref().is_some_and(|r| !r.preedit.is_empty()) =>
                {
                    self.preedit.clear();
                    self.find_panel.preedit.clear();
                    if let Some(rename) = &mut self.rename {
                        rename.preedit.clear();
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                _ => {}
            },
            WindowEvent::RedrawRequested => {
                self.draw();
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Msg) {
        match event {
            Msg::Data(id, bytes) => {
                if let Some(tab) = self.tab_mut_anywhere(id) {
                    tab.session.process(&bytes);
                }
                // Shell line editors may redraw a wrapped command using
                // several short PTY writes. Debounce on the last write so the
                // intermediate cursor positions are not shown as flicker.
                // Click-to-move redraws once per arrow key, so it waits for a
                // longer quiet period (capped so output is never stalled).
                let now = Instant::now();
                let quiet = if self.click_move_until.is_some_and(|t| t > now) {
                    Duration::from_millis(60)
                } else {
                    Duration::from_millis(8)
                };
                self.pty_redraw_deadline = Some(now + quiet);
                if self.pty_redraw_cap.is_none() {
                    self.pty_redraw_cap = Some(now + Duration::from_millis(250));
                }
            }
            Msg::MenuCommand(command) => self.run_menu_command(event_loop, command),
            Msg::TranscriptLoaded(request, load) => {
                if let Some(panel) = self.history.as_mut() {
                    if panel.request == request {
                        panel.set_load(load);
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                }
            }
            Msg::FindResults(generation, results) => {
                if generation == self.find_panel.generation {
                    self.find_panel.results = results;
                    self.find_panel.scroll = 0.0;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            Msg::VaultResults(rows) => {
                self.vault_panel.rows = rows;
                self.vault_panel.loading = false;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            Msg::Agents(found) => {
                self.agent_scan_inflight = false;
                if found != self.agents {
                    self.agents = found;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            Msg::Exited(id) => {
                // A tab's shell exited: drop that tab, or its pane when it was
                // the last tab in the pane.
                if let Some((pid, empty)) = self.root.remove_tab(id) {
                    if self.sel_session == id {
                        self.selection = None;
                        self.press_cell = None;
                    }
                    if empty {
                        self.remove_pane(pid, event_loop);
                    } else {
                        if self.focused_pane == pid {
                            self.sel_session = self.focused_session();
                            self.sync_title();
                        }
                        self.ensure_active_tab_visible(pid);
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                } else {
                    // The shell belongs to a suspended workspace.
                    for ws in self.workspaces.iter_mut() {
                        let Some(root) = ws.root.as_mut() else {
                            continue;
                        };
                        if let Some((pid, empty)) = root.remove_tab(id) {
                            if empty {
                                let old = std::mem::replace(root, PaneNode::Empty);
                                *root = remove_node(old, pid).unwrap_or(PaneNode::Empty);
                            }
                            if !matches!(root, PaneNode::Empty) {
                                if root.pane(ws.focused_pane).is_none() {
                                    ws.focused_pane = root.first_pane().id;
                                }
                                ws.sel_session = root
                                    .pane(ws.focused_pane)
                                    .and_then(|p| p.active_tab())
                                    .map(|t| t.id)
                                    .unwrap_or(0);
                            }
                            break;
                        }
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if !self.agent_scan_inflight
            && now.duration_since(self.last_agent_scan) >= Duration::from_millis(1500)
        {
            self.last_agent_scan = now;
            self.scan_agents();
        }
        let mut next = now + Duration::from_millis(530);
        // Scrollbars fade out linearly after their 600ms hide delay. While
        // fading we ask for frames every ~16ms so the opacity animates.
        if let Some(last) = self.vault_panel.last_scroll {
            let until = last + SCROLLBAR_HIDE_DELAY;
            let end = until + SCROLLBAR_FADE;
            if now >= end {
                self.vault_panel.last_scroll = None;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            } else if now >= until {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                next = next.min(now + Duration::from_millis(16));
            } else {
                next = next.min(until);
            }
        }
        if let Some(until) = self.scrollbar_visible_until {
            let end = until + SCROLLBAR_FADE;
            if now >= end {
                self.scrollbar_visible_until = None;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            } else if now >= until {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                next = next.min(now + Duration::from_millis(16));
            } else {
                next = next.min(until);
            }
        }
        if let Some(until) = self.workspace_scrollbar_visible_until {
            let end = until + SCROLLBAR_FADE;
            if now >= end {
                self.workspace_scrollbar_visible_until = None;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            } else if now >= until {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                next = next.min(now + Duration::from_millis(16));
            } else {
                next = next.min(until);
            }
        }
        if let Some(deadline) = self.pty_redraw_deadline {
            let due = self
                .pty_redraw_cap
                .map_or(deadline, |cap| deadline.min(cap));
            if now >= due {
                self.pty_redraw_deadline = None;
                self.pty_redraw_cap = None;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            } else {
                next = next.min(due);
            }
        }
        if now >= self.blink_at {
            self.cursor_on = !self.cursor_on;
            self.blink_at = now + Duration::from_millis(530);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        next = next.min(self.blink_at);
        if let Some((_, until)) = &self.hud {
            if *until > now && *until < next {
                next = *until;
            }
        }
        // The first frame after a hidden window is shown can be dropped before
        // the compositor maps it, leaving an empty window until the next input
        // event. Keep producing frames briefly so the first paint cannot be
        // lost, then stop (this never runs once the pump deadline passes).
        if let Some(settings) = self.settings.as_mut() {
            if settings.window.is_visible().unwrap_or(false) && settings.wants_pump() {
                settings.window.request_redraw();
                next = next.min(now + Duration::from_millis(16));
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

fn rect_contains(rect: [f32; 4], x: f32, y: f32) -> bool {
    x >= rect[0] && x <= rect[0] + rect[2] && y >= rect[1] && y <= rect[1] + rect[3]
}

fn char_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

fn workspace_close_rect(margin: f32, card_w: f32, y: f32, s: f32) -> [f32; 4] {
    [margin + card_w - 26.0 * s, y + 9.0 * s, 22.0 * s, 18.0 * s]
}

fn right_list_top(tab: usize, s: f32, breadcrumb_h: f32) -> f32 {
    match tab {
        2 => breadcrumb_h + 75.0 * s,
        _ => breadcrumb_h + 48.0 * s,
    }
}

fn right_row_height(tab: usize, s: f32) -> f32 {
    if tab == 2 {
        VAULT_ROW_H * s
    } else {
        RIGHT_ROW_H * s
    }
}

fn vault_item_height(item: &VaultItem, s: f32, compact: bool) -> f32 {
    match item {
        VaultItem::Group { .. } => 36.0 * s,
        VaultItem::Row { .. } => {
            if compact {
                32.0 * s
            } else {
                VAULT_ROW_H * s
            }
        }
        VaultItem::More { .. } => 24.0 * s,
    }
}

fn vault_date_bucket(ts: u64) -> (String, String) {
    use chrono::{Datelike, Local, TimeZone};
    let Some(dt) = Local.timestamp_opt(ts as i64, 0).single() else {
        return (String::new(), "更早".into());
    };
    let date = dt.date_naive();
    let days = (Local::now().date_naive() - date).num_days();
    let label = if days <= 0 {
        "今天".to_string()
    } else if days == 1 {
        "昨天".to_string()
    } else if days < 7 {
        let w = match date.weekday() {
            chrono::Weekday::Mon => "星期一",
            chrono::Weekday::Tue => "星期二",
            chrono::Weekday::Wed => "星期三",
            chrono::Weekday::Thu => "星期四",
            chrono::Weekday::Fri => "星期五",
            chrono::Weekday::Sat => "星期六",
            chrono::Weekday::Sun => "星期日",
        };
        w.to_string()
    } else {
        format!("{}年{}月{}日", date.year(), date.month(), date.day())
    };
    (format!("{:?}", date), label)
}

fn vault_agent_group(kind: &str) -> (String, String) {
    let k = kind.to_lowercase();
    if k.contains("claude") {
        ("claude".into(), "Claude Code".into())
    } else if k.contains("codex") {
        ("codex".into(), "Codex".into())
    } else if k.contains("opencode") {
        ("opencode".into(), "OpenCode".into())
    } else {
        (format!("other:{k}"), kind.to_string())
    }
}

fn vault_agent_rank(key: &str) -> u8 {
    match key {
        "claude" => 0,
        "codex" => 1,
        "opencode" => 2,
        _ => 3,
    }
}

fn relative_time(modified: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let delta = now.saturating_sub(modified);
    if delta < 60 {
        "刚刚".to_string()
    } else if delta < 3600 {
        format!("{}分钟前", delta / 60)
    } else if delta < 86_400 {
        format!("{}小时前", delta / 3600)
    } else {
        format!("{}天前", delta / 86_400)
    }
}

fn clip_text_y(inst: &mut TextInstance, y0: f32, y1: f32) -> bool {
    let [x, y, w, h] = inst.rect;
    if h <= 0.0 || y >= y1 || y + h <= y0 {
        return false;
    }
    let cy0 = y.max(y0);
    let cy1 = (y + h).min(y1);
    let f0 = (cy0 - y) / h;
    let f1 = (cy1 - y) / h;
    let uv = inst.uv;
    let dv = uv[3] - uv[1];
    inst.uv = [uv[0], uv[1] + dv * f0, uv[2], uv[1] + dv * f1];
    inst.rect = [x, cy0, w, cy1 - cy0];
    true
}

fn clip_rects_rect(
    rects: &mut Vec<RectInstance>,
    start: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
) {
    let mut i = start;
    while i < rects.len() {
        let rect = rects[i].rect;
        let [x, y, w, h] = rect;
        if w <= 0.0 || h <= 0.0 || x >= x1 || x + w <= x0 || y >= y1 || y + h <= y0 {
            rects.remove(i);
            continue;
        }
        let cx0 = x.max(x0);
        let cx1 = (x + w).min(x1);
        let cy0 = y.max(y0);
        let cy1 = (y + h).min(y1);
        rects[i].rect = [cx0, cy0, cx1 - cx0, cy1 - cy0];
        i += 1;
    }
}

fn clip_texts_rect(
    texts: &mut Vec<TextInstance>,
    start: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
) {
    let mut i = start;
    while i < texts.len() {
        if clip_text_x(&mut texts[i], x0, x1) && clip_text_y(&mut texts[i], y0, y1) {
            i += 1;
        } else {
            texts.remove(i);
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn read_dir_entries(dir: &Path) -> (Vec<FileEntry>, Option<String>) {
    match std::fs::read_dir(dir) {
        Ok(read) => {
            let mut entries = Vec::new();
            for entry in read.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                entries.push(FileEntry { name, path, is_dir });
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            (entries, None)
        }
        Err(err) => (Vec::new(), Some(err.to_string())),
    }
}

fn shorten_path(path: &Path) -> String {
    let home = home_dir();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn agent_from_kind(kind: &str) -> Option<AgentIcon> {
    let kind = kind.to_lowercase();
    if kind.contains("claude") {
        Some(AgentIcon::Claude)
    } else if kind.contains("codex") {
        Some(AgentIcon::Codex)
    } else if kind.contains("opencode") {
        Some(AgentIcon::OpenCode)
    } else {
        None
    }
}

/// With a transparent full-size title bar AppKit owns drags in the header
/// region and moves the window instead of delivering them. Reporting the whole
/// content view as app-owned titlebar content (`_opaqueRectForWindowMoveWhenInTitlebar`,
/// the same hook Zed uses) lets header drags reach the view; dragging empty
/// header space still moves the window via `drag_window()`.
#[cfg(target_os = "macos")]
fn allow_header_drag(_window: &winit::window::Window) {
    use objc2::ffi::{
        class_addMethod, objc_allocateClassPair, objc_registerClassPair, object_getClass,
        object_setClass,
    };
    use objc2::runtime::{AnyObject, Imp, Sel};
    use objc2::{msg_send, MainThreadMarker};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSRect;
    use std::ffi::c_void;

    extern "C-unwind" fn no_move(_this: *mut c_void, _sel: Sel) -> i8 {
        0
    }

    extern "C-unwind" fn opaque_rect(this: *mut c_void, _sel: Sel) -> NSRect {
        unsafe { msg_send![this as *mut AnyObject, bounds] }
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let windows = app.windows();
    let view = if let Some(window) = app.keyWindow().or_else(|| app.mainWindow()) {
        window.contentView()
    } else if let Some(window) = windows.iter().next() {
        window.contentView()
    } else {
        None
    };
    let Some(view) = view else {
        return;
    };
    unsafe {
        let obj = &*view as *const _ as *const AnyObject;
        let base = object_getClass(obj);
        if base.is_null() {
            return;
        }
        let name = c"LumenContentView";
        let sub = objc_allocateClassPair(base, name.as_ptr(), 0);
        if sub.is_null() {
            return;
        }
        let no_move_imp: Imp =
            std::mem::transmute(no_move as extern "C-unwind" fn(*mut c_void, Sel) -> i8);
        class_addMethod(
            sub,
            objc2::sel!(mouseDownCanMoveWindow),
            no_move_imp,
            c"c@:".as_ptr(),
        );
        let rect_imp: Imp =
            std::mem::transmute(opaque_rect as extern "C-unwind" fn(*mut c_void, Sel) -> NSRect);
        class_addMethod(
            sub,
            objc2::sel!(_opaqueRectForWindowMoveWhenInTitlebar),
            rect_imp,
            c"{CGRect={CGPoint=dd}{CGSize=dd}}@:".as_ptr(),
        );
        objc_registerClassPair(sub);
        object_setClass(obj.cast_mut(), sub);
    }
}

fn detect_agents(sessions: &[(u64, u32)]) -> HashMap<u64, AgentIcon> {
    let mut found = HashMap::new();
    let Ok(output) = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,command="])
        .output()
    else {
        return found;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut children: HashMap<u32, Vec<(u32, String)>> = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let cmd = parts.collect::<Vec<_>>().join(" ");
        children.entry(ppid).or_default().push((pid, cmd));
    }
    for (session, shell) in sessions {
        if let Some(agent) = detect_agent(*shell, &children) {
            found.insert(*session, agent);
        }
    }
    found
}

fn detect_agent(shell: u32, children: &HashMap<u32, Vec<(u32, String)>>) -> Option<AgentIcon> {
    let mut stack = vec![shell];
    let mut visited = 0usize;
    while let Some(pid) = stack.pop() {
        let Some(list) = children.get(&pid) else {
            continue;
        };
        for (child, cmd) in list {
            if let Some(agent) = agent_from_command(cmd) {
                return Some(agent);
            }
            stack.push(*child);
        }
        visited += 1;
        if visited > 256 {
            break;
        }
    }
    None
}

fn agent_from_command(cmd: &str) -> Option<AgentIcon> {
    for token in cmd.split_whitespace() {
        let base = token.rsplit('/').next().unwrap_or(token);
        let base = base.strip_suffix(".exe").unwrap_or(base);
        match base {
            "claude" | "claude-code" | "omc" => return Some(AgentIcon::Claude),
            "codex" | "omx" => return Some(AgentIcon::Codex),
            "opencode" | "opencode-ai" | "omo" => return Some(AgentIcon::OpenCode),
            _ => {}
        }
    }
    None
}

/// Encode a mouse report in the format the application asked for.
fn mouse_sequence(modes: MouseModes, code: u8, press: bool, col: u16, row: u16) -> Vec<u8> {
    let x = col as u32 + 1;
    let y = row as u32 + 1;
    if modes.sgr {
        let end = if press { 'M' } else { 'm' };
        return format!("\x1b[<{};{};{}{}", code, x, y, end).into_bytes();
    }
    if modes.urxvt {
        let code = if press { code } else { 3 };
        return format!("\x1b[{};{};{}M", code, x, y).into_bytes();
    }
    // X10 (optionally with UTF-8 coordinates for mode 1005).
    let code = if press { code } else { 3 };
    let mut out = vec![0x1b, b'[', b'M'];
    let values = [
        (32 + code as u32) as u8,
        (32 + x.min(201)) as u8,
        (32 + y.min(201)) as u8,
    ];
    for v in values {
        if modes.utf8 {
            let mut buf = [0u8; 4];
            let s = char::from(v).encode_utf8(&mut buf);
            out.extend_from_slice(s.as_bytes());
        } else {
            out.push(v);
        }
    }
    out
}

/// Parse the value reported for the terminal pwd: `file://host/path` or a
/// plain path, with optional percent-encoding.
fn parse_pwd_uri(raw: &str) -> Option<PathBuf> {
    let path = if let Some(rest) = raw.strip_prefix("file://") {
        let idx = rest.find('/')?;
        &rest[idx..]
    } else {
        raw
    };
    if path.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(path.len());
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Title shown for a terminal tab: the last component of its current working
/// directory (`home` for `~`), falling back to the shell-reported title.
fn tab_display_title(tab: &PaneTab) -> String {
    // An application-set title (OSC 0/2, e.g. OpenCode) wins; otherwise the
    // tab follows the shell's working directory.
    if let Some(title) = tab.session.terminal.explicit_title() {
        if !title.is_empty() {
            // Trim surrounding whitespace, then drop OpenCode's "OC | "
            // prefix since the provider icon already identifies it.
            let title = title.trim();
            let title = title
                .strip_prefix("OC | ")
                .or_else(|| title.strip_prefix("OC| "))
                .or_else(|| title.strip_prefix("OC|"))
                .unwrap_or(title)
                .trim_start();
            // Some agents prefix the title with a status symbol followed by a
            // space (Claude Code uses "✳ Claude Code"); drop it when the
            // symbol has no glyph in the UI font.
            let title = strip_status_prefix(title);
            return title.to_string();
        }
    }
    tab.session
        .terminal
        .pwd()
        .and_then(|raw| parse_pwd_uri(&raw))
        .map(|p| path_leaf_title(&p))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| tab.title())
}

/// Last path component, with the home directory shown as `home`.
fn strip_status_prefix(title: &str) -> &str {
    let mut s = title.trim_start();
    loop {
        let mut chars = s.chars();
        let Some(first) = chars.next() else {
            break;
        };
        if first.is_alphanumeric() {
            break;
        }
        let rest = &s[first.len_utf8()..];
        if !rest.starts_with(char::is_whitespace) {
            break;
        }
        s = rest.trim_start();
    }
    s
}

fn path_leaf_title(path: &Path) -> String {
    if path == home_dir() {
        return "home".into();
    }
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Card title for a working directory: inside a git project the project root
/// name is kept (so subdirectories still read `lumen`); outside a project the
/// last path component is used, and the home directory reads `home`.
fn workspace_title(path: &Path) -> String {
    if path == home_dir() {
        return "home".into();
    }
    if let Some(root) = git_root(path) {
        return path_leaf_title(&root);
    }
    path_leaf_title(path)
}

/// Repository root (the directory containing `.git`) for `dir`, if any.
fn git_root(dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d.join(".git").exists() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

/// Format a path relative to the home directory (`~`, `~/repos/x`).
fn display_workspace_path(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rest) = path.strip_prefix(&home) {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

/// Current git branch for `dir`, walking up until a `.git` entry is found.
/// Returns `None` outside a repository.
fn git_branch(dir: &Path) -> Option<String> {
    let root = git_root(dir)?;
    let dot = root.join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else {
        let text = std::fs::read_to_string(&dot).ok()?;
        let p = text.trim().strip_prefix("gitdir:")?.trim();
        let p = PathBuf::from(p);
        if p.is_absolute() {
            p
        } else {
            root.join(p)
        }
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(r) = head.strip_prefix("ref: refs/heads/") {
        return Some(r.to_string());
    }
    if let Some(r) = head.strip_prefix("ref: ") {
        return Some(r.rsplit('/').next().unwrap_or(r).to_string());
    }
    Some(head.chars().take(7).collect())
}

fn shell_cwd(pid: u32) -> Option<PathBuf> {
    let output = std::process::Command::new("lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('n') {
            if !rest.is_empty() {
                return Some(PathBuf::from(rest));
            }
        }
    }
    None
}

fn json_string_field(text: &str, key: &str) -> Option<String> {
    let start = text.find(key)? + key.len();
    let mut out = String::new();
    let mut chars = text[start..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'u' => {
                    let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                    if let Ok(v) = u32::from_str_radix(&hex, 16) {
                        if let Some(c) = char::from_u32(v) {
                            out.push(c);
                        }
                    }
                }
                other => out.push(other),
            },
            _ => out.push(ch),
        }
    }
    None
}

fn scan_find(root: &Path, query: &str) -> Vec<FileEntry> {
    let needle = query.to_lowercase();
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 7 || out.len() >= 300 {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            if matches!(name.as_str(), "node_modules" | "target" | "dist" | "build") {
                continue;
            }
            let path = entry.path();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if name.to_lowercase().contains(&needle) {
                out.push(FileEntry {
                    name,
                    path: path.clone(),
                    is_dir,
                });
                if out.len() >= 300 {
                    break;
                }
            }
            if is_dir {
                stack.push((path, depth + 1));
            }
        }
    }
    out.sort_by_key(|entry| entry.name.to_lowercase());
    out
}

fn scan_vault() -> Vec<VaultRow> {
    let home = home_dir();
    let mut files: Vec<(PathBuf, &'static str)> = Vec::new();

    let claude = home.join(".claude/projects");
    if let Ok(projects) = std::fs::read_dir(&claude) {
        for project in projects.flatten() {
            let project_path = project.path();
            if !project_path.is_dir() {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(&project_path) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|e| e == "jsonl") {
                        files.push((path, "Claude"));
                    }
                }
            }
        }
    }

    let codex = home.join(".codex/sessions");
    let mut stack = vec![(codex, 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 5 {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                files.push((path, "Codex"));
            }
        }
    }

    let mut rows: Vec<(u64, VaultRow)> = Vec::new();
    for (path, kind) in files {
        let modified = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let text = std::fs::read_to_string(&path)
            .map(|t| t.chars().take(16_000).collect::<String>())
            .unwrap_or_default();
        let title = if kind == "Codex" {
            codex_session_title(&path)
        } else {
            claude_session_title(&path).or_else(|| {
                json_string_field(&text, "\"summary\":\"")
                    .or_else(|| json_string_field(&text, "\"text\":\""))
                    .or_else(|| json_string_field(&text, "\"content\":\""))
                    .filter(|t| !t.trim().is_empty())
            })
        }
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        });
        let project = json_string_field(&text, "\"cwd\":\"").unwrap_or_else(|| {
            path.parent()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        });
        let session = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let folder = Path::new(&project)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| project.clone());
        let branch = git_branch(Path::new(&project)).unwrap_or_default();
        rows.push((
            modified,
            VaultRow {
                kind: kind.to_string(),
                title,
                project,
                folder,
                branch,
                session,
                modified,
                path: Some(path.clone()),
            },
        ));
    }

    for row in scan_opencode_sessions(&home) {
        rows.push((row.modified, row));
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    rows.into_iter().take(200).map(|(_, row)| row).collect()
}

/// First real user message in a Claude Code transcript, skipping synthetic
/// tags and falling back to the stored summary.
fn claude_session_title(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    use std::io::BufRead;
    let mut summary = None;
    for line in reader.lines().take(400) {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match value.get("type").and_then(|v| v.as_str()) {
            Some("summary") => {
                if summary.is_none() {
                    summary = value
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
            }
            Some("user") => {
                let message = value.get("message");
                let role = message.and_then(|m| m.get("role")).and_then(|v| v.as_str());
                if role != Some("user") {
                    continue;
                }
                let text = match message.and_then(|m| m.get("content")) {
                    Some(serde_json::Value::Array(items)) => items
                        .iter()
                        .filter_map(|c| c.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join(" "),
                    Some(serde_json::Value::String(s)) => s.clone(),
                    _ => continue,
                };
                let text = text.trim();
                if text.is_empty() || text.starts_with('<') {
                    continue;
                }
                let first_line = text.lines().next().unwrap_or(text).trim();
                if !first_line.is_empty() {
                    return Some(first_line.chars().take(80).collect());
                }
            }
            _ => {}
        }
    }
    summary
}

/// First real user message in a Codex rollout file, skipping the synthetic
/// `<environment_context>` prefix block.
fn codex_session_title(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    use std::io::BufRead;
    for line in reader.lines().take(400) {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let Some(payload) = value.get("payload") else {
            continue;
        };
        let role = payload.get("role").and_then(|v| v.as_str());
        let kind = payload.get("type").and_then(|v| v.as_str());
        let is_user = role == Some("user") || kind == Some("user_message") || kind == Some("user");
        if !is_user {
            continue;
        }
        let text = if let Some(content) = payload.get("content").and_then(|v| v.as_array()) {
            content
                .iter()
                .filter_map(|c| c.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            payload
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let text = text.trim();
        if text.is_empty() || text.starts_with('<') {
            continue;
        }
        let first_line = text.lines().next().unwrap_or(text).trim();
        if first_line.is_empty() {
            continue;
        }
        return Some(first_line.chars().take(80).collect());
    }
    None
}

/// OpenCode v2 keeps sessions in a local SQLite database.
fn scan_opencode_sessions(home: &Path) -> Vec<VaultRow> {
    let db = home.join(".local/share/opencode/opencode.db");
    if !db.is_file() {
        return Vec::new();
    }
    let output = match std::process::Command::new("sqlite3")
        .arg("-separator")
        .arg("\u{1f}")
        .arg(&db)
        .arg(
            "select id, ifnull(title,''), ifnull(directory,''), time_updated \
             from session_v2 order by time_updated desc limit 200;",
        )
        .output()
    {
        Ok(out) => out,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let Some(id) = parts.next() else { continue };
        let title = parts.next().unwrap_or("").trim();
        let directory = parts.next().unwrap_or("").trim();
        let updated = parts
            .next()
            .unwrap_or("0")
            .trim()
            .parse::<u64>()
            .unwrap_or(0);
        if id.is_empty() {
            continue;
        }
        if directory.is_empty() {
            continue;
        }
        let project = directory.to_string();
        let folder = Path::new(&project)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| project.clone());
        rows.push(VaultRow {
            kind: "OpenCode".into(),
            title: if title.is_empty() {
                id.to_string()
            } else {
                title.to_string()
            },
            project,
            folder,
            branch: git_branch(Path::new(directory)).unwrap_or_default(),
            session: id.to_string(),
            modified: updated / 1000,
            path: None,
        });
    }
    rows
}

fn zsh_history_commands() -> Vec<String> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let path = std::path::Path::new(&home).join(".zsh_history");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let cmd = if let Some(rest) = line.strip_prefix(": ") {
            rest.split_once(';').map(|(_, c)| c).unwrap_or("")
        } else {
            line
        };
        if !cmd.trim().is_empty() {
            out.push(cmd.to_string());
        }
    }
    out
}

/// Characters that occupy two terminal cells, used while advancing the IME
/// composition preview (the grid itself positions cells directly).
fn is_wide_char(ch: char) -> bool {
    matches!(ch as u32,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD)
}

/// Count the typed cells along the shell input line from `from` to `to` in
/// row-major order. `from` is included when `inclusive_end` is false and
/// excluded otherwise; the reverse applies to `to`. Empty cells (padding,
/// wide-character tails) do not move the shell cursor.
fn count_input_cells(
    snap: &Snapshot,
    from: (u16, u16),
    to: (u16, u16),
    inclusive_end: bool,
) -> u32 {
    if to < from {
        return 0;
    }
    let cols = snap.cols as usize;
    let last_col = snap.cols.saturating_sub(1) as i32;
    let mut count = 0u32;
    let mut row = from.0;
    loop {
        let c0 = if row == from.0 { from.1 as i32 } else { 0 };
        let c1 = if row == to.0 {
            if inclusive_end {
                to.1 as i32
            } else {
                to.1 as i32 - 1
            }
        } else {
            last_col
        };
        let mut col = c0.max(0);
        while col <= c1.min(last_col) {
            let idx = row as usize * cols + col as usize;
            if idx < snap.cells.len() && !snap.cells[idx].text.is_empty() {
                count += 1;
            }
            col += 1;
        }
        if row == to.0 {
            break;
        }
        row += 1;
    }
    count
}

fn main() {
    let event_loop = EventLoop::<Msg>::with_user_event()
        .build()
        .expect("event loop");
    let proxy = event_loop.create_proxy();
    let mut app = Lumen::new(proxy);
    event_loop.run_app(&mut app).expect("run app");
}
