//! Nib theme: VS Code "Dark Modern" / "Light Modern" palettes + global rounded styling.
use gpui_kit::component::{Theme, ThemeColor, ThemeMode};
use gpui_kit::*;

pub const RADIUS: f32 = 8.0;
static MICA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
#[repr(C)]
struct OsVer { size: u32, major: u32, minor: u32, build: u32, platform: u32, csd: [u16; 128] }
#[cfg(windows)]
#[link(name = "ntdll")]
extern "system" { fn RtlGetVersion(v: *mut OsVer) -> i32; }
#[cfg(windows)]
#[link(name = "dwmapi")]
extern "system" { fn DwmSetWindowAttribute(h: isize, attr: u32, v: *const i32, sz: u32) -> i32; }

/// Mica backdrop needs Windows 11 22H2 (build 22621); older systems get an opaque window.
#[cfg(not(windows))]
pub fn detect_mica() -> bool { false }
#[cfg(windows)]
pub fn detect_mica() -> bool {
    let mut v = OsVer { size: std::mem::size_of::<OsVer>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
    let ok = unsafe { RtlGetVersion(&mut v) } == 0 && v.build >= 22621;
    MICA.store(ok, std::sync::atomic::Ordering::Relaxed);
    ok
}
pub fn mica() -> bool { MICA.load(std::sync::atomic::Ordering::Relaxed) }

static DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Syntax colours of the mode last passed to `apply` (readable off the UI thread, e.g. by diff highlighting).
pub fn syntax_palette() -> Palette { if DARK.load(std::sync::atomic::Ordering::Relaxed) { dark() } else { light() } }

/// gpui only follows the OS theme for the DWM dark flag; make Mica + caption glyphs follow the app theme.
#[cfg(not(windows))]
pub fn set_dwm_dark(_w: &Window, _dark: bool) {}
#[cfg(windows)]
pub fn set_dwm_dark(w: &Window, dark: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(h) = HasWindowHandle::window_handle(w) {
        if let RawWindowHandle::Win32(h) = h.as_raw() {
            let v: i32 = dark as i32;
            unsafe { DwmSetWindowAttribute(h.hwnd.get(), 20, &v, 4); }
        }
    }
}
/// Regions are separated by 1 px hairlines, not gaps.
pub const GAP: f32 = 0.0;
pub const CTRL: f32 = 6.0;
static UI: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
/// Segoe UI Variable when installed (Windows 11), else Segoe UI. Linux: Inter / Noto Sans / DejaVu Sans; macOS: the system font.
pub fn ui_font() -> &'static str { UI.get().copied().unwrap_or(UI_FONTS[UI_FONTS.len() - 1]) }
#[cfg(windows)]
const UI_FONTS: &[&str] = &["Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI"];
#[cfg(target_os = "macos")]
const UI_FONTS: &[&str] = &[".AppleSystemUIFont", "Helvetica Neue"];
#[cfg(not(any(windows, target_os = "macos")))]
const UI_FONTS: &[&str] = &["Inter", "Noto Sans", "DejaVu Sans"];
#[cfg(windows)]
const MONO_FONTS: &[&str] = &["Cascadia Code", "Cascadia Mono", "Consolas", "Courier New"];
#[cfg(target_os = "macos")]
const MONO_FONTS: &[&str] = &["SF Mono", "Menlo", "Monaco"];
#[cfg(not(any(windows, target_os = "macos")))]
const MONO_FONTS: &[&str] = &["JetBrains Mono", "DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono"];
#[cfg(windows)]
fn mono_fallback() -> &'static str { "Consolas" }
#[cfg(not(windows))]
fn mono_fallback() -> &'static str { MONO_FONTS[MONO_FONTS.len() - 1] }
static MONO: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Cascadia Code if installed, else Consolas, else the generic monospace name.
pub fn mono_font() -> &'static str { MONO.get().copied().unwrap_or(mono_fallback()) }

fn pick_mono(cx: &App) {
    // fonts never change at runtime: enumerate once, not on every theme switch
    if MONO.get().is_some() && UI.get().is_some() { return; }
    let names = cx.text_system().all_font_names();
    let f = MONO_FONTS.iter().copied().find(|f| names.iter().any(|n| n == f)).unwrap_or(mono_fallback());
    let _ = MONO.set(f);
    let u = UI_FONTS.iter().copied().find(|f| names.iter().any(|n| n == f)).unwrap_or(UI_FONTS[UI_FONTS.len() - 1]);
    let _ = UI.set(u);
}

/// Colours that are not part of gpui-component's ThemeColor (layout + syntax).
#[derive(Clone, Copy)]
pub struct Palette {
    pub chrome: Hsla,      // window background behind the rounded panels (transparent on Mica)
    pub side: Hsla,        // sidebar / status bar fill (translucent on Mica)
    pub panel: Hsla,       // sidebar
    pub editor: Hsla,
    pub tab_bar: Hsla,
    pub tab_active: Hsla,
    pub tab_idle: Hsla,
    pub status: Hsla,
    pub status_fg: Hsla,
    pub fg: Hsla,
    pub fg_dim: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub hover: Hsla,
    pub selection: Hsla,
    // syntax (used from S3)
    pub keyword: Hsla,
    pub control: Hsla,
    pub string: Hsla,
    pub number: Hsla,
    pub comment: Hsla,
    pub function: Hsla,
    pub type_: Hsla,
    pub variable: Hsla,
    pub constant: Hsla,
    pub escape: Hsla,
    pub regex: Hsla,
    pub selector: Hsla,
    pub error: Hsla,
    pub warn: Hsla,
    pub info: Hsla,
}

fn c(hex: u32) -> Hsla { rgb(hex).into() }

pub fn dark() -> Palette {
    Palette {
        chrome: c(0x141414), side: c(0x181818), panel: c(0x181818), editor: c(0x1f1f1f), tab_bar: c(0x181818),
        tab_active: c(0x1f1f1f), tab_idle: c(0x181818), status: c(0x181818), status_fg: c(0xcccccc),
        fg: c(0xcccccc), fg_dim: c(0x9d9d9d), border: rgba(0xffffff14).into(), accent: c(0x0078d4),
        hover: c(0x2a2d2e), selection: c(0x264f78),
        keyword: c(0x569cd6), control: c(0xc586c0), string: c(0xce9178), number: c(0xb5cea8),
        comment: c(0x6a9955), function: c(0xdcdcaa), type_: c(0x4ec9b0), variable: c(0x9cdcfe), constant: c(0x4fc1ff),
        escape: c(0xd7ba7d), regex: c(0xd16969), selector: c(0xd7ba7d), error: c(0xf14c4c), warn: c(0xcca700), info: c(0x3794ff),
    }
}

pub fn light() -> Palette {
    Palette {
        chrome: c(0xe8e8e8), side: c(0xf8f8f8), panel: c(0xf8f8f8), editor: c(0xffffff), tab_bar: c(0xf8f8f8),
        tab_active: c(0xffffff), tab_idle: c(0xf8f8f8), status: c(0xf8f8f8), status_fg: c(0x3b3b3b),
        fg: c(0x3b3b3b), fg_dim: c(0x6e7681), border: rgba(0x00000018).into(), accent: c(0x005fb8),
        hover: c(0xe8e8e8), selection: c(0xadd6ff),
        keyword: c(0x0000ff), control: c(0xaf00db), string: c(0xa31515), number: c(0x098658),
        comment: c(0x008000), function: c(0x795e26), type_: c(0x267f99), variable: c(0x001080), constant: c(0x0070c1),
        escape: c(0xee0000), regex: c(0x811f3f), selector: c(0x800000), error: c(0xcd3131), warn: c(0xbf8803), info: c(0x1a85ff),
    }
}

pub fn palette(mode: ThemeMode) -> Palette {
    let mut p = if mode.is_dark() { dark() } else { light() };
    if mica() {
        p.chrome = hsla(0., 0., 0., 0.);
        p.side = if mode.is_dark() { hsla(0., 0., 0., 0.14) } else { hsla(0., 0., 1., 0.35) };
    }
    p
}

fn paint(t: &mut ThemeColor, p: &Palette, dark: bool) {
    let white: Hsla = c(0xffffff);
    let inter = |a: Hsla| if dark { a.opacity(0.12) } else { a.opacity(0.08) };
    t.background = p.editor; t.foreground = p.fg; t.border = p.border; t.window_border = p.border;
    t.accent = p.hover; t.accent_foreground = p.fg;
    t.primary = p.accent; t.primary_hover = p.accent.opacity(0.9); t.primary_active = p.accent.opacity(0.8);
    t.primary_foreground = white; t.ring = p.accent; t.caret = p.fg; t.selection = p.selection; t.link = p.accent;
    t.muted = p.hover; t.muted_foreground = p.fg_dim;
    t.secondary = inter(p.fg); t.secondary_hover = p.hover; t.secondary_active = p.border; t.secondary_foreground = p.fg;
    t.input = p.border; t.popover = p.panel; t.popover_foreground = p.fg;
    t.list = p.panel; t.list_even = p.panel; t.list_hover = p.hover; t.list_active = p.selection.opacity(0.5); t.list_head = p.panel;
    t.sidebar = p.panel; t.sidebar_foreground = p.fg; t.sidebar_border = p.border;
    t.sidebar_accent = p.hover; t.sidebar_accent_foreground = p.fg;
    t.sidebar_primary = p.accent; t.sidebar_primary_foreground = white;
    t.tab_bar = p.tab_bar; t.tab = p.tab_idle; t.tab_active = p.tab_active; t.tab_foreground = p.fg_dim; t.tab_active_foreground = p.fg;
    t.title_bar = p.chrome; t.title_bar_border = p.chrome;
    t.scrollbar = c(0x000000).opacity(0.0); t.scrollbar_thumb = p.fg.opacity(0.25); t.scrollbar_thumb_hover = p.fg.opacity(0.45);
    t.table = p.panel; t.table_even = p.panel; t.table_head = p.panel; t.table_hover = p.hover; t.table_row_border = p.border;
    t.group_box = p.panel;
    // VS Code diff colours (the diff component tints rows with success/danger at 12%)
    t.success = c(0x2ea043); t.danger = c(0xf85149); t.danger_foreground = white;
}

/// Switch mode and apply Nib colours, fonts and rounding globally.
pub fn apply(mode: ThemeMode, mut window: Option<&mut Window>, cx: &mut App) {
    pick_mono(cx);
    Theme::change(mode, window.as_deref_mut(), cx);
    let p = palette(mode);
    let dark = mode.is_dark();
    DARK.store(dark, std::sync::atomic::Ordering::Relaxed);
    Theme::update(cx, |t| {
        paint(&mut t.colors, &p, dark);
        t.radius = px(RADIUS - 2.0);
        t.radius_lg = px(RADIUS + 2.0);
        t.shadow = false;
        t.font_family = ui_font().into();
        t.mono_font_family = mono_font().into();
        if mica() {
            // the root paints theme.background; keep it clear so the backdrop shows through
            t.colors.background = hsla(0., 0., 0., 0.);
            t.colors.title_bar = hsla(0., 0., 0., 0.);
            t.colors.title_bar_border = hsla(0., 0., 0., 0.);
        }
    });
    if let Some(w) = window { set_dwm_dark(w, dark); }
}
