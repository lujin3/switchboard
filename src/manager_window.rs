//! Native Win32 management window for proxy profiles (add / edit / delete).
//!
//! Runs on its own thread with its own message loop. The bypass list is a
//! single multiline input box, entries separated by `;`. Owner-drawn list
//! and buttons for a light, modern look; no GUI framework, only windows-sys.

use crate::proxy::{
    ProxyProfile, default_override_input, format_override_input, parse_override_input,
    validate_profile,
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
        CreateFontW, CreatePen, CreateSolidBrush, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE,
        DT_VCENTER, DeleteObject, DrawFocusRect, DrawTextW, FillRect, HBRUSH, HDC, HFONT,
        InvalidateRect, PS_SOLID, RoundRect, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{
            DRAWITEMSTRUCT, EM_SETCUEBANNER, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_FOCUS,
            ODS_SELECTED,
        },
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
        Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, SetFocus, VK_ESCAPE, VK_RETURN},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::{
            BN_CLICKED, BS_OWNERDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
            DispatchMessageW, EN_CHANGE, GWLP_USERDATA, GetClientRect, GetMessageW,
            GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HMENU,
            IDC_ARROW, IDYES, IsWindow, LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL,
            LB_SETITEMHEIGHT, LBN_SELCHANGE, LBS_HASSTRINGS, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY,
            LBS_OWNERDRAWFIXED, LoadCursorW, LoadIconW, MB_ICONWARNING, MB_YESNO, MSG, MessageBoxW,
            PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_RESTORE, SW_SHOW,
            SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
            TranslateMessage, UnregisterClassW, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
            WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_ERASEBKGND,
            WM_KEYDOWN, WM_MEASUREITEM, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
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

const CLIENT_W: i32 = 840;
const LIST_X: i32 = 16;
const LIST_W: i32 = 228;
const PANE_W: i32 = 260; // white list pane incl. padding, separator at its edge
const FORM_X: i32 = 284;
const FORM_W: i32 = CLIENT_W - FORM_X - 20;
const OVERRIDE_Y: i32 = 220;
const OVERRIDE_H: i32 = 84;
const FOOTER_Y: i32 = 384;
const CLIENT_H: i32 = FOOTER_Y + 48;
const LIST_ITEM_H: i32 = 44;

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    r | (g << 8) | (b << 16)
}
const COL_BG: COLORREF = rgb(0xf7, 0xf8, 0xfa);
const COL_WHITE: COLORREF = rgb(0xff, 0xff, 0xff);
const COL_BORDER: COLORREF = rgb(0xd9, 0xde, 0xe7);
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
        let font = make_font(dpi, 12, 400);
        let small_font = make_font(dpi, 11, 400);
        let label_font = make_font(dpi, 12, 600);
        let title_font = make_font(dpi, 15, 600);
        let mut state = Box::new(ManagerState {
            config,
            active_profile,
            on_profiles_changed,
            profiles,
            selected: None,
            is_new: false,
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

fn build_controls(state: &mut ManagerState, instance: *mut c_void) {
    let edit_style = WS_BORDER | WS_TABSTOP | 0x0080; // ES_AUTOHSCROLL
    let owner_draw = WS_TABSTOP | BS_OWNERDRAW as u32;
    state.list_label = create_control(
        state,
        instance,
        "STATIC",
        "代理配置",
        0,
        LIST_X,
        16,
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
        WS_BORDER
            | WS_TABSTOP
            | WS_VSCROLL
            | LBS_NOTIFY as u32
            | LBS_OWNERDRAWFIXED as u32
            | LBS_HASSTRINGS as u32
            | LBS_NOINTEGRALHEIGHT as u32,
        LIST_X,
        40,
        LIST_W,
        FOOTER_Y - 52,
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
    state.title = create_control(
        state,
        instance,
        "STATIC",
        "编辑配置",
        0,
        FORM_X,
        14,
        200,
        22,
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
        42,
        FORM_W,
        30,
        0,
    );
    set_font(state.desc, state.small_font);
    let name_label = create_control(state, instance, "STATIC", "名称", 0, FORM_X, 84, 200, 18, 0);
    set_font(name_label, state.label_font);
    state.name_edit = create_control(
        state, instance, "EDIT", "", edit_style, FORM_X, 104, FORM_W, 28, ID_NAME,
    );
    let server_label = create_control(
        state,
        instance,
        "STATIC",
        "代理地址",
        0,
        FORM_X,
        142,
        200,
        18,
        0,
    );
    set_font(server_label, state.label_font);
    state.server_edit = create_control(
        state, instance, "EDIT", "", edit_style, FORM_X, 162, FORM_W, 28, ID_SERVER,
    );
    let override_label = create_control(
        state,
        instance,
        "STATIC",
        "不使用代理的地址（可选）",
        0,
        FORM_X,
        200,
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
        WS_BORDER | WS_TABSTOP | WS_VSCROLL | 0x0004 | 0x0040 | 0x1000,
        FORM_X,
        OVERRIDE_Y,
        FORM_W,
        OVERRIDE_H,
        ID_INPUT,
    );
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
        30,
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
        OVERRIDE_Y + OVERRIDE_H + 42,
        FORM_W,
        20,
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
        92,
        32,
        ID_ADD,
    );
    state.delete_button = create_control(
        state,
        instance,
        "BUTTON",
        "删除",
        owner_draw,
        LIST_X + 100,
        FOOTER_Y,
        80,
        32,
        ID_DELETE,
    );
    state.dirty_label = create_control(
        state,
        instance,
        "STATIC",
        "",
        0,
        LIST_X + 192,
        FOOTER_Y + 6,
        160,
        20,
        0,
    );
    set_font(state.dirty_label, state.small_font);
    state.close_button = create_control(
        state,
        instance,
        "BUTTON",
        "关闭",
        owner_draw,
        CLIENT_W - 212,
        FOOTER_Y,
        88,
        32,
        ID_CLOSE,
    );
    state.save_button = create_control(
        state,
        instance,
        "BUTTON",
        "保存",
        owner_draw,
        CLIENT_W - 116,
        FOOTER_Y,
        96,
        32,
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
}

fn refresh_list(state: &mut ManagerState) {
    unsafe {
        SendMessageW(state.list, LB_RESETCONTENT, 0, 0);
    }
    if state.profiles.is_empty() {
        let text = wide("（还没有代理配置）");
        unsafe {
            SendMessageW(state.list, LB_ADDSTRING, 0, text.as_ptr() as LPARAM);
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
    if let Some(selected) = state.selected.filter(|_| !state.is_new) {
        unsafe {
            SendMessageW(state.list, LB_SETCURSEL, selected as WPARAM, 0);
        }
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
        } else {
            "编辑配置"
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
        for hwnd in [
            state.name_edit,
            state.server_edit,
            state.override_edit,
            state.save_button,
        ] {
            EnableWindow(hwnd, i32::from(enabled));
        }
        EnableWindow(
            state.delete_button,
            i32::from(!state.is_new && state.selected.is_some()),
        );
    }
    set_error(state, None);
    set_dirty(state, false);
    state.suppress_change = false;
}

fn select_profile(state: &mut ManagerState, index: usize) {
    state.optimistic_active = None;
    state.selected = Some(index);
    state.is_new = false;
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

fn on_save(state: &mut ManagerState) {
    if !state.form_enabled() {
        return;
    }
    let override_list = match parse_override_input(&get_text(state.override_edit)) {
        Ok(list) => list,
        Err(error) => {
            set_error(state, Some(&error));
            return;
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
        return;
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
        return;
    }
    state.is_new = false;
    state.selected = Some(index);
    state.optimistic_active = was_active.then_some(index);
    refresh_list(state);
    fill_form(state);
    (state.on_profiles_changed)(was_active.then_some(candidate));
}

fn on_delete(state: &mut ManagerState) {
    let Some(index) = state.selected.filter(|_| !state.is_new) else {
        return;
    };
    let Some(profile) = state.profiles.get(index).cloned() else {
        return;
    };
    let was_active = (state.active_profile)(&state.profiles) == Some(index);
    let message = if was_active {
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

fn fill_round(dc: HDC, rect: &RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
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
        ID_DELETE if disabled => (COL_WHITE, COL_BORDER, COL_DISABLED, state.font),
        ID_DELETE if pressed => (COL_DISABLED_BG, COL_RED_BORDER, COL_RED, state.font),
        ID_DELETE => (COL_WHITE, COL_RED_BORDER, COL_RED, state.font),
        _ if disabled => (COL_WHITE, COL_BORDER, COL_DISABLED, state.font),
        _ if pressed => (COL_SEL_BG, COL_BTN_BORDER, COL_TEXT, state.font),
        _ => (COL_WHITE, COL_BTN_BORDER, COL_TEXT, state.font),
    };
    fill_round(dc, &rect, state.scale(8), fill, border);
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
    fill_rect_color(dc, &rect, if selected { COL_SEL_BG } else { COL_WHITE });
    let s = |v: i32| state.scale(v);
    if selected {
        let bar = RECT {
            left: rect.left,
            right: rect.left + s(3),
            ..rect
        };
        fill_rect_color(dc, &bar, COL_ACCENT);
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
                        select_profile(state, index as usize);
                    }
                }
                ID_NAME | ID_SERVER | ID_INPUT if notify == EN_CHANGE => {
                    if !state.suppress_change {
                        set_dirty(state, true);
                    }
                }
                ID_ADD if notify == BN_CLICKED => on_add(state),
                ID_DELETE if notify == BN_CLICKED => on_delete(state),
                ID_SAVE if notify == BN_CLICKED => on_save(state),
                ID_CLOSE if notify == BN_CLICKED => unsafe {
                    DestroyWindow(hwnd);
                },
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
                    32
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
                } else if control == state.desc || control == state.hint {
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
                unsafe {
                    SetTextColor(wparam as HDC, COL_TEXT);
                    SetBkMode(wparam as HDC, TRANSPARENT as i32);
                }
                return state.white_brush as LRESULT;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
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

/// Name/server edits: Enter saves (the owner-drawn 保存 cannot be a native
/// default button), Esc closes. The tag input keeps its own Enter handling.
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
            VK_RETURN => {
                if let Some(state) = state_from(main) {
                    on_save(state);
                }
                return 0;
            }
            VK_ESCAPE => {
                unsafe {
                    DestroyWindow(main);
                }
                return 0;
            }
            _ => {}
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}
