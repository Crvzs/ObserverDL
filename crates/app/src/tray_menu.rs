//! Custom Observer OS–themed Win32 system tray popup menu.
//!
//! Renders a zero-radius, double-buffered GDI popup window using the exact
//! nocturnal Observer OS palette and bundled typography (Archivo + Departure Mono)
//! instead of Windows' default light-gray `TrackPopupMenu`.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint,
    FillRect, GetDC, GetDeviceCaps, GetMonitorInfoW, InvalidateRect, LineTo, MonitorFromPoint,
    MoveToEx, ReleaseDC, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HDC, LOGPIXELSY, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, LoadCursorW,
    PostMessageW, RegisterClassW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, IDC_HAND, SWP_SHOWWINDOW, SW_HIDE,
    WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT,
    WM_SETCURSOR, WNDCLASSW, WS_CLIPSIBLINGS, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::snapshot::{format_speed, EngineState};

/// Custom window message posted from the tray icon callback to open the popup.
pub const WM_APP_OPEN_MENU: u32 = WM_APP + 42;

/// Actions emitted by the custom Observer OS tray popup menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    OpenCompleted,
    PauseAll,
    ResumeAll,
    Quit,
}

/// Live engine snapshot mirrored into the tray popup header.
#[derive(Debug, Clone, Copy)]
pub struct TrayStatus {
    pub engine_state: EngineState,
    pub speed_bps: u64,
    pub active_files: usize,
}

impl Default for TrayStatus {
    fn default() -> Self {
        Self {
            engine_state: EngineState::Idle,
            speed_bps: 0,
            active_files: 0,
        }
    }
}

/// Converts 8-bit RGB to Win32 `COLORREF` (`0x00BBGGRR`).
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// Exact palette tokens from `crates/app/src/theme.rs`.
const CLR_INK_950: COLORREF = rgb(0x05, 0x06, 0x05);
const CLR_INK_900: COLORREF = rgb(0x08, 0x0a, 0x08);
const CLR_INK_700: COLORREF = rgb(0x15, 0x19, 0x15);
const CLR_BONE_100: COLORREF = rgb(0xe9, 0xe3, 0xd3);
const CLR_BONE_500: COLORREF = rgb(0x94, 0x8c, 0x7a);
const CLR_SODIUM: COLORREF = rgb(0xe3, 0xa3, 0x4b);
const CLR_VERDIGRIS: COLORREF = rgb(0x6f, 0x8f, 0x7c);
const CLR_BLOOD: COLORREF = rgb(0xd4, 0x6a, 0x5e);
const CLR_BORDER: COLORREF = rgb(0x3a, 0x38, 0x33);
const CLR_HAIRLINE: COLORREF = rgb(0x22, 0x24, 0x20);

const MENU_WIDTH_LOGICAL: i32 = 240;
const HEADER_HEIGHT_LOGICAL: i32 = 42;
const ROW_HEIGHT_LOGICAL: i32 = 32;
const SEP_HEIGHT_LOGICAL: i32 = 9;
const PAD_BOTTOM_LOGICAL: i32 = 4;
const SCREEN_MARGIN_LOGICAL: i32 = 6;

const MENU_ITEMS: [MenuItemDef; 5] = [
    MenuItemDef {
        action: TrayAction::Open,
        label: "Open ObserverDL",
        tag: "",
        danger: false,
        separator_before: true,
    },
    MenuItemDef {
        action: TrayAction::OpenCompleted,
        label: "View Completed",
        tag: "",
        danger: false,
        separator_before: false,
    },
    MenuItemDef {
        action: TrayAction::PauseAll,
        label: "Pause All",
        tag: "",
        danger: false,
        separator_before: true,
    },
    MenuItemDef {
        action: TrayAction::ResumeAll,
        label: "Resume All",
        tag: "",
        danger: false,
        separator_before: false,
    },
    MenuItemDef {
        action: TrayAction::Quit,
        label: "Quit ObserverDL",
        tag: "EXIT",
        danger: true,
        separator_before: true,
    },
];

struct MenuItemDef {
    action: TrayAction,
    label: &'static str,
    tag: &'static str,
    danger: bool,
    separator_before: bool,
}

#[derive(Debug, Clone, Copy)]
struct MenuMetrics {
    scale: f32,
    width: i32,
    header_h: i32,
    row_h: i32,
    sep_h: i32,
    total_h: i32,
    margin: i32,
}

impl MenuMetrics {
    fn for_dpi(dpi: i32) -> Self {
        let scale = (dpi.max(96) as f32) / 96.0;
        let px = |logical: i32| ((logical as f32) * scale).round() as i32;
        let header_h = px(HEADER_HEIGHT_LOGICAL);
        let row_h = px(ROW_HEIGHT_LOGICAL);
        let sep_h = px(SEP_HEIGHT_LOGICAL);
        let pad_bottom = px(PAD_BOTTOM_LOGICAL);
        let mut total_h = header_h;
        for item in &MENU_ITEMS {
            if item.separator_before {
                total_h += sep_h;
            }
            total_h += row_h;
        }
        total_h += pad_bottom;
        Self {
            scale,
            width: px(MENU_WIDTH_LOGICAL),
            header_h,
            row_h,
            sep_h,
            total_h,
            margin: px(SCREEN_MARGIN_LOGICAL),
        }
    }

    fn row_bounds(&self, index: usize) -> Option<(i32, i32)> {
        if index >= MENU_ITEMS.len() {
            return None;
        }
        let mut y = self.header_h;
        for (i, item) in MENU_ITEMS.iter().enumerate() {
            if item.separator_before {
                y += self.sep_h;
            }
            if i == index {
                return Some((y, y + self.row_h));
            }
            y += self.row_h;
        }
        None
    }

    fn separator_ys(&self) -> Vec<i32> {
        let mut out = Vec::new();
        let mut y = self.header_h;
        for item in &MENU_ITEMS {
            if item.separator_before {
                out.push(y + self.sep_h / 2);
                y += self.sep_h;
            }
            y += self.row_h;
        }
        out
    }
}

/// Computes a popup top-left coordinate anchored near `(anchor_x, anchor_y)`,
/// preferring above-left/right (standard taskbar UX) and clamping strictly to
/// the monitor work area.
pub fn clamp_popup_rect(
    anchor: (i32, i32),
    size: (i32, i32),
    work: RECT,
    margin: i32,
) -> (i32, i32) {
    let (anchor_x, anchor_y) = anchor;
    let (width, height) = size;
    // Prefer opening above the cursor when triggered from the bottom taskbar.
    let mut y = anchor_y - height - margin;
    if y < work.top + margin {
        y = anchor_y + margin;
    }
    let max_y = (work.bottom - height - margin).max(work.top + margin);
    let min_y = work.top + margin;
    y = y.clamp(min_y, max_y);

    let mut x = anchor_x - width / 2;
    let max_x = (work.right - width - margin).max(work.left + margin);
    let min_x = work.left + margin;
    x = x.clamp(min_x, max_x);

    (x, y)
}

fn hit_test_row(metrics: &MenuMetrics, x: i32, y: i32) -> Option<usize> {
    if x < 0 || x >= metrics.width {
        return None;
    }
    for i in 0..MENU_ITEMS.len() {
        if let Some((top, bottom)) = metrics.row_bounds(i) {
            if y >= top && y < bottom {
                return Some(i);
            }
        }
    }
    None
}

fn format_status_line(status: TrayStatus) -> (String, COLORREF) {
    match status.engine_state {
        EngineState::Idle => ("IDLE".to_string(), CLR_BONE_500),
        EngineState::Active => {
            if status.speed_bps > 0 {
                (format!("ACTIVE · {}", format_speed(status.speed_bps)), CLR_VERDIGRIS)
            } else if status.active_files > 0 {
                (format!("ACTIVE · {} FILE(S)", status.active_files), CLR_VERDIGRIS)
            } else {
                ("ACTIVE".to_string(), CLR_VERDIGRIS)
            }
        }
        EngineState::Paused => ("PAUSED".to_string(), CLR_SODIUM),
        EngineState::QuotaPaused => ("QUOTA PAUSED".to_string(), CLR_SODIUM),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn load_embedded_fonts_once() {
    static LOADED: OnceLock<()> = OnceLock::new();
    LOADED.get_or_init(|| {
        const ARCHIVO: &[u8] = include_bytes!("../assets/fonts/Archivo-Regular.ttf");
        const DEPARTURE: &[u8] = include_bytes!("../assets/fonts/DepartureMono-Regular.otf");
        let count_ui = 0u32;
        let count_mono = 0u32;
        // SAFETY: `include_bytes!` buffers live for `'static`.
        unsafe {
            let _ = AddFontMemResourceEx(
                ARCHIVO.as_ptr() as *const c_void,
                ARCHIVO.len() as u32,
                std::ptr::null_mut(),
                &count_ui,
            );
            let _ = AddFontMemResourceEx(
                DEPARTURE.as_ptr() as *const c_void,
                DEPARTURE.len() as u32,
                std::ptr::null_mut(),
                &count_mono,
            );
        }
    });
}

fn system_dpi() -> i32 {
    // SAFETY: passing null HDC reads the primary screen DC.
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return 96;
        }
        let dpi = GetDeviceCaps(hdc, LOGPIXELSY as i32);
        ReleaseDC(std::ptr::null_mut(), hdc);
        if dpi > 0 { dpi } else { 96 }
    }
}

type ActionCallback = Box<dyn Fn(TrayAction) + Send + 'static>;

struct PopupState {
    hwnd: HWND,
    metrics: MenuMetrics,
    hovered: Option<usize>,
    pressed: Option<usize>,
    tracking_leave: bool,
    status_provider: fn() -> TrayStatus,
    on_action: ActionCallback,
}

static POPUP_HWND_LOCK: OnceLock<Mutex<isize>> = OnceLock::new();

fn popup_hwnd_slot() -> &'static Mutex<isize> {
    POPUP_HWND_LOCK.get_or_init(|| Mutex::new(0))
}

/// Posts a message requesting the custom tray popup menu to open at `(x, y)`.
pub fn post_open_menu(x: i32, y: i32) {
    let raw = popup_hwnd_slot().lock().map(|g| *g).unwrap_or(0);
    if raw != 0 {
        let hwnd = raw as HWND;
        let lparam = ((y as u16 as usize) << 16) | (x as u16 as usize);
        // SAFETY: `hwnd` is owned by the dedicated tray message-loop thread.
        unsafe {
            PostMessageW(hwnd, WM_APP_OPEN_MENU, 0, lparam as LPARAM);
        }
    }
}

/// Creates the hidden Observer OS popup menu window on the calling thread.
///
/// The calling thread must run a Win32 `GetMessageW` / `DispatchMessageW` loop.
pub fn create_popup_window(
    status_provider: fn() -> TrayStatus,
    on_action: impl Fn(TrayAction) + Send + 'static,
) -> Option<HWND> {
    load_embedded_fonts_once();

    let class_name = wide("ObserverDLTrayMenu");
    let metrics = MenuMetrics::for_dpi(system_dpi());

    // SAFETY: Standard Win32 window class registration and creation on current thread.
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(popup_wndproc),
            hInstance: hinstance,
            lpszClassName: class_name.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);

        let state = Box::new(PopupState {
            hwnd: std::ptr::null_mut(),
            metrics,
            hovered: None,
            pressed: None,
            tracking_leave: false,
            status_provider,
            on_action: Box::new(on_action),
        });
        let raw_state = Box::into_raw(state);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            std::ptr::null(),
            WS_POPUP | WS_CLIPSIBLINGS,
            0,
            0,
            metrics.width,
            metrics.total_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            raw_state as *const c_void,
        );
        if hwnd.is_null() {
            drop(Box::from_raw(raw_state));
            return None;
        }
        (*raw_state).hwnd = hwnd;
        if let Ok(mut slot) = popup_hwnd_slot().lock() {
            *slot = hwnd as isize;
        }
        Some(hwnd)
    }
}

/// Clears the global popup HWND handle on thread exit and destroys the window.
pub fn destroy_popup_window(hwnd: HWND) {
    if let Ok(mut slot) = popup_hwnd_slot().lock() {
        *slot = 0;
    }
    if !hwnd.is_null() {
        // SAFETY: Called on the owning message-loop thread.
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}

unsafe fn state_mut<'a>(hwnd: HWND) -> Option<&'a mut PopupState> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
    ptr.as_mut()
}

unsafe fn show_at(state: &mut PopupState, anchor_x: i32, anchor_y: i32) {
    state.metrics = MenuMetrics::for_dpi(system_dpi());
    state.hovered = None;
    state.pressed = None;

    let pt = POINT {
        x: anchor_x,
        y: anchor_y,
    };
    let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let work = if GetMonitorInfoW(monitor, &mut info) != 0 {
        info.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    };

    let (x, y) = clamp_popup_rect(
        (anchor_x, anchor_y),
        (state.metrics.width, state.metrics.total_h),
        work,
        state.metrics.margin,
    );

    SetWindowPos(
        state.hwnd,
        HWND_TOPMOST,
        x,
        y,
        state.metrics.width,
        state.metrics.total_h,
        SWP_SHOWWINDOW,
    );
    SetForegroundWindow(state.hwnd);
    InvalidateRect(state.hwnd, std::ptr::null(), 0);
}

unsafe fn hide_popup(state: &mut PopupState) {
    state.hovered = None;
    state.pressed = None;
    state.tracking_leave = false;
    ShowWindow(state.hwnd, SW_HIDE);
}

unsafe fn fill_rect_solid(hdc: HDC, left: i32, top: i32, right: i32, bottom: i32, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    let rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    FillRect(hdc, &rect, brush);
    DeleteObject(brush);
}

unsafe fn draw_hline(hdc: HDC, x1: i32, x2: i32, y: i32, color: COLORREF) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen);
    MoveToEx(hdc, x1, y, std::ptr::null_mut());
    LineTo(hdc, x2, y);
    SelectObject(hdc, old);
    DeleteObject(pen);
}

unsafe fn draw_frame_border(hdc: HDC, w: i32, h: i32, color: COLORREF) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen);
    MoveToEx(hdc, 0, 0, std::ptr::null_mut());
    LineTo(hdc, w - 1, 0);
    LineTo(hdc, w - 1, h - 1);
    LineTo(hdc, 0, h - 1);
    LineTo(hdc, 0, 0);
    SelectObject(hdc, old);
    DeleteObject(pen);
}

unsafe fn create_font(face: &str, height_px: i32, weight: i32) -> isize {
    let face_w = wide(face);
    let h = CreateFontW(
        -height_px,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        FF_DONTCARE as u32,
        face_w.as_ptr(),
    );
    h as isize
}

unsafe fn paint_popup(state: &PopupState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc_screen = BeginPaint(state.hwnd, &mut ps);
    if hdc_screen.is_null() {
        return;
    }

    let mut client: RECT = std::mem::zeroed();
    GetClientRect(state.hwnd, &mut client);
    let w = (client.right - client.left).max(1);
    let h = (client.bottom - client.top).max(1);
    let m = state.metrics;
    let s = |v: i32| ((v as f32) * m.scale).round() as i32;

    // Double-buffer in memory DC for zero flicker.
    let hdc = CreateCompatibleDC(hdc_screen);
    let bmp = CreateCompatibleBitmap(hdc_screen, w, h);
    let old_bmp = SelectObject(hdc, bmp);

    SetBkMode(hdc, TRANSPARENT as i32);

    // Base background.
    fill_rect_solid(hdc, 0, 0, w, h, CLR_INK_900);

    // Header band with 2px top SODIUM accent bar.
    fill_rect_solid(hdc, 0, 0, w, m.header_h, CLR_INK_950);
    fill_rect_solid(hdc, 0, 0, w, s(2).max(2), CLR_SODIUM);

    let font_title = create_font("Departure Mono", s(11).max(10), FW_SEMIBOLD as i32);
    let font_mono = create_font("Departure Mono", s(10).max(9), FW_NORMAL as i32);
    let font_ui = create_font("Archivo", s(13).max(11), FW_NORMAL as i32);

    let status = (state.status_provider)();
    let (status_text, status_color) = format_status_line(status);

    // Status dot.
    let dot_d = s(7).max(6);
    let dot_x = s(14);
    let dot_y = (m.header_h - dot_d) / 2 + s(1);
    let dot_brush = CreateSolidBrush(status_color);
    let dot_pen = CreatePen(PS_SOLID, 1, status_color);
    let old_b = SelectObject(hdc, dot_brush);
    let old_p = SelectObject(hdc, dot_pen);
    Ellipse(hdc, dot_x, dot_y, dot_x + dot_d, dot_y + dot_d);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(dot_brush);
    DeleteObject(dot_pen);

    // Brand label on left of header.
    let old_font = SelectObject(hdc, font_title as _);
    SetTextColor(hdc, CLR_BONE_100);
    let mut brand_rc = RECT {
        left: dot_x + dot_d + s(8),
        top: s(2),
        right: w - s(12),
        bottom: m.header_h,
    };
    let brand_w = wide("OBSERVERDL");
    DrawTextW(
        hdc,
        brand_w.as_ptr(),
        -1,
        &mut brand_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Live status pill text on right of header.
    SelectObject(hdc, font_mono as _);
    SetTextColor(hdc, status_color);
    let mut st_rc = RECT {
        left: s(100),
        top: s(2),
        right: w - s(12),
        bottom: m.header_h,
    };
    let st_w = wide(&status_text);
    DrawTextW(
        hdc,
        st_w.as_ptr(),
        -1,
        &mut st_rc,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Hairline separators.
    for sep_y in m.separator_ys() {
        draw_hline(hdc, s(10), w - s(10), sep_y, CLR_HAIRLINE);
    }

    // Menu rows.
    for (idx, item) in MENU_ITEMS.iter().enumerate() {
        let Some((top, bottom)) = m.row_bounds(idx) else {
            continue;
        };
        let is_hovered = state.hovered == Some(idx);
        let accent = if item.danger { CLR_BLOOD } else { CLR_SODIUM };
        if is_hovered {
            fill_rect_solid(hdc, 1, top, w - 1, bottom, CLR_INK_700);
            fill_rect_solid(hdc, 1, top, 1 + s(2).max(2), bottom, accent);
        }

        SelectObject(hdc, font_ui as _);
        SetTextColor(
            hdc,
            if is_hovered {
                accent
            } else if item.danger {
                CLR_BLOOD
            } else {
                CLR_BONE_100
            },
        );
        let mut label_rc = RECT {
            left: s(14),
            top,
            right: w - s(14),
            bottom,
        };
        let label_w = wide(item.label);
        DrawTextW(
            hdc,
            label_w.as_ptr(),
            -1,
            &mut label_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        if !item.tag.is_empty() {
            SelectObject(hdc, font_mono as _);
            SetTextColor(hdc, if is_hovered { accent } else { CLR_BONE_500 });
            let mut tag_rc = RECT {
                left: s(120),
                top,
                right: w - s(14),
                bottom,
            };
            let tag_w = wide(item.tag);
            DrawTextW(
                hdc,
                tag_w.as_ptr(),
                -1,
                &mut tag_rc,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    // Outer 1px border.
    draw_frame_border(hdc, w, h, CLR_BORDER);

    SelectObject(hdc, old_font);
    DeleteObject(font_title as _);
    DeleteObject(font_mono as _);
    DeleteObject(font_ui as _);

    BitBlt(hdc_screen, 0, 0, w, h, hdc, 0, 0, SRCCOPY);
    SelectObject(hdc, old_bmp);
    DeleteObject(bmp);
    DeleteDC(hdc);
    EndPaint(state.hwnd, &ps);
}

unsafe extern "system" fn popup_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return 1;
        }
        WM_APP_OPEN_MENU => {
            if let Some(state) = state_mut(hwnd) {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                show_at(state, x, y);
            }
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            if let Some(state) = state_mut(hwnd) {
                paint_popup(state);
            }
            return 0;
        }
        WM_SETCURSOR => {
            if let Some(state) = state_mut(hwnd) {
                let cursor = if state.hovered.is_some() {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                SetCursor(LoadCursorW(std::ptr::null_mut(), cursor));
                return 1;
            }
        }
        WM_MOUSEMOVE => {
            if let Some(state) = state_mut(hwnd) {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if !state.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    state.tracking_leave = true;
                }
                let next = hit_test_row(&state.metrics, x, y);
                if next != state.hovered {
                    state.hovered = next;
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            if let Some(state) = state_mut(hwnd) {
                state.tracking_leave = false;
                if state.hovered.is_some() {
                    state.hovered = None;
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            if let Some(state) = state_mut(hwnd) {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                state.pressed = hit_test_row(&state.metrics, x, y);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            if let Some(state) = state_mut(hwnd) {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let hit = hit_test_row(&state.metrics, x, y);
                let pressed = state.pressed.take();
                if let Some(idx) = hit {
                    if pressed.is_none() || pressed == Some(idx) {
                        let action = MENU_ITEMS[idx].action;
                        hide_popup(state);
                        (state.on_action)(action);
                    }
                }
            }
            return 0;
        }
        WM_KEYDOWN => {
            if let Some(state) = state_mut(hwnd) {
                let key = wparam as u16;
                match key {
                    VK_ESCAPE => {
                        hide_popup(state);
                    }
                    VK_DOWN => {
                        let next = match state.hovered {
                            Some(i) => (i + 1) % MENU_ITEMS.len(),
                            None => 0,
                        };
                        state.hovered = Some(next);
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    VK_UP => {
                        let next = match state.hovered {
                            Some(0) | None => MENU_ITEMS.len() - 1,
                            Some(i) => i - 1,
                        };
                        state.hovered = Some(next);
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    VK_RETURN => {
                        if let Some(idx) = state.hovered {
                            let action = MENU_ITEMS[idx].action;
                            hide_popup(state);
                            (state.on_action)(action);
                        }
                    }
                    _ => {}
                }
            }
            return 0;
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE as usize {
                if let Some(state) = state_mut(hwnd) {
                    hide_popup(state);
                }
                return 0;
            }
        }
        WM_KILLFOCUS => {
            if let Some(state) = state_mut(hwnd) {
                hide_popup(state);
            }
            return 0;
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_popup_rect_positions_above_bottom_taskbar_and_clamps_edges() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        // Bottom-right taskbar click opens above and stays inside work area.
        let (x, y) = clamp_popup_rect((1900, 1060), (240, 220), work, 6);
        assert_eq!(x, 1920 - 240 - 6);
        assert_eq!(y, 1040 - 220 - 6);

        // Near top edge flips below cursor.
        let (x2, y2) = clamp_popup_rect((20, 10), (240, 220), work, 6);
        assert_eq!(x2, 6);
        assert_eq!(y2, 16);
    }

    #[test]
    fn hit_test_row_distinguishes_header_separators_and_items() {
        let m = MenuMetrics::for_dpi(96);
        assert_eq!(hit_test_row(&m, 100, 10), None); // inside header
        assert_eq!(hit_test_row(&m, -1, 60), None); // outside left edge
        assert_eq!(hit_test_row(&m, m.width + 5, 60), None); // outside right edge

        for idx in 0..MENU_ITEMS.len() {
            let (top, bottom) = m.row_bounds(idx).unwrap();
            assert_eq!(hit_test_row(&m, 50, top), Some(idx));
            assert_eq!(hit_test_row(&m, 50, bottom - 1), Some(idx));
            assert_eq!(hit_test_row(&m, 50, bottom), none_or_next(idx, &m, bottom));
        }
    }

    fn none_or_next(idx: usize, m: &MenuMetrics, y: i32) -> Option<usize> {
        let next = idx + 1;
        if next < MENU_ITEMS.len() {
            let (top, bottom) = m.row_bounds(next).unwrap();
            if y >= top && y < bottom {
                return Some(next);
            }
        }
        None
    }
}
