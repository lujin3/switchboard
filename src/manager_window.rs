//! Native Win32 management window for proxy profiles (add / edit / delete).
//!
//! Runs on its own thread with its own message loop. The bypass-list editor
//! is tag-style: each entry is a button labelled `entry ✕` (click deletes),
//! plus an inline edit box (Enter / `;` / `,` adds, Backspace on empty
//! deletes the last tag, pasted semicolon text splits into tags) and a
//! quick-add preset row. No GUI framework, only windows-sys.

use crate::proxy::{OVERRIDE_PRESETS, OverrideEditor, ProxyProfile, validate_profile};
use crate::tray_interaction::Config;
use std::{
    ffi::c_void,
    sync::{Arc, Mutex, OnceLock},
    thread,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM},
    Graphics::Gdi::{
        COLOR_BTNFACE, CreateFontW, DeleteObject, GetDC, GetSysColorBrush, GetTextExtentPoint32W,
        HFONT, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem},
        Input::KeyboardAndMouse::{
            EnableWindow, SetFocus, VK_BACK, VK_OEM_1, VK_OEM_COMMA, VK_RETURN,
        },
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::{
            BN_CLICKED, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            EN_CHANGE, GWLP_USERDATA, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
            GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDYES, IsWindow, LB_ADDSTRING,
            LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, LBN_SELCHANGE, LBS_NOTIFY, LoadCursorW,
            LoadIconW, MB_ICONWARNING, MB_YESNO, MSG, MessageBoxW, MoveWindow, PostMessageW,
            PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_RESTORE, SW_SHOW,
            SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
            TranslateMessage, UnregisterClassW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC,
            WM_DESTROY, WM_KEYDOWN, WM_PASTE, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION,
            WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
            WS_VSCROLL,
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
const ID_PRESET_BASE: usize = 1100;
const ID_CHIP_BASE: usize = 1200;
const WM_NORMALIZE_INPUT: u32 = WM_APP + 1;

const CLIENT_W: i32 = 780;
const FORM_X: i32 = 246;
const FORM_W: i32 = CLIENT_W - FORM_X - 16;
const CHIPS_Y: i32 = 226;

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
    editor: OverrideEditor,
    dirty: bool,
    suppress_change: bool,
    dpi: u32,
    font: HFONT,
    title_font: HFONT,
    hwnd: HWND,
    list: HWND,
    title: HWND,
    name_edit: HWND,
    server_edit: HWND,
    input: HWND,
    error: HWND,
    dirty_label: HWND,
    hint: HWND,
    quick_label: HWND,
    add_button: HWND,
    delete_button: HWND,
    close_button: HWND,
    save_button: HWND,
    preset_buttons: Vec<HWND>,
    chip_buttons: Vec<HWND>,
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
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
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
            bottom: 540 * dpi as i32 / 96,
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
        let font = make_font(dpi, 400);
        let title_font = make_font(dpi, 600);
        let mut state = Box::new(ManagerState {
            config,
            active_profile,
            on_profiles_changed,
            profiles,
            selected: None,
            is_new: false,
            optimistic_active: None,
            editor: OverrideEditor::default(),
            dirty: false,
            suppress_change: false,
            dpi,
            font,
            title_font,
            hwnd,
            list: std::ptr::null_mut(),
            title: std::ptr::null_mut(),
            name_edit: std::ptr::null_mut(),
            server_edit: std::ptr::null_mut(),
            input: std::ptr::null_mut(),
            error: std::ptr::null_mut(),
            dirty_label: std::ptr::null_mut(),
            hint: std::ptr::null_mut(),
            quick_label: std::ptr::null_mut(),
            add_button: std::ptr::null_mut(),
            delete_button: std::ptr::null_mut(),
            close_button: std::ptr::null_mut(),
            save_button: std::ptr::null_mut(),
            preset_buttons: Vec::new(),
            chip_buttons: Vec::new(),
        });
        build_controls(&mut state, instance);
        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        SetWindowSubclass(
            state_ptr.as_ref().unwrap().input,
            Some(input_subclass),
            1,
            hwnd as usize,
        );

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

fn make_font(dpi: u32, weight: i32) -> HFONT {
    let face = wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            -(13 * dpi as i32 / 96),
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

fn build_controls(state: &mut ManagerState, instance: *mut c_void) {
    let edit_style = WS_BORDER | WS_TABSTOP | 0x0080; // ES_AUTOHSCROLL
    create_control(state, instance, "STATIC", "代理配置", 0, 16, 14, 210, 20, 0);
    state.list = create_control(
        state,
        instance,
        "LISTBOX",
        "",
        WS_BORDER | WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY as u32,
        16,
        38,
        210,
        400,
        ID_LIST,
    );
    state.title = create_control(
        state,
        instance,
        "STATIC",
        "编辑配置",
        0,
        FORM_X,
        14,
        200,
        24,
        0,
    );
    unsafe {
        SendMessageW(state.title, WM_SETFONT, state.title_font as WPARAM, 1);
    }
    create_control(
        state,
        instance,
        "STATIC",
        "保存后写入 config.toml 并刷新托盘菜单。编辑当前正在用的配置且代理开着时，保存后立即按新地址生效。",
        0,
        FORM_X,
        40,
        FORM_W,
        34,
        0,
    );
    create_control(state, instance, "STATIC", "名称", 0, FORM_X, 82, 200, 18, 0);
    state.name_edit = create_control(
        state, instance, "EDIT", "", edit_style, FORM_X, 102, FORM_W, 28, ID_NAME,
    );
    create_control(
        state,
        instance,
        "STATIC",
        "代理地址",
        0,
        FORM_X,
        140,
        200,
        18,
        0,
    );
    state.server_edit = create_control(
        state, instance, "EDIT", "", edit_style, FORM_X, 160, FORM_W, 28, ID_SERVER,
    );
    create_control(
        state,
        instance,
        "STATIC",
        "不使用代理的地址（可选）",
        0,
        FORM_X,
        198,
        300,
        18,
        0,
    );
    state.input = create_control(
        state,
        instance,
        "EDIT",
        "",
        edit_style,
        FORM_X,
        CHIPS_Y + 40,
        FORM_W,
        28,
        ID_INPUT,
    );
    state.quick_label = create_control(
        state,
        instance,
        "STATIC",
        "常用：",
        0,
        FORM_X,
        CHIPS_Y + 80,
        44,
        20,
        0,
    );
    for (index, preset) in OVERRIDE_PRESETS.iter().enumerate() {
        let button = create_control(
            state,
            instance,
            "BUTTON",
            &format!("＋ {preset}"),
            WS_TABSTOP,
            FORM_X + 48,
            CHIPS_Y + 76,
            90,
            26,
            ID_PRESET_BASE + index,
        );
        state.preset_buttons.push(button);
    }
    state.hint = create_control(
        state,
        instance,
        "STATIC",
        "新增时预填常用四条，可删改。点标签删除一条；支持 * 通配，<local> 表示本地地址直连。",
        0,
        FORM_X,
        CHIPS_Y + 112,
        FORM_W,
        20,
        0,
    );
    state.error = create_control(state, instance, "STATIC", "", 0, FORM_X, 472, FORM_W, 22, 0);
    state.add_button = create_control(
        state,
        instance,
        "BUTTON",
        "＋ 新增",
        WS_TABSTOP,
        16,
        500,
        92,
        30,
        ID_ADD,
    );
    state.delete_button = create_control(
        state, instance, "BUTTON", "删除", WS_TABSTOP, 116, 500, 80, 30, ID_DELETE,
    );
    state.dirty_label = create_control(state, instance, "STATIC", "", 0, 208, 506, 160, 20, 0);
    state.close_button = create_control(
        state,
        instance,
        "BUTTON",
        "关闭",
        WS_TABSTOP,
        CLIENT_W - 204,
        500,
        88,
        30,
        ID_CLOSE,
    );
    state.save_button = create_control(
        state,
        instance,
        "BUTTON",
        "保存",
        WS_TABSTOP | 1, // BS_DEFPUSHBUTTON
        CLIENT_W - 104,
        500,
        88,
        30,
        ID_SAVE,
    );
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

fn measure_text(state: &ManagerState, text: &str) -> i32 {
    unsafe {
        let dc = GetDC(state.hwnd);
        if dc.is_null() {
            return text.chars().count() as i32 * 8;
        }
        let previous = SelectObject(dc, state.font);
        let text_w: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, text_w.as_ptr(), text_w.len() as i32, &mut size);
        SelectObject(dc, previous);
        ReleaseDC(state.hwnd, dc);
        // Back to logical (96-DPI) pixels.
        size.cx * 96 / state.dpi.max(1) as i32
    }
}

fn move_control(state: &ManagerState, hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        MoveWindow(
            hwnd,
            state.scale(x),
            state.scale(y),
            state.scale(w),
            state.scale(h),
            1,
        );
    }
}

fn set_error(state: &ManagerState, message: Option<&str>) {
    set_text(state.error, message.unwrap_or(""));
}

fn set_dirty(state: &mut ManagerState, dirty: bool) {
    state.dirty = dirty;
    set_text(state.dirty_label, if dirty { "● 未保存的修改" } else { "" });
}

/// Rebuild tag buttons and lay out everything below them. The window grows
/// vertically when tags wrap onto more rows.
fn render_chips(state: &mut ManagerState) {
    unsafe {
        for button in state.chip_buttons.drain(..) {
            DestroyWindow(button);
        }
    }
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let entries: Vec<String> = state.editor.entries().to_vec();
    let mut x = FORM_X;
    let mut y = CHIPS_Y;
    let mut rows = 1;
    if entries.is_empty() {
        let label = create_control(
            state,
            instance,
            "STATIC",
            "暂无例外，所有地址都走代理",
            0,
            FORM_X,
            CHIPS_Y + 4,
            300,
            20,
            0,
        );
        state.chip_buttons.push(label);
    }
    for (index, entry) in entries.iter().enumerate() {
        let text = format!("{entry}  ✕");
        let width = (measure_text(state, &text) + 24).min(FORM_W);
        if x + width > FORM_X + FORM_W && x > FORM_X {
            x = FORM_X;
            y += 34;
            rows += 1;
        }
        let button = create_control(
            state,
            instance,
            "BUTTON",
            &text,
            WS_TABSTOP,
            x,
            y,
            width,
            28,
            ID_CHIP_BASE + index,
        );
        unsafe {
            EnableWindow(button, i32::from(state.form_enabled()));
        }
        state.chip_buttons.push(button);
        x += width + 6;
    }
    layout_below_chips(state, rows);
    refresh_presets(state);
}

fn layout_below_chips(state: &mut ManagerState, chip_rows: i32) {
    let input_y = CHIPS_Y + chip_rows * 34 + 6;
    move_control(state, state.input, FORM_X, input_y, FORM_W, 28);
    let quick_y = input_y + 40;
    move_control(state, state.quick_label, FORM_X, quick_y + 4, 44, 20);
    let mut x = FORM_X + 48;
    let mut y = quick_y;
    let mut quick_rows = 1;
    for (index, preset) in OVERRIDE_PRESETS.iter().enumerate() {
        let width = measure_text(state, &format!("＋ {preset}")) + 20;
        if x + width > FORM_X + FORM_W && x > FORM_X + 48 {
            x = FORM_X + 48;
            y += 32;
            quick_rows += 1;
        }
        move_control(state, state.preset_buttons[index], x, y, width, 26);
        x += width + 6;
    }
    let hint_y = quick_y + quick_rows * 32 + 6;
    move_control(state, state.hint, FORM_X, hint_y, FORM_W, 20);
    let error_y = hint_y + 26;
    move_control(state, state.error, FORM_X, error_y, FORM_W, 22);
    let footer_y = (error_y + 30).max(500);
    move_control(state, state.add_button, 16, footer_y, 92, 30);
    move_control(state, state.delete_button, 116, footer_y, 80, 30);
    move_control(state, state.dirty_label, 208, footer_y + 6, 160, 20);
    move_control(state, state.close_button, CLIENT_W - 204, footer_y, 88, 30);
    move_control(state, state.save_button, CLIENT_W - 104, footer_y, 88, 30);
    move_control(state, state.list, 16, 38, 210, footer_y - 50);

    // Resize the window to fit, keeping its top-left corner.
    unsafe {
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: state.scale(CLIENT_W),
            bottom: state.scale(footer_y + 46),
        };
        AdjustWindowRectExForDpi(&mut rect, style, 0, 0, state.dpi);
        let mut current = RECT::default();
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(state.hwnd, &mut current);
        MoveWindow(
            state.hwnd,
            current.left,
            current.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            1,
        );
    }
}

fn refresh_presets(state: &ManagerState) {
    for (index, preset) in OVERRIDE_PRESETS.iter().enumerate() {
        let enabled = state.form_enabled() && !state.editor.contains(preset);
        unsafe {
            EnableWindow(state.preset_buttons[index], i32::from(enabled));
        }
    }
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
    set_text(state.input, "");
    if state.is_new {
        state.editor = OverrideEditor::with_defaults();
    } else if let Some(profile) = &profile {
        state.editor = OverrideEditor::from_override_list(&profile.override_list);
    } else {
        state.editor = OverrideEditor::default();
    }
    let enabled = state.form_enabled();
    unsafe {
        for hwnd in [
            state.name_edit,
            state.server_edit,
            state.input,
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
    render_chips(state);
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

fn flush_pending_input(state: &mut ManagerState) -> Result<(), String> {
    let pending = get_text(state.input);
    if pending.trim().is_empty() {
        return Ok(());
    }
    state.editor.add_raw(&pending)?;
    state.suppress_change = true;
    set_text(state.input, "");
    state.suppress_change = false;
    render_chips(state);
    Ok(())
}

fn on_save(state: &mut ManagerState) {
    if !state.form_enabled() {
        return;
    }
    if let Err(error) = flush_pending_input(state) {
        set_error(state, Some(&error));
        return;
    }
    let candidate = ProxyProfile {
        name: get_text(state.name_edit).trim().to_string(),
        server: get_text(state.server_edit).trim().to_string(),
        override_list: state.editor.to_override_list(),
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
                _ if (ID_PRESET_BASE..ID_PRESET_BASE + OVERRIDE_PRESETS.len()).contains(&id)
                    && notify == BN_CLICKED =>
                {
                    let preset = OVERRIDE_PRESETS[id - ID_PRESET_BASE];
                    match state.editor.add_raw(preset) {
                        Ok(_) => {
                            set_error(state, None);
                            set_dirty(state, true);
                            render_chips(state);
                        }
                        Err(error) => set_error(state, Some(&error)),
                    }
                }
                _ if id >= ID_CHIP_BASE && notify == BN_CLICKED => {
                    if state.editor.remove(id - ID_CHIP_BASE).is_some() {
                        set_dirty(state, true);
                        render_chips(state);
                    }
                }
                _ => {}
            }
            0
        }
        WM_NORMALIZE_INPUT => {
            // After a paste into the tag input: split semicolon/comma text
            // into tags, keep anything else as typed.
            if let Some(state) = state_from(hwnd) {
                let text = get_text(state.input);
                if text.contains(';') || text.contains(',') {
                    match state.editor.add_raw(&text) {
                        Ok(_) => {
                            state.suppress_change = true;
                            set_text(state.input, "");
                            state.suppress_change = false;
                            set_error(state, None);
                            set_dirty(state, true);
                            render_chips(state);
                        }
                        Err(error) => set_error(state, Some(&error)),
                    }
                }
            }
            0
        }
        WM_CTLCOLORSTATIC => {
            if let Some(state) = state_from(hwnd) {
                let control = lparam as HWND;
                let color = if control == state.error {
                    Some(0x001c_1cb9u32) // RGB(185, 28, 28)
                } else if control == state.dirty_label {
                    Some(0x0009_53b4u32) // RGB(180, 83, 9)
                } else {
                    None
                };
                if let Some(color) = color {
                    unsafe {
                        SetTextColor(wparam as *mut c_void, color);
                        SetBkMode(wparam as *mut c_void, TRANSPARENT as i32);
                    }
                    return unsafe { GetSysColorBrush(COLOR_BTNFACE) } as LRESULT;
                }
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
                    DeleteObject(state.title_font);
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

unsafe extern "system" fn input_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    refdata: usize,
) -> LRESULT {
    let main = refdata as HWND;
    match msg {
        WM_KEYDOWN => {
            let key = wparam as u16;
            if key == VK_RETURN || key == VK_OEM_1 || key == VK_OEM_COMMA {
                if let Some(state) = state_from(main) {
                    match flush_pending_input(state) {
                        Ok(()) => {
                            set_error(state, None);
                            set_dirty(state, true);
                        }
                        Err(error) => set_error(state, Some(&error)),
                    }
                }
                return 0;
            }
            if key == VK_BACK
                && let Some(state) = state_from(main)
                && get_text(state.input).is_empty()
                && state.editor.pop_last().is_some()
            {
                set_dirty(state, true);
                render_chips(state);
                return 0;
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_PASTE => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            unsafe {
                PostMessageW(main, WM_NORMALIZE_INPUT, 0, 0);
            }
            result
        }
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}
