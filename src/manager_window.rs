//! Native Win32 management window for proxy profiles (add / edit / delete).
//!
//! Runs on its own thread with its own message loop. The bypass list is a
//! single multiline input box, entries separated by `;`. Owner-drawn list
//! and buttons for a light, modern look; no GUI framework, only windows-sys.

use crate::proxy::{
    ProxyProfile, default_override_input, format_override_input, parse_override_input,
    profile_error_field, profile_form_dirty, validate_profile,
};
use crate::tray_interaction::Config;
use std::{
    ffi::c_void,
    sync::{Arc, Mutex, OnceLock},
    thread,
};
use windows_sys::Win32::{
    Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DT_END_ELLIPSIS, DT_NOPREFIX,
        DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawFocusRect, DrawTextW, FillRect, HBRUSH, HDC,
        HFONT, InvalidateRect, PS_SOLID, RoundRect, SelectObject, SetBkMode, SetTextColor,
        SetWindowRgn, TRANSPARENT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{
            DRAWITEMSTRUCT, EM_SETCUEBANNER, EM_SETMARGINS, EM_SETRECT, MEASUREITEMSTRUCT,
            ODS_DISABLED, ODS_FOCUS, ODS_SELECTED,
        },
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
        Input::KeyboardAndMouse::{
            EnableWindow, GetFocus, IsWindowEnabled, SetFocus, VK_ESCAPE, VK_RETURN,
        },
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::{
            BN_CLICKED, BS_OWNERDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
            DispatchMessageW, EC_LEFTMARGIN, EC_RIGHTMARGIN, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS,
            GWLP_USERDATA, GetClientRect, GetDlgCtrlID, GetMessageW, GetSystemMetrics,
            GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDNO, IDYES,
            IsWindow, LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, LB_SETITEMHEIGHT,
            LBN_SELCHANGE, LBS_HASSTRINGS, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, LBS_OWNERDRAWFIXED,
            LoadCursorW, LoadIconW, MB_ICONWARNING, MB_YESNO, MB_YESNOCANCEL, MSG, MessageBoxW,
            PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_RESTORE, SW_SHOW,
            SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
            TranslateMessage, UnregisterClassW, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
            WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_ERASEBKGND,
            WM_KEYDOWN, WM_MEASUREITEM, WM_SETFONT, WNDCLASSW, WS_CAPTION, WS_CHILD,
            WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
        },
    },
};

const ID_LIST: usize = 1001;
const ID_NAME: usize = 1002;
const ID_SERVER: usize = 1003;
const ID_INPUT: usize = 1004;
const ID_ADD: usize = 1005;
const ID_DELETE: usize = 1006;
const ID_CLOSE: usize = 1007;
const ID_SAVE: usize = 1008;

// Design tokens: 20px window margins, 4px spacing grid, 6px corner radius.
const CLIENT_W: i32 = 720;
const MARGIN: i32 = 20;
const LIST_X: i32 = MARGIN;
const LIST_W: i32 = 196;
const LIST_Y: i32 = 44;
const PANE_W: i32 = 232; // white list pane incl. padding, separator at its edge
const FORM_X: i32 = 256;
const FORM_W: i32 = CLIENT_W - FORM_X - MARGIN;
const NAME_EDIT_Y: i32 = 114;
const SERVER_EDIT_Y: i32 = 186;
const EDIT_H: i32 = 34;
const SINGLE_EDIT_H: i32 = 20; // text-height control centered in the frame
const OVERRIDE_Y: i32 = 258;
const OVERRIDE_H: i32 = 84;
const FOOTER_Y: i32 = 416;
const CLIENT_H: i32 = FOOTER_Y + 50;
const LIST_ITEM_H: i32 = 44;
const RADIUS: i32 = 6;

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    r | (g << 8) | (b << 16)
}
const COL_BG: COLORREF = rgb(0xf7, 0xf8, 0xfa);
const COL_WHITE: COLORREF = rgb(0xff, 0xff, 0xff);
const COL_BORDER: COLORREF = rgb(0xd1, 0xd5, 0xdb);
const COL_FOCUS_GLOW: COLORREF = rgb(0xdb, 0xea, 0xfe);
const COL_TEXT: COLORREF = rgb(0x1b, 0x1f, 0x27);
const COL_MUTED: COLORREF = rgb(0x68, 0x70, 0x7d);
const COL_DISABLED: COLORREF = rgb(0xa6, 0xad, 0xb8);
const COL_ACCENT: COLORREF = rgb(0x25, 0x63, 0xeb);
const COL_ACCENT_DARK: COLORREF = rgb(0x1d, 0x4e, 0xd8);
const COL_ACCENT_DISABLED: COLORREF = rgb(0xb9, 0xc8, 0xe4);
const COL_SEL_BG: COLORREF = rgb(0xe8, 0xf0, 0xfe);
const COL_GREEN_BG: COLORREF = rgb(0xdc, 0xfc, 0xe7);
const COL_GREEN_TEXT: COLORREF = rgb(0x16, 0x65, 0x34);
const COL_RED: COLORREF = rgb(0xb9, 0x1c, 0x1c);
const COL_RED_BORDER: COLORREF = rgb(0xf0, 0xc6, 0xc6);
const COL_BTN_BORDER: COLORREF = rgb(0xcb, 0xd2, 0xdc);
const COL_DISABLED_BG: COLORREF = rgb(0xf3, 0xf4, 0xf6);
const COL_AMBER: COLORREF = rgb(0xb4, 0x53, 0x09);

type ActiveProfileFn = Box<dyn Fn(&[ProxyProfile]) -> Option<usize> + Send>;
type ProfilesChangedFn = Box<dyn Fn(Option<ProxyProfile>) + Send>;

static OPEN_WINDOW: Mutex<Option<isize>> = Mutex::new(None);

fn class_name() -> *const u16 {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| {
        "SwitchBoardProfileManager"
            .encode_utf16()
            .chain(Some(0))
            .collect()
    })
    .as_ptr()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Open the management window, or bring the existing one to the front.
pub fn open_or_focus(
    config: Arc<Mutex<Config>>,
    active_profile: ActiveProfileFn,
    on_profiles_changed: ProfilesChangedFn,
) -> Result<(), String> {
    {
        let open = OPEN_WINDOW.lock().map_err(|_| "管理窗口状态异常")?;
        if let Some(hwnd) = *open {
            let hwnd = hwnd as HWND;
            if unsafe { IsWindow(hwnd) } != 0 {
                unsafe {
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
                return Ok(());
            }
        }
    }
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    thread::Builder::new()
        .name("profile-manager".into())
        .spawn(
            move || match create_window(config, active_profile, on_profiles_changed) {
                Ok(hwnd) => {
                    if let Ok(mut open) = OPEN_WINDOW.lock() {
                        *open = Some(hwnd as isize);
                    }
                    let _ = ready_tx.send(Ok(()));
                    message_loop();
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                }
            },
        )
        .map_err(|error| format!("无法启动管理窗口线程：{error}"))?;
    ready_rx
        .recv()
        .map_err(|_| "管理窗口线程在初始化完成前已退出".to_string())?
}

fn message_loop() {
    unsafe {
        let mut msg = MSG::default();
        loop {
            let result = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if result <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

struct ManagerState {
    config: Arc<Mutex<Config>>,
    active_profile: ActiveProfileFn,
    on_profiles_changed: ProfilesChangedFn,
    /// Working copy; only written back to shared config + file on save/delete.
    profiles: Vec<ProxyProfile>,
    selected: Option<usize>,
    is_new: bool,
    /// Profile selected before entering the new-profile form, so 取消 can
    /// return to it (`None` = was the empty state).
    previous_selected: Option<usize>,
    /// After editing the active profile, the registry still holds the old
    /// values until the tray thread applies the new ones; show 使用中 on the
    /// edited profile in the meantime.
    optimistic_active: Option<usize>,
    dirty: bool,
    suppress_change: bool,
    dpi: u32,
    font: HFONT,
    small_font: HFONT,
    label_font: HFONT,
    title_font: HFONT,
    bg_brush: HBRUSH,
    white_brush: HBRUSH,
    disabled_brush: HBRUSH,
    footer_y: i32,
    hwnd: HWND,
    list: HWND,
    title: HWND,
    desc: HWND,
    list_label: HWND,
    name_edit: HWND,
    server_edit: HWND,
    override_edit: HWND,
    error: HWND,
    dirty_label: HWND,
    hint: HWND,
    add_button: HWND,
    delete_button: HWND,
    close_button: HWND,
    save_button: HWND,
}

impl ManagerState {
    fn scale(&self, value: i32) -> i32 {
        value * self.dpi as i32 / 96
    }

    fn form_enabled(&self) -> bool {
        self.is_new || self.selected.is_some()
    }
}

fn create_window(
    config: Arc<Mutex<Config>>,
    active_profile: ActiveProfileFn,
    on_profiles_changed: ProfilesChangedFn,
) -> Result<HWND, String> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let dpi = {
            let dpi = GetDpiForSystem();
            if dpi == 0 { 96 } else { dpi }
        };
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            // Resource group 1 is the application icon (switchboard.rc).
            #[allow(clippy::manual_dangling_ptr)] // MAKEINTRESOURCE(1)
            hIcon: LoadIconW(instance, 1usize as *const u16),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: CreateSolidBrush(COL_BG),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name(),
        };
        // Re-registering after a previous window closed is harmless; a zero
        // return here only matters if CreateWindowExW then fails.
        RegisterClassW(&class);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: CLIENT_W * dpi as i32 / 96,
            bottom: CLIENT_H * dpi as i32 / 96,
        };
        AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let x = (GetSystemMetrics(SM_CXSCREEN) - width).max(0) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - height).max(0) / 2;
        let title = wide("SwitchBoard — 代理配置");
        let hwnd = CreateWindowExW(
            0,
            class_name(),
            title.as_ptr(),
            style,
            x,
            y,
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!(
                "无法创建管理窗口：{}",
                std::io::Error::last_os_error()
            ));
        }

        let profiles = config
            .lock()
            .map(|config| config.proxy.profiles.clone())
            .unwrap_or_default();
        let font = make_font(dpi, 13, 400);
        let small_font = make_font(dpi, 12, 400);
        let label_font = make_font(dpi, 12, 600);
        let title_font = make_font(dpi, 16, 600);
        let mut state = Box::new(ManagerState {
            config,
            active_profile,
            on_profiles_changed,
            profiles,
            selected: None,
            is_new: false,
            previous_selected: None,
            optimistic_active: None,
            dirty: false,
            suppress_change: false,
            dpi,
            font,
            small_font,
            label_font,
            title_font,
            bg_brush: CreateSolidBrush(COL_BG),
            white_brush: CreateSolidBrush(COL_WHITE),
            disabled_brush: CreateSolidBrush(COL_DISABLED_BG),
            footer_y: FOOTER_Y,
            hwnd,
            list: std::ptr::null_mut(),
            title: std::ptr::null_mut(),
            desc: std::ptr::null_mut(),
            list_label: std::ptr::null_mut(),
            name_edit: std::ptr::null_mut(),
            server_edit: std::ptr::null_mut(),
            override_edit: std::ptr::null_mut(),
            error: std::ptr::null_mut(),
            dirty_label: std::ptr::null_mut(),
            hint: std::ptr::null_mut(),
            add_button: std::ptr::null_mut(),
            delete_button: std::ptr::null_mut(),
            close_button: std::ptr::null_mut(),
            save_button: std::ptr::null_mut(),
        });
        build_controls(&mut state, instance);
        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        for edit in [
            state_ptr.as_ref().unwrap().name_edit,
            state_ptr.as_ref().unwrap().server_edit,
            state_ptr.as_ref().unwrap().override_edit,
        ] {
            SetWindowSubclass(edit, Some(edit_subclass), 2, hwnd as usize);
        }
        let state = &mut *state_ptr;
        refresh_list(state);
        let initial = (state.active_profile)(&state.profiles)
            .filter(|index| *index < state.profiles.len())
            .or(if state.profiles.is_empty() {
                None
            } else {
                Some(0)
            });
        match initial {
            Some(index) => select_profile(state, index),
            None => fill_form(state),
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        Ok(hwnd)
    }
}

fn make_font(dpi: u32, px: i32, weight: i32) -> HFONT {
    let face = wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            -(px * dpi as i32 / 96),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            face.as_ptr(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn create_control(
    state: &ManagerState,
    instance: *mut c_void,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
) -> HWND {
    let class_w = wide(class);
    let text_w = wide(text);
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            text_w.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            state.scale(x),
            state.scale(y),
            state.scale(w),
            state.scale(h),
            state.hwnd,
            id as HMENU,
            instance,
            std::ptr::null(),
        );
        if !hwnd.is_null() {
            SendMessageW(hwnd, WM_SETFONT, state.font as WPARAM, 1);
        }
        hwnd
    }
}

fn set_font(hwnd: HWND, font: HFONT) {
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1);
    }
}

/// Clip a control to rounded corners matching the parent-drawn frame.
fn round_clip(state: &ManagerState, hwnd: HWND, w: i32, h: i32) {
    unsafe {
        let rgn = CreateRoundRectRgn(
            0,
            0,
            state.scale(w) + 1,
            state.scale(h) + 1,
            state.scale(RADIUS * 2),
            state.scale(RADIUS * 2),
        );
        // The system owns the region after a successful call.
        SetWindowRgn(hwnd, rgn, 1);
    }
}

/// Padding + rounded clip for a borderless edit inset in its frame.
/// `frame_w`/`frame_h` are the logical frame size; the edit is 1px inset.
fn style_edit(state: &ManagerState, hwnd: HWND, frame_w: i32, frame_h: i32, multiline: bool) {
    if multiline {
        round_clip(state, hwnd, frame_w - 2, frame_h - 2);
    }
    let pad = state.scale(if multiline { 8 } else { 10 });
    unsafe {
        SendMessageW(
            hwnd,
            EM_SETMARGINS,
            (EC_LEFTMARGIN | EC_RIGHTMARGIN) as WPARAM,
            (pad | (pad << 16)) as LPARAM,
        );
        // Top padding for the multiline box. Single-line EDITs ignore the
        // formatting rect's top, so they are centered by control geometry
        // instead (SINGLE_EDIT_H tall, centered in the frame).
        if multiline {
            let rect = RECT {
                left: 0,
                top: state.scale(6),
                right: state.scale(frame_w - 2),
                bottom: state.scale(frame_h - 2 - 6),
            };
            SendMessageW(hwnd, EM_SETRECT, 0, &rect as *const RECT as LPARAM);
        }
    }
}

/// Frame rect (logical) for each edit, for painting and focus invalidation.
fn edit_frame(id: usize) -> Option<(i32, i32)> {
    match id {
        ID_NAME => Some((NAME_EDIT_Y, EDIT_H)),
        ID_SERVER => Some((SERVER_EDIT_Y, EDIT_H)),
        ID_INPUT => Some((OVERRIDE_Y, OVERRIDE_H)),
        _ => None,
    }
}

fn invalidate_edit_frame(state: &ManagerState, id: usize) {
    if let Some((y, h)) = edit_frame(id) {
        let rect = RECT {
            left: state.scale(FORM_X - 3),
            top: state.scale(y - 3),
            right: state.scale(FORM_X + FORM_W + 3),
            bottom: state.scale(y + h + 3),
        };
        unsafe {
            InvalidateRect(state.hwnd, &rect, 1);
        }
    }
}

fn build_controls(state: &mut ManagerState, instance: *mut c_void) {
    // Borderless edits inset inside parent-drawn rounded frames (see
    // paint_background / style_edit). ES_AUTOHSCROLL for the single-line ones.
    let edit_style = WS_TABSTOP | 0x0080;
    let owner_draw = WS_TABSTOP | BS_OWNERDRAW as u32;
    state.list_label = create_control(
        state,
        instance,
        "STATIC",
        "代理配置",
        0,
        LIST_X,
        20,
        LIST_W,
        18,
        0,
    );
    set_font(state.list_label, state.label_font);
    state.list = create_control(
        state,
        instance,
        "LISTBOX",
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | LBS_NOTIFY as u32
            | LBS_OWNERDRAWFIXED as u32
            | LBS_HASSTRINGS as u32
            | LBS_NOINTEGRALHEIGHT as u32,
        LIST_X + 1,
        LIST_Y + 1,
        LIST_W - 2,
        FOOTER_Y - 12 - LIST_Y - 16 - 2,
        ID_LIST,
    );
    unsafe {
        SendMessageW(
            state.list,
            LB_SETITEMHEIGHT,
            0,
            state.scale(LIST_ITEM_H) as LPARAM,
        );
    }
    round_clip(
        state,
        state.list,
        LIST_W - 2,
        FOOTER_Y - 12 - LIST_Y - 16 - 2,
    );
    state.title = create_control(
        state,
        instance,
        "STATIC",
        "编辑配置",
        0,
        FORM_X,
        16,
        200,
        24,
        0,
    );
    set_font(state.title, state.title_font);
    state.desc = create_control(
        state,
        instance,
        "STATIC",
        "保存后写入 config.toml 并刷新托盘菜单。编辑当前正在用的配置且代理开着时，保存后立即按新地址生效。",
        0,
        FORM_X,
        46,
        FORM_W,
        32,
        0,
    );
    set_font(state.desc, state.small_font);
    let name_label = create_control(state, instance, "STATIC", "名称", 0, FORM_X, 90, 200, 18, 0);
    set_font(name_label, state.label_font);
    state.name_edit = create_control(
        state,
        instance,
        "EDIT",
        "",
        edit_style,
        FORM_X + 1,
        NAME_EDIT_Y + (EDIT_H - SINGLE_EDIT_H) / 2,
        FORM_W - 2,
        SINGLE_EDIT_H,
        ID_NAME,
    );
    style_edit(state, state.name_edit, FORM_W, EDIT_H, false);
    let server_label = create_control(
        state,
        instance,
        "STATIC",
        "代理地址",
        0,
        FORM_X,
        162,
        200,
        18,
        0,
    );
    set_font(server_label, state.label_font);
    state.server_edit = create_control(
        state,
        instance,
        "EDIT",
        "",
        edit_style,
        FORM_X + 1,
        SERVER_EDIT_Y + (EDIT_H - SINGLE_EDIT_H) / 2,
        FORM_W - 2,
        SINGLE_EDIT_H,
        ID_SERVER,
    );
    style_edit(state, state.server_edit, FORM_W, EDIT_H, false);
    let override_label = create_control(
        state,
        instance,
        "STATIC",
        "不使用代理的地址（可选）",
        0,
        FORM_X,
        234,
        300,
        18,
        0,
    );
    set_font(override_label, state.label_font);
    // ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN: wrap, scroll, Enter = newline.
    state.override_edit = create_control(
        state,
        instance,
        "EDIT",
        "",
        WS_TABSTOP | WS_VSCROLL | 0x0004 | 0x0040 | 0x1000,
        FORM_X + 1,
        OVERRIDE_Y + 1,
        FORM_W - 2,
        OVERRIDE_H - 2,
        ID_INPUT,
    );
    style_edit(state, state.override_edit, FORM_W, OVERRIDE_H, true);
    let cue = wide("例如 <local>; localhost; *.local");
    unsafe {
        SendMessageW(
            state.override_edit,
            EM_SETCUEBANNER,
            1,
            cue.as_ptr() as LPARAM,
        );
    }
    state.hint = create_control(
        state,
        instance,
        "STATIC",
        "用英文分号 ; 分隔多条，支持 * 通配；<local> 表示本地地址直连。新增时预填常用四条，可删改。",
        0,
        FORM_X,
        OVERRIDE_Y + OVERRIDE_H + 8,
        FORM_W,
        32,
        0,
    );
    set_font(state.hint, state.small_font);
    state.error = create_control(
        state,
        instance,
        "STATIC",
        "",
        0,
        FORM_X,
        OVERRIDE_Y + OVERRIDE_H + 44,
        FORM_W,
        16,
        0,
    );
    set_font(state.error, state.small_font);
    state.add_button = create_control(
        state,
        instance,
        "BUTTON",
        "＋ 新增",
        owner_draw,
        LIST_X,
        FOOTER_Y,
        88,
        34,
        ID_ADD,
    );
    state.delete_button = create_control(
        state,
        instance,
        "BUTTON",
        "删除",
        owner_draw,
        LIST_X + 96,
        FOOTER_Y,
        76,
        34,
        ID_DELETE,
    );
    state.dirty_label = create_control(
        state,
        instance,
        "STATIC",
        "",
        0,
        LIST_X + 180,
        FOOTER_Y + 8,
        120,
        18,
        0,
    );
    set_font(state.dirty_label, state.small_font);
    state.close_button = create_control(
        state,
        instance,
        "BUTTON",
        "关闭",
        owner_draw,
        CLIENT_W - MARGIN - 184,
        FOOTER_Y,
        84,
        34,
        ID_CLOSE,
    );
    state.save_button = create_control(
        state,
        instance,
        "BUTTON",
        "保存",
        owner_draw,
        CLIENT_W - MARGIN - 92,
        FOOTER_Y,
        92,
        34,
        ID_SAVE,
    );
    set_font(state.save_button, state.label_font);
}

fn set_text(hwnd: HWND, text: &str) {
    let text_w = wide(text);
    unsafe {
        SetWindowTextW(hwnd, text_w.as_ptr());
    }
}

fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
    }
}

fn set_error(state: &ManagerState, message: Option<&str>) {
    set_text(state.error, message.unwrap_or(""));
}

fn set_dirty(state: &mut ManagerState, dirty: bool) {
    state.dirty = dirty;
    set_text(state.dirty_label, if dirty { "● 未保存的修改" } else { "" });
    // 保存 is only usable with unsaved changes.
    unsafe {
        EnableWindow(state.save_button, i32::from(state.form_enabled() && dirty));
    }
}

/// Saved values the form is compared against: the selected profile, or for
/// a new profile empty fields plus the pre-filled default bypass list.
fn form_baseline(state: &ManagerState) -> Option<ProxyProfile> {
    if state.is_new {
        Some(ProxyProfile {
            name: String::new(),
            server: String::new(),
            override_list: parse_override_input(&default_override_input()).unwrap_or_default(),
        })
    } else {
        state
            .selected
            .and_then(|index| state.profiles.get(index).cloned())
    }
}

/// Recompute dirty by content comparison, so editing back to the original
/// values restores the clean state (and disables 保存 again).
fn update_dirty(state: &mut ManagerState) {
    let dirty = match form_baseline(state) {
        Some(baseline) => profile_form_dirty(
            &get_text(state.name_edit),
            &get_text(state.server_edit),
            &get_text(state.override_edit),
            &baseline,
        ),
        None => false,
    };
    set_dirty(state, dirty);
}

fn refresh_list(state: &mut ManagerState) {
    unsafe {
        SendMessageW(state.list, LB_RESETCONTENT, 0, 0);
    }
    if state.profiles.is_empty() {
        let text = wide("（还没有代理配置）");
        unsafe {
            SendMessageW(state.list, LB_ADDSTRING, 0, text.as_ptr() as LPARAM);
            SendMessageW(state.list, LB_SETCURSEL, usize::MAX, 0);
        }
        return;
    }
    let active = state
        .optimistic_active
        .or_else(|| (state.active_profile)(&state.profiles));
    for (index, profile) in state.profiles.iter().enumerate() {
        let suffix = if active == Some(index) {
            "（使用中）"
        } else {
            ""
        };
        let text = wide(&format!("{}{suffix} — {}", profile.name, profile.server));
        unsafe {
            SendMessageW(state.list, LB_ADDSTRING, 0, text.as_ptr() as LPARAM);
        }
    }
    let cursel = state
        .selected
        .filter(|_| !state.is_new)
        .map(|index| index as WPARAM)
        .unwrap_or(usize::MAX);
    unsafe {
        SendMessageW(state.list, LB_SETCURSEL, cursel, 0);
    }
    unsafe {
        InvalidateRect(state.list, std::ptr::null(), 1);
    }
}

fn fill_form(state: &mut ManagerState) {
    state.suppress_change = true;
    let profile = if state.is_new {
        None
    } else {
        state
            .selected
            .and_then(|index| state.profiles.get(index).cloned())
    };
    set_text(
        state.title,
        if state.is_new {
            "新增配置"
        } else if state.selected.is_some() {
            "编辑配置"
        } else {
            "暂无配置"
        },
    );
    set_text(
        state.name_edit,
        profile.as_ref().map(|p| p.name.as_str()).unwrap_or(""),
    );
    set_text(
        state.server_edit,
        profile.as_ref().map(|p| p.server.as_str()).unwrap_or(""),
    );
    set_text(
        state.override_edit,
        &if state.is_new {
            default_override_input()
        } else if let Some(profile) = &profile {
            format_override_input(&profile.override_list)
        } else {
            String::new()
        },
    );
    let enabled = state.form_enabled();
    unsafe {
        for hwnd in [state.name_edit, state.server_edit, state.override_edit] {
            EnableWindow(hwnd, i32::from(enabled));
        }
    }
    // One button slot: 删除 while editing, 取消 while adding.
    set_text(
        state.delete_button,
        if state.is_new { "取消" } else { "删除" },
    );
    unsafe {
        EnableWindow(
            state.delete_button,
            i32::from(state.is_new || state.selected.is_some()),
        );
        InvalidateRect(state.delete_button, std::ptr::null(), 1);
    }
    set_error(state, None);
    set_dirty(state, false);
    state.suppress_change = false;
    unsafe {
        InvalidateRect(state.hwnd, std::ptr::null(), 1);
    }
}

fn select_profile(state: &mut ManagerState, index: usize) {
    state.optimistic_active = None;
    state.selected = Some(index);
    state.is_new = false;
    state.previous_selected = None;
    refresh_list(state);
    fill_form(state);
}

/// Write the working profiles into shared config + config.toml.
/// On failure the caller restores its snapshot of the working copy.
fn persist(state: &ManagerState) -> Result<(), String> {
    let mut config = state
        .config
        .lock()
        .map_err(|_| "配置状态异常".to_string())?;
    let backup = config.proxy.profiles.clone();
    config.proxy.profiles = state.profiles.clone();
    if let Err(error) = config.save() {
        config.proxy.profiles = backup;
        return Err(error);
    }
    Ok(())
}

/// Save the form. Returns false (staying on the form, error shown, focus on
/// the offending field) when validation or persisting fails.
fn on_save(state: &mut ManagerState) -> bool {
    if !state.form_enabled() || !state.dirty {
        return true;
    }
    let override_list = match parse_override_input(&get_text(state.override_edit)) {
        Ok(list) => list,
        Err(error) => {
            set_error(state, Some(&error));
            focus_error_field(state, &error);
            return false;
        }
    };
    let candidate = ProxyProfile {
        name: get_text(state.name_edit).trim().to_string(),
        server: get_text(state.server_edit).trim().to_string(),
        override_list,
    };
    let others: Vec<ProxyProfile> = state
        .profiles
        .iter()
        .enumerate()
        .filter(|(index, _)| state.is_new || Some(*index) != state.selected)
        .map(|(_, profile)| profile.clone())
        .collect();
    if let Err(error) = validate_profile(&candidate, &others) {
        set_error(state, Some(&error));
        focus_error_field(state, &error);
        return false;
    }
    let was_active = !state.is_new
        && state.selected.is_some()
        && (state.active_profile)(&state.profiles) == state.selected;
    let snapshot = state.profiles.clone();
    let index = if state.is_new {
        state.profiles.push(candidate.clone());
        state.profiles.len() - 1
    } else {
        let index = state.selected.unwrap_or(0);
        state.profiles[index] = candidate.clone();
        index
    };
    if let Err(error) = persist(state) {
        state.profiles = snapshot;
        set_error(state, Some(&error));
        return false;
    }
    state.is_new = false;
    state.selected = Some(index);
    state.previous_selected = None;
    state.optimistic_active = was_active.then_some(index);
    refresh_list(state);
    fill_form(state);
    (state.on_profiles_changed)(was_active.then_some(candidate));
    true
}

fn focus_error_field(state: &ManagerState, error: &str) {
    let hwnd = match profile_error_field(error) {
        "server" => state.server_edit,
        "override" => state.override_edit,
        _ => state.name_edit,
    };
    unsafe {
        SetFocus(hwnd);
    }
}

/// Outcome of the leave confirmation: proceed with the pending action
/// (noting whether the form was saved first), or stay on the form.
enum Leave {
    Proceed { saved: bool },
    Stay,
}

/// Any action that would discard unsaved changes asks first: 保存 (only
/// proceeds if the save succeeds), 不保存 (discard), or 取消 (stay).
fn confirm_leave(state: &mut ManagerState) -> Leave {
    if !state.dirty {
        return Leave::Proceed { saved: false };
    }
    let message = wide(
        "有未保存的修改，保存吗？\n\n是 = 保存后继续\n否 = 不保存，丢弃修改\n取消 = 留在当前表单",
    );
    let caption = wide("未保存的修改");
    let answer = unsafe {
        MessageBoxW(
            state.hwnd,
            message.as_ptr(),
            caption.as_ptr(),
            MB_YESNOCANCEL | MB_ICONWARNING,
        )
    };
    match answer {
        IDYES => {
            if on_save(state) {
                Leave::Proceed { saved: true }
            } else {
                Leave::Stay
            }
        }
        IDNO => Leave::Proceed { saved: false },
        _ => Leave::Stay,
    }
}

/// 关闭 button, window × and Esc all funnel here.
fn request_close(state: &mut ManagerState) {
    if let Leave::Proceed { .. } = confirm_leave(state) {
        unsafe {
            DestroyWindow(state.hwnd);
        }
    }
}

fn on_delete(state: &mut ManagerState) {
    let Some(index) = state.selected.filter(|_| !state.is_new) else {
        return;
    };
    let Some(profile) = state.profiles.get(index).cloned() else {
        return;
    };
    let was_active = (state.active_profile)(&state.profiles) == Some(index);
    let mut message = if was_active {
        format!(
            "确定删除「{}」吗？它正是当前配置，删除后代理状态保持不变，菜单里会显示为「自定义」。",
            profile.name
        )
    } else {
        format!(
            "确定删除「{}」（{}）吗？此操作不可撤销。",
            profile.name, profile.server
        )
    };
    if state.dirty {
        message.push_str("\n\n当前表单有未保存的修改，删除后这些修改也会被丢弃。");
    }
    let message_w = wide(&message);
    let caption_w = wide("删除这组配置？");
    let answer = unsafe {
        MessageBoxW(
            state.hwnd,
            message_w.as_ptr(),
            caption_w.as_ptr(),
            MB_YESNO | MB_ICONWARNING,
        )
    };
    if answer != IDYES {
        return;
    }
    let snapshot = state.profiles.clone();
    state.profiles.remove(index);
    if let Err(error) = persist(state) {
        state.profiles = snapshot;
        set_error(state, Some(&error));
        return;
    }
    state.optimistic_active = None;
    state.previous_selected = None;
    state.selected = if state.profiles.is_empty() {
        None
    } else {
        Some(index.min(state.profiles.len() - 1))
    };
    refresh_list(state);
    fill_form(state);
    // Deleting never touches the registry; the tray just refreshes its menu.
    (state.on_profiles_changed)(None);
}

fn on_add(state: &mut ManagerState) {
    if state.is_new {
        // Already adding: just refocus, keep whatever was typed.
        unsafe {
            SetFocus(state.name_edit);
        }
        return;
    }
    if let Leave::Stay = confirm_leave(state) {
        return;
    }
    state.previous_selected = state.selected;
    state.optimistic_active = None;
    state.is_new = true;
    unsafe {
        SendMessageW(state.list, LB_SETCURSEL, usize::MAX, 0);
    }
    fill_form(state);
    unsafe {
        SetFocus(state.name_edit);
    }
}

/// 取消 in the new-profile form: back to the profile selected before
/// entering it, or the empty state if there was none. If the user chose
/// 保存 in the leave confirmation, the new profile is already saved and
/// selected, so stay on it.
fn on_cancel_new(state: &mut ManagerState) {
    match confirm_leave(state) {
        Leave::Stay => {}
        Leave::Proceed { saved: true } => {
            state.previous_selected = None;
        }
        Leave::Proceed { saved: false } => {
            state.is_new = false;
            state.optimistic_active = None;
            state.selected = state
                .previous_selected
                .filter(|index| *index < state.profiles.len());
            state.previous_selected = None;
            refresh_list(state);
            fill_form(state);
        }
    }
}

fn fill_round(dc: HDC, rect: &RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    fill_round_w(dc, rect, radius, fill, border, 1);
}

fn fill_round_w(
    dc: HDC,
    rect: &RECT,
    radius: i32,
    fill: COLORREF,
    border: COLORREF,
    pen_width: i32,
) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, pen_width.max(1), border);
        let old_brush = SelectObject(dc, brush);
        let old_pen = SelectObject(dc, pen);
        RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius,
            radius,
        );
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}

fn fill_rect_color(dc: HDC, rect: &RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, rect, brush);
        DeleteObject(brush);
    }
}

fn draw_text(dc: HDC, font: HFONT, color: COLORREF, text: &str, rect: &mut RECT, format: u32) {
    let text_w: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let previous = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(dc, text_w.as_ptr(), text_w.len() as i32, rect, format);
        SelectObject(dc, previous);
    }
}

fn draw_button(state: &ManagerState, dis: &DRAWITEMSTRUCT) {
    let id = dis.CtlID as usize;
    let rect = dis.rcItem;
    let dc = dis.hDC;
    let pressed = dis.itemState & ODS_SELECTED != 0;
    let disabled =
        dis.itemState & ODS_DISABLED != 0 || unsafe { IsWindowEnabled(dis.hwndItem) } == 0;
    let (fill, border, text_color, font) = match id {
        ID_SAVE if disabled => (
            COL_ACCENT_DISABLED,
            COL_ACCENT_DISABLED,
            COL_WHITE,
            state.label_font,
        ),
        ID_SAVE if pressed => (
            COL_ACCENT_DARK,
            COL_ACCENT_DARK,
            COL_WHITE,
            state.label_font,
        ),
        ID_SAVE => (COL_ACCENT, COL_ACCENT, COL_WHITE, state.label_font),
        ID_DELETE if state.is_new && disabled => (COL_WHITE, COL_BORDER, COL_DISABLED, state.font),
        ID_DELETE if state.is_new && pressed => (COL_SEL_BG, COL_BTN_BORDER, COL_TEXT, state.font),
        ID_DELETE if state.is_new => (COL_WHITE, COL_BTN_BORDER, COL_TEXT, state.font),
        ID_DELETE if disabled => (COL_WHITE, COL_BORDER, COL_DISABLED, state.font),
        ID_DELETE if pressed => (COL_DISABLED_BG, COL_RED_BORDER, COL_RED, state.font),
        ID_DELETE => (COL_WHITE, COL_RED_BORDER, COL_RED, state.font),
        _ if disabled => (COL_WHITE, COL_BORDER, COL_DISABLED, state.font),
        _ if pressed => (COL_SEL_BG, COL_BTN_BORDER, COL_TEXT, state.font),
        _ => (COL_WHITE, COL_BTN_BORDER, COL_TEXT, state.font),
    };
    fill_round(dc, &rect, state.scale(RADIUS * 2), fill, border);
    let mut text_rect = rect;
    draw_text(
        dc,
        font,
        text_color,
        &get_text(dis.hwndItem),
        &mut text_rect,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | 0x0001, // DT_CENTER
    );
    if dis.itemState & ODS_FOCUS != 0 && !disabled {
        let focus = RECT {
            left: rect.left + state.scale(3),
            top: rect.top + state.scale(3),
            right: rect.right - state.scale(3),
            bottom: rect.bottom - state.scale(3),
        };
        unsafe {
            DrawFocusRect(dc, &focus);
        }
    }
}

fn draw_list_item(state: &ManagerState, dis: &DRAWITEMSTRUCT) {
    let dc = dis.hDC;
    let rect = dis.rcItem;
    let selected = dis.itemState & ODS_SELECTED != 0;
    fill_rect_color(dc, &rect, COL_WHITE);
    let s = |v: i32| state.scale(v);
    if selected {
        let item = RECT {
            left: rect.left + s(4),
            top: rect.top + s(2),
            right: rect.right - s(4),
            bottom: rect.bottom - s(2),
        };
        fill_round(dc, &item, s(RADIUS * 2), COL_SEL_BG, COL_SEL_BG);
        let bar = RECT {
            left: rect.left + s(4),
            top: rect.top + s(8),
            right: rect.left + s(7),
            bottom: rect.bottom - s(8),
        };
        fill_round(dc, &bar, s(3), COL_ACCENT, COL_ACCENT);
    }
    let index = dis.itemID as usize;
    let Some(profile) = state.profiles.get(index) else {
        let mut text_rect = RECT {
            left: rect.left + s(12),
            right: rect.right - s(8),
            ..rect
        };
        draw_text(
            dc,
            state.small_font,
            COL_MUTED,
            "（还没有代理配置）",
            &mut text_rect,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        return;
    };
    let active = state
        .optimistic_active
        .or_else(|| (state.active_profile)(&state.profiles));
    let badge_w = if active == Some(index) { s(52) } else { 0 };
    let mut name_rect = RECT {
        left: rect.left + s(12),
        top: rect.top + s(5),
        right: rect.right - s(8) - badge_w,
        bottom: rect.top + s(24),
    };
    draw_text(
        dc,
        state.label_font,
        COL_TEXT,
        &profile.name,
        &mut name_rect,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    if active == Some(index) {
        let badge = RECT {
            left: rect.right - s(56),
            top: rect.top + s(7),
            right: rect.right - s(8),
            bottom: rect.top + s(25),
        };
        fill_round(dc, &badge, s(18), COL_GREEN_BG, COL_GREEN_BG);
        let mut badge_text = badge;
        draw_text(
            dc,
            state.small_font,
            COL_GREEN_TEXT,
            "使用中",
            &mut badge_text,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | 0x0001, // DT_CENTER
        );
    }
    let mut server_rect = RECT {
        left: rect.left + s(12),
        top: rect.top + s(24),
        right: rect.right - s(8),
        bottom: rect.bottom - s(4),
    };
    draw_text(
        dc,
        state.small_font,
        COL_MUTED,
        &profile.server,
        &mut server_rect,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    if dis.itemState & ODS_FOCUS != 0 {
        let focus = RECT {
            left: rect.left + s(2),
            top: rect.top + s(2),
            right: rect.right - s(2),
            bottom: rect.bottom - s(2),
        };
        unsafe {
            DrawFocusRect(dc, &focus);
        }
    }
}

fn paint_background(state: &ManagerState, dc: HDC) {
    let mut client = RECT::default();
    unsafe {
        GetClientRect(state.hwnd, &mut client);
    }
    fill_rect_color(dc, &client, COL_BG);
    let footer_top = state.scale(state.footer_y - 12);
    let pane = RECT {
        left: 0,
        top: 0,
        right: state.scale(PANE_W),
        bottom: footer_top,
    };
    fill_rect_color(dc, &pane, COL_WHITE);
    let footer = RECT {
        left: 0,
        top: footer_top,
        right: client.right,
        bottom: client.bottom,
    };
    fill_rect_color(dc, &footer, COL_WHITE);
    let vline = RECT {
        left: state.scale(PANE_W),
        top: 0,
        right: state.scale(PANE_W) + 1,
        bottom: footer_top,
    };
    fill_rect_color(dc, &vline, COL_BORDER);
    let hline = RECT {
        left: 0,
        top: footer_top,
        right: client.right,
        bottom: footer_top + 1,
    };
    fill_rect_color(dc, &hline, COL_BORDER);
    // Rounded frames behind the borderless list / edits.
    draw_frame(
        state,
        dc,
        state.list,
        LIST_X,
        LIST_Y,
        LIST_W,
        FOOTER_Y - 12 - LIST_Y - 16,
        false,
    );
    for (edit, y, h) in [
        (state.name_edit, NAME_EDIT_Y, EDIT_H),
        (state.server_edit, SERVER_EDIT_Y, EDIT_H),
        (state.override_edit, OVERRIDE_Y, OVERRIDE_H),
    ] {
        draw_frame(state, dc, edit, FORM_X, y, FORM_W, h, true);
    }
}

/// White rounded frame with hairline border; accent border + soft glow when
/// the inset edit has focus, muted fill when disabled.
#[allow(clippy::too_many_arguments)]
fn draw_frame(
    state: &ManagerState,
    dc: HDC,
    control: HWND,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    focusable: bool,
) {
    let s = |v: i32| state.scale(v);
    let focused = focusable && unsafe { GetFocus() } == control;
    let enabled = unsafe { IsWindowEnabled(control) } != 0;
    if focused {
        let glow = RECT {
            left: s(x - 2),
            top: s(y - 2),
            right: s(x + w + 2),
            bottom: s(y + h + 2),
        };
        fill_round(
            dc,
            &glow,
            s((RADIUS + 2) * 2),
            COL_FOCUS_GLOW,
            COL_FOCUS_GLOW,
        );
    }
    let frame = RECT {
        left: s(x),
        top: s(y),
        right: s(x + w),
        bottom: s(y + h),
    };
    let fill = if enabled { COL_WHITE } else { COL_DISABLED_BG };
    let border = if focused { COL_ACCENT } else { COL_BORDER };
    fill_round_w(
        dc,
        &frame,
        s(RADIUS * 2),
        fill,
        border,
        if focused { s(1).max(1) } else { 1 },
    );
}

fn state_from(hwnd: HWND) -> Option<&'static mut ManagerState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ManagerState;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let Some(state) = state_from(hwnd) else {
                return 0;
            };
            let id = wparam & 0xffff;
            let notify = (wparam >> 16) as u32;
            match id {
                ID_LIST if notify == LBN_SELCHANGE => {
                    let index = unsafe { SendMessageW(state.list, LB_GETCURSEL, 0, 0) };
                    if index >= 0 && (index as usize) < state.profiles.len() {
                        let target = index as usize;
                        if state.is_new || state.selected != Some(target) {
                            // Restore the old selection before asking, so a
                            // cancelled switch shows no visual jump. Saving
                            // first may refresh the list, but existing
                            // indices stay put, so target remains valid.
                            let restore = if state.is_new {
                                usize::MAX
                            } else {
                                state.selected.map(|i| i as WPARAM).unwrap_or(usize::MAX)
                            };
                            unsafe {
                                SendMessageW(state.list, LB_SETCURSEL, restore, 0);
                            }
                            if let Leave::Proceed { .. } = confirm_leave(state) {
                                select_profile(state, target);
                            }
                        }
                    } else {
                        // Placeholder row in the empty state: not selectable.
                        unsafe {
                            SendMessageW(state.list, LB_SETCURSEL, usize::MAX, 0);
                        }
                    }
                }
                ID_NAME | ID_SERVER | ID_INPUT if notify == EN_CHANGE => {
                    if !state.suppress_change {
                        update_dirty(state);
                    }
                }
                ID_NAME | ID_SERVER | ID_INPUT
                    if notify == EN_SETFOCUS || notify == EN_KILLFOCUS =>
                {
                    invalidate_edit_frame(state, id);
                }
                ID_ADD if notify == BN_CLICKED => on_add(state),
                ID_DELETE if notify == BN_CLICKED => {
                    if state.is_new {
                        on_cancel_new(state);
                    } else {
                        on_delete(state);
                    }
                }
                ID_SAVE if notify == BN_CLICKED => {
                    on_save(state);
                }
                ID_CLOSE if notify == BN_CLICKED => request_close(state),
                _ => {}
            }
            0
        }
        WM_DRAWITEM => {
            if let Some(state) = state_from(hwnd) {
                let dis = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
                if dis.CtlID as usize == ID_LIST {
                    draw_list_item(state, dis);
                } else {
                    draw_button(state, dis);
                }
                return 1;
            }
            0
        }
        WM_MEASUREITEM => {
            if let Some(state) = state_from(hwnd) {
                let mis = unsafe { &mut *(lparam as *mut MEASUREITEMSTRUCT) };
                mis.itemHeight = state.scale(if mis.CtlID as usize == ID_LIST {
                    LIST_ITEM_H
                } else {
                    34
                }) as u32;
                return 1;
            }
            0
        }
        WM_ERASEBKGND => {
            if let Some(state) = state_from(hwnd) {
                paint_background(state, wparam as HDC);
                return 1;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CTLCOLORSTATIC => {
            if let Some(state) = state_from(hwnd) {
                let control = lparam as HWND;
                let color = if control == state.error {
                    COL_RED
                } else if control == state.dirty_label {
                    COL_AMBER
                } else if control == state.desc
                    || control == state.hint
                    || control == state.list_label
                {
                    COL_MUTED
                } else {
                    COL_TEXT
                };
                unsafe {
                    SetTextColor(wparam as HDC, color);
                    SetBkMode(wparam as HDC, TRANSPARENT as i32);
                }
                let on_white = control == state.list_label || control == state.dirty_label;
                return if on_white {
                    state.white_brush
                } else {
                    state.bg_brush
                } as LRESULT;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            if let Some(state) = state_from(hwnd) {
                let control = lparam as HWND;
                let enabled = unsafe { IsWindowEnabled(control) } != 0;
                unsafe {
                    SetTextColor(wparam as HDC, if enabled { COL_TEXT } else { COL_DISABLED });
                    SetBkMode(wparam as HDC, TRANSPARENT as i32);
                }
                return if enabled {
                    state.white_brush
                } else {
                    state.disabled_brush
                } as LRESULT;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            // DestroyWindow does not re-send WM_CLOSE, so confirming here
            // and then destroying cannot loop.
            match state_from(hwnd) {
                Some(state) => request_close(state),
                None => unsafe {
                    DestroyWindow(hwnd);
                },
            }
            0
        }
        WM_DESTROY => {
            if let Ok(mut open) = OPEN_WINDOW.lock()
                && *open == Some(hwnd as isize)
            {
                *open = None;
            }
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ManagerState;
            if !ptr.is_null() {
                let state = unsafe { Box::from_raw(ptr) };
                unsafe {
                    DeleteObject(state.font);
                    DeleteObject(state.small_font);
                    DeleteObject(state.label_font);
                    DeleteObject(state.title_font);
                    DeleteObject(state.bg_brush);
                    DeleteObject(state.white_brush);
                    DeleteObject(state.disabled_brush);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                drop(state);
            }
            unsafe {
                UnregisterClassW(class_name(), GetModuleHandleW(std::ptr::null()));
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Edits: Enter in name/server saves (the owner-drawn 保存 cannot be a
/// native default button; on_save itself ignores the clean state), Enter in
/// the bypass box stays a newline, Esc closes via the leave confirmation.
unsafe extern "system" fn edit_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    refdata: usize,
) -> LRESULT {
    let main = refdata as HWND;
    if msg == WM_KEYDOWN {
        match wparam as u16 {
            VK_RETURN if unsafe { GetDlgCtrlID(hwnd) } as usize != ID_INPUT => {
                if let Some(state) = state_from(main) {
                    on_save(state);
                }
                return 0;
            }
            VK_ESCAPE => {
                if let Some(state) = state_from(main) {
                    request_close(state);
                }
                return 0;
            }
            _ => {}
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}
