//! Compact Observer OS–themed native Win32 confirmation popup for browser-caught downloads.
//!
//! Runs on a short-lived dedicated Win32 GDI thread without starting `eframe`/`wgpu`,
//! so confirming or cancelling a browser download works identically whether the main
//! window is open or closed in the system tray at ~0% CPU / ~5 MB RAM.

use std::path::PathBuf;
use std::sync::Arc;

use observerdl_core::model::DownloadId;
use observerdl_core::sanitize::{
    combine_stem_with_extension, sanitize_filename, split_filename_extension,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::coordinator::UiCommand;

/// Metadata shown in the browser-catch confirmation popup.
///
/// Ephemeral cookies and request headers are intentionally **excluded** so they
/// can never leak into UI controls or window titles.
#[derive(Debug, Clone)]
pub struct CatchDialogRequest {
    pub download_id: DownloadId,
    pub url: String,
    pub source_host: String,
    pub filename: String,
    pub total_bytes: Option<u64>,
    pub default_dest_dir: PathBuf,
    pub category_label: Option<String>,
    pub auto_extract: bool,
}

/// Callback invoked by the coordinator when a browser-caught download awaits confirmation.
pub type CatchDialogLauncher =
    Arc<dyn Fn(CatchDialogRequest, UnboundedSender<UiCommand>) + Send + Sync>;

/// Logical pixel rectangle used for layout calculations and cross-platform unit tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl UiRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i32 {
        self.right - self.left
    }

    pub const fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Monitor work area bounds in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Interactive regions inside the catch confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Close,
    Browse,
    Reset,
    AutoExtract,
    Cancel,
    Download,
    HeaderDrag,
}

const DIALOG_WIDTH_LOGICAL: i32 = 480;
const DIALOG_HEIGHT_LOGICAL: i32 = 292;
const CASCADE_STEP_LOGICAL: i32 = 24;
const CASCADE_SLOTS: usize = 5;
const SCREEN_MARGIN_LOGICAL: i32 = 8;

/// Precomputed DPI-scaled geometry for every element in the catch confirmation dialog.
#[derive(Debug, Clone, Copy)]
pub struct DialogLayout {
    pub scale: f32,
    pub width: i32,
    pub height: i32,
    pub header_h: i32,
    pub footer_top: i32,
    pub pad_x: i32,
    pub close_btn: UiRect,
    pub filename_box: UiRect,
    pub edit_rect: UiRect,
    pub ext_pill: Option<UiRect>,
    pub dest_box: UiRect,
    pub browse_btn: UiRect,
    pub reset_link: UiRect,
    pub auto_extract_hit: UiRect,
    pub auto_extract_box: UiRect,
    pub cancel_btn: UiRect,
    pub download_btn: UiRect,
}

impl DialogLayout {
    /// Computes pixel-aligned rects for the given monitor DPI and filename extension state.
    pub fn for_dpi(dpi: i32, ext_pill_width_logical: Option<i32>) -> Self {
        let scale = (dpi.max(96) as f32) / 96.0;
        let px = |logical: i32| ((logical as f32) * scale).round() as i32;

        let width = px(DIALOG_WIDTH_LOGICAL);
        let height = px(DIALOG_HEIGHT_LOGICAL);
        let pad_x = px(18);
        let header_h = px(40);
        let footer_top = px(244);

        let close_btn = UiRect::new(width - px(36), px(6), width - px(8), px(34));

        // Filename row (y = 100..130 in logical space).
        let fn_top = px(100);
        let fn_bottom = px(130);
        let (filename_box, ext_pill) = match ext_pill_width_logical {
            Some(ext_w_logical) => {
                let ext_w = px(ext_w_logical.clamp(42, 92));
                let gap = px(6);
                let box_right = width - pad_x - ext_w - gap;
                (
                    UiRect::new(pad_x, fn_top, box_right, fn_bottom),
                    Some(UiRect::new(box_right + gap, fn_top, width - pad_x, fn_bottom)),
                )
            }
            None => (
                UiRect::new(pad_x, fn_top, width - pad_x, fn_bottom),
                None,
            ),
        };
        let edit_pad_x = px(8);
        let edit_pad_y = px(6);
        let edit_rect = UiRect::new(
            filename_box.left + edit_pad_x,
            filename_box.top + edit_pad_y,
            filename_box.right - edit_pad_x,
            filename_box.bottom - edit_pad_y,
        );

        // Destination row (y = 166..196 in logical space).
        let dest_top = px(166);
        let dest_bottom = px(196);
        let browse_w = px(92);
        let browse_gap = px(8);
        let dest_box = UiRect::new(
            pad_x,
            dest_top,
            width - pad_x - browse_w - browse_gap,
            dest_bottom,
        );
        let browse_btn = UiRect::new(width - pad_x - browse_w, dest_top, width - pad_x, dest_bottom);
        let reset_link = UiRect::new(width - pad_x - px(52), px(146), width - pad_x, px(164));

        // Auto-extract checkbox row (y = 212..234).
        let chk_size = px(14);
        let chk_top = px(214);
        let auto_extract_box = UiRect::new(pad_x, chk_top, pad_x + chk_size, chk_top + chk_size);
        let auto_extract_hit = UiRect::new(pad_x, px(208), pad_x + px(190), px(236));

        // Footer buttons.
        let btn_top = footer_top + px(9);
        let btn_bottom = btn_top + px(30);
        let dl_w = px(112);
        let cancel_w = px(86);
        let btn_gap = px(8);
        let download_btn = UiRect::new(width - pad_x - dl_w, btn_top, width - pad_x, btn_bottom);
        let cancel_btn = UiRect::new(
            download_btn.left - btn_gap - cancel_w,
            btn_top,
            download_btn.left - btn_gap,
            btn_bottom,
        );

        Self {
            scale,
            width,
            height,
            header_h,
            footer_top,
            pad_x,
            close_btn,
            filename_box,
            edit_rect,
            ext_pill,
            dest_box,
            browse_btn,
            reset_link,
            auto_extract_hit,
            auto_extract_box,
            cancel_btn,
            download_btn,
        }
    }

    /// Hit-tests a client-area coordinate against interactive controls.
    pub fn hit_test(&self, x: i32, y: i32, show_reset: bool) -> Option<HitTarget> {
        if self.close_btn.contains(x, y) {
            Some(HitTarget::Close)
        } else if self.download_btn.contains(x, y) {
            Some(HitTarget::Download)
        } else if self.cancel_btn.contains(x, y) {
            Some(HitTarget::Cancel)
        } else if self.browse_btn.contains(x, y) {
            Some(HitTarget::Browse)
        } else if show_reset && self.reset_link.contains(x, y) {
            Some(HitTarget::Reset)
        } else if self.auto_extract_hit.contains(x, y) {
            Some(HitTarget::AutoExtract)
        } else if y >= 0 && y < self.header_h && x >= 0 && x < self.width {
            Some(HitTarget::HeaderDrag)
        } else {
            None
        }
    }
}

/// Splits a filename into an editable stem and an optional locked extension (e.g. `".mp4"`).
pub fn prepare_editable_filename(filename: &str) -> (String, Option<String>) {
    let cleaned = sanitize_filename(filename.trim());
    let (stem, ext) = split_filename_extension(&cleaned);
    (stem.to_string(), ext.map(ToString::to_string))
}

/// Recombines an edited stem with its locked extension and sanitizes for Windows filesystems.
///
/// Returns `None` if the edited stem is empty or resolves only to dots/whitespace.
pub fn finalize_dialog_filename(edited_stem: &str, locked_ext: Option<&str>) -> Option<String> {
    let trimmed = edited_stem.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .all(|ch| ch.is_whitespace() || matches!(ch, '.' | '/' | '\\'))
    {
        return None;
    }
    if let Some(ext) = locked_ext {
        if trimmed.eq_ignore_ascii_case(ext) {
            return None;
        }
    }
    let combined = combine_stem_with_extension(trimmed, locked_ext);
    if combined.is_empty() {
        return None;
    }
    // Check that the stem portion before any locked extension isn't blank/dot-only.
    if let Some(ext) = locked_ext {
        if let Some(stem_only) = combined.strip_suffix(ext) {
            let stem_trimmed = stem_only.trim();
            if stem_trimmed.is_empty()
                || stem_trimmed
                    .chars()
                    .all(|ch| ch.is_whitespace() || matches!(ch, '.' | '/' | '\\'))
            {
                return None;
            }
        }
    }
    let sanitized = sanitize_filename(&combined);
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        return None;
    }
    Some(sanitized)
}

/// Middle-elides long strings (such as directory paths) so both drive prefix and leaf stay visible.
pub fn elide_middle(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars <= 5 {
        return text.to_string();
    }
    let keep = max_chars - 3;
    let head_len = (keep * 2) / 5;
    let tail_len = keep - head_len;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(count - tail_len).collect();
    format!("{head}...{tail}")
}

/// Centers a dialog on `work` with a small cascade offset for simultaneous popups,
/// clamping strictly inside the monitor work area.
pub fn center_dialog_rect(
    work: WorkArea,
    size: (i32, i32),
    cascade_index: usize,
    scale: f32,
) -> (i32, i32) {
    let (width, height) = size;
    let margin = ((SCREEN_MARGIN_LOGICAL as f32) * scale).round() as i32;
    let step = ((CASCADE_STEP_LOGICAL as f32) * scale).round() as i32;
    let slot = (cascade_index % CASCADE_SLOTS) as i32 - (CASCADE_SLOTS as i32 / 2);
    let offset = slot * step;

    let centered_x = work.left + (work.right - work.left - width) / 2 + offset;
    let centered_y = work.top + (work.bottom - work.top - height) / 2 + offset;

    let min_x = work.left + margin;
    let max_x = (work.right - width - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - height - margin).max(min_y);

    (centered_x.clamp(min_x, max_x), centered_y.clamp(min_y, max_y))
}

fn ext_pill_logical_width(locked_ext: Option<&str>) -> Option<i32> {
    locked_ext.map(|ext| ((ext.chars().count() as i32) * 8 + 20).clamp(44, 96))
}

#[cfg(not(windows))]
/// Non-Windows fallback that immediately confirms with default values.
pub fn open_dialog(request: CatchDialogRequest, commands: UnboundedSender<UiCommand>) {
    let _ = commands.send(UiCommand::ConfirmBrowserCatch {
        download_id: request.download_id,
        filename: request.filename,
        dest_dir: request.default_dest_dir,
        custom_dest_dir: false,
        auto_extract: request.auto_extract,
    });
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Once;

    use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC,
        GetDeviceCaps, GetMonitorInfoW, InvalidateRect, LineTo, MonitorFromPoint, MoveToEx,
        ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
        DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HDC, HFONT,
        LOGPIXELSY, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
        PS_SOLID, SRCCOPY, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
        VK_RETURN,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CreateWindowExW, CREATESTRUCTW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetWindowLongPtrW,
        GetWindowTextLengthW, GetWindowTextW, LoadCursorW, PostMessageW, PostQuitMessage,
        RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW,
        SetWindowPos, GWLP_USERDATA, HTCAPTION, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
        MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, TranslateMessage, WM_APP,
        WM_CLOSE, WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCLBUTTONDOWN, WM_PAINT, WM_SETCURSOR,
        WM_SETFONT, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOPMOST,
        WS_POPUP, WS_TABSTOP, WS_VISIBLE,
    };

    use super::*;
    use crate::snapshot::format_bytes;

    const WM_MOUSELEAVE: u32 = 0x02A3;
    const ES_AUTOHSCROLL: u32 = 0x0080;
    const EM_SETSEL: u32 = 0x00B1;
    const WM_APP_CONFIRM: u32 = WM_APP + 51;
    const WM_APP_CANCEL: u32 = WM_APP + 52;

    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    // Exact Observer OS palette tokens from `crates/app/src/theme.rs`.
    const CLR_INK_950: COLORREF = rgb(0x05, 0x06, 0x05);
    const CLR_INK_900: COLORREF = rgb(0x08, 0x0a, 0x08);
    const CLR_INK_800: COLORREF = rgb(0x0f, 0x12, 0x0f);
    const CLR_INK_700: COLORREF = rgb(0x15, 0x19, 0x15);
    const CLR_BONE_100: COLORREF = rgb(0xe9, 0xe3, 0xd3);
    const CLR_BONE_300: COLORREF = rgb(0xc4, 0xbd, 0xab);
    const CLR_BONE_500: COLORREF = rgb(0x94, 0x8c, 0x7a);
    const CLR_SODIUM: COLORREF = rgb(0xe3, 0xa3, 0x4b);
    const CLR_SODIUM_HOVER: COLORREF = rgb(0xef, 0xb5, 0x62);
    const CLR_VERDIGRIS: COLORREF = rgb(0x6f, 0x8f, 0x7c);
    const CLR_BLOOD: COLORREF = rgb(0xd4, 0x6a, 0x5e);
    const CLR_BORDER: COLORREF = rgb(0x3a, 0x38, 0x33);
    const CLR_HAIRLINE: COLORREF = rgb(0x22, 0x24, 0x20);
    const CLR_INPUT_BORDER: COLORREF = rgb(0x2c, 0x2e, 0x29);

    static REGISTER_CLASS: Once = Once::new();
    static CASCADE_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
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

    struct DialogState {
        hwnd: HWND,
        edit_hwnd: HWND,
        edit_bg_brush: HBRUSH,
        edit_font: HFONT,
        layout: DialogLayout,
        request: CatchDialogRequest,
        locked_ext: Option<String>,
        dest_dir: PathBuf,
        custom_dest_dir: bool,
        auto_extract: bool,
        hovered: Option<HitTarget>,
        pressed: Option<HitTarget>,
        tracking_leave: bool,
        error_note: Option<&'static str>,
        resolved: bool,
        commands: UnboundedSender<UiCommand>,
    }

    impl DialogState {
        fn cancel_once(&mut self) {
            if !self.resolved {
                self.resolved = true;
                let _ = self
                    .commands
                    .send(UiCommand::CancelBrowserCatch(self.request.download_id));
            }
        }
    }

    /// Spawns a lightweight native Win32 confirmation popup for a browser-caught download.
    pub fn open_dialog(request: CatchDialogRequest, commands: UnboundedSender<UiCommand>) {
        let _ = std::thread::Builder::new()
            .name("observerdl-catch-dialog".to_string())
            .spawn(move || run_dialog_thread(request, commands));
    }

    fn run_dialog_thread(request: CatchDialogRequest, commands: UnboundedSender<UiCommand>) {
        crate::tray_menu::load_embedded_fonts_once();

        let class_name = wide("ObserverDLCatchDialog");
        let dpi = system_dpi();
        let (initial_stem, locked_ext) = prepare_editable_filename(&request.filename);
        let layout = DialogLayout::for_dpi(dpi, ext_pill_logical_width(locked_ext.as_deref()));

        // SAFETY: Standard Win32 window class registration, creation, and thread-local message pump.
        unsafe {
            let hinstance = GetModuleHandleW(std::ptr::null());
            REGISTER_CLASS.call_once(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(dialog_wndproc),
                    hInstance: hinstance,
                    lpszClassName: class_name.as_ptr(),
                    hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                    ..std::mem::zeroed()
                };
                RegisterClassW(&wc);
            });

            let edit_bg_brush = CreateSolidBrush(CLR_INK_800);
            let edit_font = make_font("Archivo", -((12.5 * layout.scale).round() as i32), FW_NORMAL);
            let default_dest_dir = request.default_dest_dir.clone();
            let auto_extract = request.auto_extract;

            let state = Box::new(DialogState {
                hwnd: std::ptr::null_mut(),
                edit_hwnd: std::ptr::null_mut(),
                edit_bg_brush,
                edit_font,
                layout,
                request,
                locked_ext,
                dest_dir: default_dest_dir,
                custom_dest_dir: false,
                auto_extract,
                hovered: None,
                pressed: None,
                tracking_leave: false,
                error_note: None,
                resolved: false,
                commands: commands.clone(),
            });
            let raw_state = Box::into_raw(state);

            let title = wide("ObserverDL — New Download");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                layout.width,
                layout.height,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                raw_state as *const c_void,
            );
            if hwnd.is_null() {
                let mut boxed = Box::from_raw(raw_state);
                if !boxed.edit_bg_brush.is_null() {
                    DeleteObject(boxed.edit_bg_brush as _);
                }
                if !boxed.edit_font.is_null() {
                    DeleteObject(boxed.edit_font as _);
                }
                boxed.cancel_once();
                return;
            }
            (*raw_state).hwnd = hwnd;

            let edit_class = wide("EDIT");
            let stem_w = wide(&initial_stem);
            let er = layout.edit_rect;
            let edit_hwnd = CreateWindowExW(
                0,
                edit_class.as_ptr(),
                stem_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                er.left,
                er.top,
                er.width(),
                er.height(),
                hwnd,
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            );
            if !edit_hwnd.is_null() {
                (*raw_state).edit_hwnd = edit_hwnd;
                if !(*raw_state).edit_font.is_null() {
                    SendMessageW(edit_hwnd, WM_SETFONT, (*raw_state).edit_font as WPARAM, 1);
                }
            }

            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let work = if GetMonitorInfoW(monitor, &mut info) != 0 {
                WorkArea {
                    left: info.rcWork.left,
                    top: info.rcWork.top,
                    right: info.rcWork.right,
                    bottom: info.rcWork.bottom,
                }
            } else {
                WorkArea {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                }
            };
            let cascade_idx = CASCADE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let (x, y) = center_dialog_rect(
                work,
                (layout.width, layout.height),
                cascade_idx,
                layout.scale,
            );

            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                layout.width,
                layout.height,
                SWP_SHOWWINDOW,
            );
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
            if !edit_hwnd.is_null() {
                SetFocus(edit_hwnd);
                SendMessageW(edit_hwnd, EM_SETSEL, 0, -1);
            }

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_KEYDOWN {
                    let vk = msg.wParam as u16;
                    if vk == VK_RETURN {
                        PostMessageW(hwnd, WM_APP_CONFIRM, 0, 0);
                        continue;
                    }
                    if vk == VK_ESCAPE {
                        PostMessageW(hwnd, WM_APP_CANCEL, 0, 0);
                        continue;
                    }
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe fn state_mut<'a>(hwnd: HWND) -> Option<&'a mut DialogState> {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
        ptr.as_mut()
    }

    unsafe fn make_font(face: &str, height: i32, weight: u32) -> HFONT {
        let face_w = wide(face);
        CreateFontW(
            height,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FF_DONTCARE as u32,
            face_w.as_ptr(),
        )
    }

    unsafe fn fill_rect_solid(hdc: HDC, r: UiRect, color: COLORREF) {
        let brush = CreateSolidBrush(color);
        let rc = RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        FillRect(hdc, &rc, brush);
        DeleteObject(brush as _);
    }

    unsafe fn draw_hline(hdc: HDC, x1: i32, x2: i32, y: i32, color: COLORREF) {
        let pen = CreatePen(PS_SOLID, 1, color);
        let old = SelectObject(hdc, pen as _);
        MoveToEx(hdc, x1, y, std::ptr::null_mut());
        LineTo(hdc, x2, y);
        SelectObject(hdc, old);
        DeleteObject(pen as _);
    }

    unsafe fn draw_border(hdc: HDC, r: UiRect, color: COLORREF) {
        let pen = CreatePen(PS_SOLID, 1, color);
        let old = SelectObject(hdc, pen as _);
        MoveToEx(hdc, r.left, r.top, std::ptr::null_mut());
        LineTo(hdc, r.right - 1, r.top);
        LineTo(hdc, r.right - 1, r.bottom - 1);
        LineTo(hdc, r.left, r.bottom - 1);
        LineTo(hdc, r.left, r.top);
        SelectObject(hdc, old);
        DeleteObject(pen as _);
    }

    unsafe fn draw_text(hdc: HDC, text: &str, r: UiRect, color: COLORREF, flags: u32) {
        SetTextColor(hdc, color);
        let mut rc = RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        let w = wide(text);
        DrawTextW(hdc, w.as_ptr(), -1, &mut rc, flags | DT_SINGLELINE | DT_NOPREFIX);
    }

    unsafe fn read_edit_text(edit_hwnd: HWND) -> String {
        if edit_hwnd.is_null() {
            return String::new();
        }
        let len = GetWindowTextLengthW(edit_hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = GetWindowTextW(edit_hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }

    unsafe fn handle_confirm(state: &mut DialogState) {
        let edited = read_edit_text(state.edit_hwnd);
        let Some(final_filename) = finalize_dialog_filename(&edited, state.locked_ext.as_deref())
        else {
            state.error_note = Some("Enter a valid filename");
            InvalidateRect(state.hwnd, std::ptr::null(), 0);
            if !state.edit_hwnd.is_null() {
                SetFocus(state.edit_hwnd);
            }
            return;
        };
        state.error_note = None;
        state.resolved = true;
        let _ = state.commands.send(UiCommand::ConfirmBrowserCatch {
            download_id: state.request.download_id,
            filename: final_filename,
            dest_dir: state.dest_dir.clone(),
            custom_dest_dir: state.custom_dest_dir,
            auto_extract: state.auto_extract,
        });
        DestroyWindow(state.hwnd);
    }

    unsafe fn handle_browse(state: &mut DialogState) {
        // Temporarily clear topmost so the OS folder picker never opens behind this popup.
        SetWindowPos(
            state.hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let picked = rfd::FileDialog::new()
            .set_title("Choose download folder")
            .set_directory(&state.dest_dir)
            .pick_folder();
        SetWindowPos(
            state.hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        SetForegroundWindow(state.hwnd);
        if let Some(dir) = picked {
            state.custom_dest_dir = dir != state.request.default_dest_dir;
            state.dest_dir = dir;
            InvalidateRect(state.hwnd, std::ptr::null(), 0);
        }
        if !state.edit_hwnd.is_null() {
            SetFocus(state.edit_hwnd);
        }
    }

    unsafe fn paint_dialog(state: &DialogState) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc_screen = BeginPaint(state.hwnd, &mut ps);
        if hdc_screen.is_null() {
            return;
        }
        let mut client: RECT = std::mem::zeroed();
        GetClientRect(state.hwnd, &mut client);
        let w = client.right - client.left;
        let h = client.bottom - client.top;
        if w <= 0 || h <= 0 {
            EndPaint(state.hwnd, &ps);
            return;
        }

        let hdc = CreateCompatibleDC(hdc_screen);
        let bmp = CreateCompatibleBitmap(hdc_screen, w, h);
        let old_bmp = SelectObject(hdc, bmp as _);
        SetBkMode(hdc, TRANSPARENT as i32);

        let l = state.layout;
        let s = |logical: i32| ((logical as f32) * l.scale).round() as i32;

        let font_title = make_font("Departure Mono", -s(10), FW_SEMIBOLD);
        let font_mono = make_font("Departure Mono", -s(9), FW_NORMAL);
        let font_mono_sm = make_font("Departure Mono", -s(8), FW_NORMAL);
        let font_ui = make_font("Archivo", -s(12), FW_NORMAL);
        let font_ui_bold = make_font("Archivo", -s(12), FW_SEMIBOLD);
        let font_close = make_font("Archivo", -s(15), FW_NORMAL);

        // Window background & header/footer bands.
        fill_rect_solid(hdc, UiRect::new(0, 0, w, h), CLR_INK_950);
        fill_rect_solid(hdc, UiRect::new(0, 0, w, l.header_h), CLR_INK_900);
        fill_rect_solid(hdc, UiRect::new(0, l.footer_top, w, h), CLR_INK_900);
        draw_hline(hdc, 0, w, l.header_h, CLR_HAIRLINE);
        draw_hline(hdc, 0, w, l.footer_top, CLR_HAIRLINE);

        // Header title & source host.
        let old_font = SelectObject(hdc, font_title as _);
        let host = elide_middle(&state.request.source_host, 28);
        let header_text = format!("NEW DOWNLOAD  ·  {}", host.to_ascii_uppercase());
        draw_text(
            hdc,
            &header_text,
            UiRect::new(l.pad_x, 0, l.close_btn.left - s(8), l.header_h),
            CLR_SODIUM,
            DT_LEFT | DT_VCENTER,
        );

        // Close × button.
        let close_hovered = state.hovered == Some(HitTarget::Close);
        if close_hovered {
            fill_rect_solid(hdc, l.close_btn, CLR_INK_700);
        }
        SelectObject(hdc, font_close as _);
        draw_text(
            hdc,
            "×",
            l.close_btn,
            if close_hovered { CLR_BLOOD } else { CLR_BONE_500 },
            DT_CENTER | DT_VCENTER,
        );

        // Meta row: category badge + size.
        let badge_label = if state.custom_dest_dir {
            "CUSTOM".to_string()
        } else if let Some(cat) = &state.request.category_label {
            cat.to_ascii_uppercase()
        } else {
            "DEFAULT".to_string()
        };
        let badge_w = s((badge_label.chars().count() as i32 * 8 + 18).max(58));
        let badge_rect = UiRect::new(l.pad_x, s(50), l.pad_x + badge_w, s(70));
        let badge_color = if state.custom_dest_dir {
            CLR_SODIUM
        } else if state.request.category_label.is_some() {
            CLR_VERDIGRIS
        } else {
            CLR_BONE_500
        };
        fill_rect_solid(hdc, badge_rect, CLR_INK_800);
        draw_border(hdc, badge_rect, badge_color);
        SelectObject(hdc, font_mono_sm as _);
        draw_text(hdc, &badge_label, badge_rect, badge_color, DT_CENTER | DT_VCENTER);

        let size_text = match state.request.total_bytes {
            Some(bytes) if bytes > 0 => format_bytes(bytes),
            _ => "Size unknown".to_string(),
        };
        SelectObject(hdc, font_mono as _);
        draw_text(
            hdc,
            &size_text,
            UiRect::new(badge_rect.right + s(12), s(50), w - l.pad_x, s(70)),
            CLR_BONE_300,
            DT_LEFT | DT_VCENTER,
        );

        // FILENAME label + optional inline validation error.
        SelectObject(hdc, font_mono_sm as _);
        draw_text(
            hdc,
            "FILENAME",
            UiRect::new(l.pad_x, s(80), l.pad_x + s(90), s(96)),
            CLR_BONE_500,
            DT_LEFT | DT_VCENTER,
        );
        if let Some(err) = state.error_note {
            draw_text(
                hdc,
                err,
                UiRect::new(l.pad_x + s(94), s(80), w - l.pad_x, s(96)),
                CLR_BLOOD,
                DT_RIGHT | DT_VCENTER,
            );
        }

        // Dark filename input frame (child EDIT sits inside).
        fill_rect_solid(hdc, l.filename_box, CLR_INK_800);
        draw_border(
            hdc,
            l.filename_box,
            if state.error_note.is_some() {
                CLR_BLOOD
            } else {
                CLR_SODIUM
            },
        );

        // Locked extension pill.
        if let (Some(ext_rect), Some(ext)) = (l.ext_pill, state.locked_ext.as_deref()) {
            fill_rect_solid(hdc, ext_rect, CLR_INK_900);
            draw_border(hdc, ext_rect, CLR_INPUT_BORDER);
            SelectObject(hdc, font_mono as _);
            draw_text(hdc, ext, ext_rect, CLR_BONE_500, DT_CENTER | DT_VCENTER);
        }

        // SAVE TO label + optional RESET link.
        SelectObject(hdc, font_mono_sm as _);
        draw_text(
            hdc,
            "SAVE TO",
            UiRect::new(l.pad_x, s(146), l.pad_x + s(90), s(164)),
            CLR_BONE_500,
            DT_LEFT | DT_VCENTER,
        );
        if state.custom_dest_dir {
            let reset_hovered = state.hovered == Some(HitTarget::Reset);
            draw_text(
                hdc,
                "RESET",
                l.reset_link,
                if reset_hovered { CLR_SODIUM_HOVER } else { CLR_SODIUM },
                DT_RIGHT | DT_VCENTER,
            );
        }

        // Destination read-only box.
        fill_rect_solid(hdc, l.dest_box, CLR_INK_800);
        draw_border(hdc, l.dest_box, CLR_INPUT_BORDER);
        let dest_str = state.dest_dir.display().to_string();
        let dest_display = elide_middle(&dest_str, 46);
        SelectObject(hdc, font_mono as _);
        draw_text(
            hdc,
            &dest_display,
            UiRect::new(
                l.dest_box.left + s(10),
                l.dest_box.top,
                l.dest_box.right - s(10),
                l.dest_box.bottom,
            ),
            CLR_BONE_100,
            DT_LEFT | DT_VCENTER,
        );

        // BROWSE... button.
        let browse_hovered = state.hovered == Some(HitTarget::Browse);
        fill_rect_solid(
            hdc,
            l.browse_btn,
            if browse_hovered { CLR_INK_700 } else { CLR_INK_900 },
        );
        draw_border(
            hdc,
            l.browse_btn,
            if browse_hovered { CLR_SODIUM } else { CLR_BORDER },
        );
        SelectObject(hdc, font_mono_sm as _);
        draw_text(
            hdc,
            "BROWSE...",
            l.browse_btn,
            if browse_hovered { CLR_SODIUM } else { CLR_BONE_100 },
            DT_CENTER | DT_VCENTER,
        );

        // Auto-extract checkbox.
        fill_rect_solid(
            hdc,
            l.auto_extract_box,
            if state.auto_extract {
                CLR_SODIUM
            } else {
                CLR_INK_800
            },
        );
        draw_border(
            hdc,
            l.auto_extract_box,
            if state.auto_extract {
                CLR_SODIUM
            } else {
                CLR_BORDER
            },
        );
        if state.auto_extract {
            let b = l.auto_extract_box;
            let pen = CreatePen(PS_SOLID, s(2).max(2), CLR_INK_950);
            let old_p = SelectObject(hdc, pen as _);
            MoveToEx(hdc, b.left + s(3), b.top + b.height() / 2, std::ptr::null_mut());
            LineTo(hdc, b.left + s(6), b.bottom - s(3));
            LineTo(hdc, b.right - s(3), b.top + s(3));
            SelectObject(hdc, old_p);
            DeleteObject(pen as _);
        }
        SelectObject(hdc, font_ui as _);
        let chk_hovered = state.hovered == Some(HitTarget::AutoExtract);
        draw_text(
            hdc,
            "Auto-extract archives",
            UiRect::new(
                l.auto_extract_box.right + s(9),
                l.auto_extract_hit.top,
                l.auto_extract_hit.right + s(40),
                l.auto_extract_hit.bottom,
            ),
            if chk_hovered { CLR_BONE_100 } else { CLR_BONE_300 },
            DT_LEFT | DT_VCENTER,
        );

        // Footer hint.
        SelectObject(hdc, font_mono_sm as _);
        draw_text(
            hdc,
            "ENTER DOWNLOAD  ·  ESC CANCEL",
            UiRect::new(l.pad_x, l.footer_top, l.cancel_btn.left - s(8), h),
            CLR_BONE_500,
            DT_LEFT | DT_VCENTER,
        );

        // CANCEL button.
        let cancel_hovered = state.hovered == Some(HitTarget::Cancel);
        fill_rect_solid(
            hdc,
            l.cancel_btn,
            if cancel_hovered { CLR_INK_700 } else { CLR_INK_900 },
        );
        draw_border(
            hdc,
            l.cancel_btn,
            if cancel_hovered { CLR_BONE_300 } else { CLR_BORDER },
        );
        SelectObject(hdc, font_mono_sm as _);
        draw_text(
            hdc,
            "CANCEL",
            l.cancel_btn,
            if cancel_hovered { CLR_BONE_100 } else { CLR_BONE_300 },
            DT_CENTER | DT_VCENTER,
        );

        // DOWNLOAD primary button.
        let dl_hovered = state.hovered == Some(HitTarget::Download);
        fill_rect_solid(
            hdc,
            l.download_btn,
            if dl_hovered {
                CLR_SODIUM_HOVER
            } else {
                CLR_SODIUM
            },
        );
        SelectObject(hdc, font_ui_bold as _);
        draw_text(hdc, "Download", l.download_btn, CLR_INK_950, DT_CENTER | DT_VCENTER);

        // Outer border.
        draw_border(hdc, UiRect::new(0, 0, w, h), CLR_BORDER);

        SelectObject(hdc, old_font);
        DeleteObject(font_title as _);
        DeleteObject(font_mono as _);
        DeleteObject(font_mono_sm as _);
        DeleteObject(font_ui as _);
        DeleteObject(font_ui_bold as _);
        DeleteObject(font_close as _);

        BitBlt(hdc_screen, 0, 0, w, h, hdc, 0, 0, SRCCOPY);
        SelectObject(hdc, old_bmp);
        DeleteObject(bmp as _);
        DeleteDC(hdc);
        EndPaint(state.hwnd, &ps);
    }

    unsafe extern "system" fn dialog_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_NCCREATE => {
                let cs = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                return 1;
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                if let Some(state) = state_mut(hwnd) {
                    paint_dialog(state);
                }
                return 0;
            }
            WM_CTLCOLOREDIT => {
                if let Some(state) = state_mut(hwnd) {
                    let hdc = wparam as HDC;
                    SetTextColor(hdc, CLR_BONE_100);
                    SetBkColor(hdc, CLR_INK_800);
                    return state.edit_bg_brush as LRESULT;
                }
            }
            WM_SETCURSOR => {
                if let Some(state) = state_mut(hwnd) {
                    let cursor = match state.hovered {
                        Some(
                            HitTarget::Close
                            | HitTarget::Browse
                            | HitTarget::Reset
                            | HitTarget::AutoExtract
                            | HitTarget::Cancel
                            | HitTarget::Download,
                        ) => IDC_HAND,
                        _ => IDC_ARROW,
                    };
                    if let Some(HitTarget::HeaderDrag) | None = state.hovered {
                        // Let child EDIT show I-beam naturally.
                        if (wparam as HWND) == state.edit_hwnd && !state.edit_hwnd.is_null() {
                            return DefWindowProcW(hwnd, msg, wparam, lparam);
                        }
                    }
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
                    let next = state.layout.hit_test(x, y, state.custom_dest_dir);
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
                    let hit = state.layout.hit_test(x, y, state.custom_dest_dir);
                    if hit == Some(HitTarget::HeaderDrag) {
                        ReleaseCapture();
                        SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                        return 0;
                    }
                    state.pressed = hit;
                }
                return 0;
            }
            WM_LBUTTONUP => {
                if let Some(state) = state_mut(hwnd) {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    let hit = state.layout.hit_test(x, y, state.custom_dest_dir);
                    let pressed = state.pressed.take();
                    if let Some(target) = hit {
                        if pressed.is_none() || pressed == Some(target) {
                            match target {
                                HitTarget::Download => handle_confirm(state),
                                HitTarget::Cancel | HitTarget::Close => {
                                    state.cancel_once();
                                    DestroyWindow(hwnd);
                                }
                                HitTarget::Browse => handle_browse(state),
                                HitTarget::Reset => {
                                    state.dest_dir = state.request.default_dest_dir.clone();
                                    state.custom_dest_dir = false;
                                    InvalidateRect(hwnd, std::ptr::null(), 0);
                                }
                                HitTarget::AutoExtract => {
                                    state.auto_extract = !state.auto_extract;
                                    InvalidateRect(hwnd, std::ptr::null(), 0);
                                }
                                HitTarget::HeaderDrag => {}
                            }
                        }
                    }
                }
                return 0;
            }
            WM_APP_CONFIRM => {
                if let Some(state) = state_mut(hwnd) {
                    handle_confirm(state);
                }
                return 0;
            }
            WM_APP_CANCEL | WM_CLOSE => {
                if let Some(state) = state_mut(hwnd) {
                    state.cancel_once();
                }
                DestroyWindow(hwnd);
                return 0;
            }
            WM_DESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !ptr.is_null() {
                    let mut state = Box::from_raw(ptr);
                    state.cancel_once();
                    if !state.edit_bg_brush.is_null() {
                        DeleteObject(state.edit_bg_brush as _);
                    }
                    if !state.edit_font.is_null() {
                        DeleteObject(state.edit_font as _);
                    }
                }
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(windows)]
pub use win32::open_dialog;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editable_filename_splits_and_protects_extensions() {
        assert_eq!(
            prepare_editable_filename("clip.mp4"),
            ("clip".to_string(), Some(".mp4".to_string()))
        );
        assert_eq!(
            prepare_editable_filename("archive.tar.gz"),
            ("archive".to_string(), Some(".tar.gz".to_string()))
        );
        assert_eq!(
            prepare_editable_filename("README"),
            ("README".to_string(), None)
        );
    }

    #[test]
    fn finalize_dialog_filename_recombines_sanitizes_and_rejects_blank() {
        assert_eq!(
            finalize_dialog_filename("my_video", Some(".mp4")).as_deref(),
            Some("my_video.mp4")
        );
        // Avoids duplicating the locked extension if user typed it.
        assert_eq!(
            finalize_dialog_filename("my_video.mp4", Some(".mp4")).as_deref(),
            Some("my_video.mp4")
        );
        assert_eq!(
            finalize_dialog_filename("bad:name*here", Some(".zip")).as_deref(),
            Some("bad_name_here.zip")
        );
        assert_eq!(finalize_dialog_filename("   ", Some(".mp4")), None);
        assert_eq!(finalize_dialog_filename("...", Some(".mp4")), None);
        assert_eq!(finalize_dialog_filename(".mp4", Some(".mp4")), None);
        assert_eq!(finalize_dialog_filename("", None), None);
        assert_eq!(
            finalize_dialog_filename("notes", None).as_deref(),
            Some("notes")
        );
    }

    #[test]
    fn elide_middle_keeps_prefix_and_tail() {
        assert_eq!(elide_middle(r"C:\Short", 30), r"C:\Short");
        let long = r"C:\Users\Administrator\Downloads\VeryLongProjectFolder\Videos";
        let elided = elide_middle(long, 32);
        assert!(elided.contains("..."));
        assert!(elided.starts_with(r"C:\Users"));
        assert!(elided.ends_with("Videos"));
        assert!(elided.chars().count() <= 32);
    }

    #[test]
    fn center_dialog_rect_centers_cascades_and_clamps() {
        let work = WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let (x0, y0) = center_dialog_rect(work, (480, 292), 2, 1.0);
        assert_eq!((x0, y0), (720, 374));
        let (x1, y1) = center_dialog_rect(work, (480, 292), 3, 1.0);
        assert_eq!((x1, y1), (744, 398));

        let tiny = WorkArea {
            left: 0,
            top: 0,
            right: 400,
            bottom: 240,
        };
        let (tx, ty) = center_dialog_rect(tiny, (480, 292), 0, 1.0);
        assert_eq!((tx, ty), (8, 8));
    }

    #[test]
    fn layout_hit_testing_matches_controls_at_96_and_144_dpi() {
        for dpi in [96, 144] {
            let l = DialogLayout::for_dpi(dpi, Some(52));
            let center = |r: UiRect| ((r.left + r.right) / 2, (r.top + r.bottom) / 2);

            let (cx, cy) = center(l.close_btn);
            assert_eq!(l.hit_test(cx, cy, false), Some(HitTarget::Close));
            let (bx, by) = center(l.browse_btn);
            assert_eq!(l.hit_test(bx, by, false), Some(HitTarget::Browse));
            let (rx, ry) = center(l.reset_link);
            assert_eq!(l.hit_test(rx, ry, false), None);
            assert_eq!(l.hit_test(rx, ry, true), Some(HitTarget::Reset));
            let (ax, ay) = center(l.auto_extract_box);
            assert_eq!(l.hit_test(ax, ay, false), Some(HitTarget::AutoExtract));
            let (kx, ky) = center(l.cancel_btn);
            assert_eq!(l.hit_test(kx, ky, false), Some(HitTarget::Cancel));
            let (dx, dy) = center(l.download_btn);
            assert_eq!(l.hit_test(dx, dy, false), Some(HitTarget::Download));
            assert_eq!(l.hit_test(l.pad_x + 20, l.header_h / 2, false), Some(HitTarget::HeaderDrag));
            assert!(l.ext_pill.is_some());
        }
    }
}
