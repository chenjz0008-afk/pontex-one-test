//! 窗口外框。Windows 上系统标题栏和顶栏合成一条：去掉系统标题栏（保留阴影、圆角和边缘缩放），
//! 最小化 / 最大化 / 关闭画在顶栏右端，尺寸和配色照 Windows 11。
//!
//! 难点是 Windows 11 鼠标停在「最大化」上弹出的分屏菜单：系统只在窗口对鼠标位置答「这里是最大化按钮」
//! （WM_NCHITTEST 返回 HTMAXBUTTON）时才弹，网页里的按钮答不了。做法是在最大化按钮上盖一块不画任何东西的原生子窗口，
//! 由它来答；点击也由它交给系统（和系统自己的按钮一样，按下、松开都在按钮上才算）。
//! 这块子窗口的建法照 Tauri 自己给无边框窗口做边缘缩放的那块（tauri-runtime-wry 的 undecorated_resizing）：
//! 普通子窗口、不画背景，盖在 WebView 上面，下面的按钮照常看得见。思路同 tauri-plugin-snap-layout（MIT），只取需要的部分。
//! 窗口没最大化时，顶上一条（系统边框厚度）留给 Tauri 的缩放区，往上拖照样能拉高窗口。
//! Windows 10 没有分屏菜单，这块子窗口照样负责点击。
//! macOS、Linux 不动：macOS 本来就是一条（红绿灯叠在顶栏上）。

use tauri::WebviewWindow;

/// 最大化状态变了（payload: bool）。
pub const EVENT_MAXIMIZED: &str = "px://maximized";
/// 窗口变成前台 / 后台（payload: bool）：后台时按钮图标变淡，和系统标题栏一样。
pub const EVENT_FOCUSED: &str = "px://focused";
/// 最大化按钮上的鼠标（payload: "enter" | "leave" | "down" | "up"）：鼠标被原生小窗接走了，网页自己看不到悬停。
pub const EVENT_SNAP: &str = "px://snap";

/// 窗口第一次显示之前调。
pub fn prepare(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let _ = window.set_decorations(false);
        let _ = window.set_shadow(true);
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// 顶栏右端的三个按钮。返回操作之后是否最大化（"state" 只查不动）。
#[tauri::command]
pub fn px_window(window: WebviewWindow, action: String) -> Result<bool, String> {
    let maximized = window.is_maximized().map_err(|e| e.to_string())?;
    let (done, after) = match action.as_str() {
        "state" => return Ok(maximized),
        "minimize" => (window.minimize(), maximized),
        "maximize" if maximized => (window.unmaximize(), false),
        "maximize" => (window.maximize(), true),
        // 走 CloseRequested：「关闭时留在托盘」照常生效。
        "close" => (window.close(), maximized),
        other => return Err(format!("不认识的窗口操作：{other}")),
    };
    done.map_err(|e| e.to_string())?;
    Ok(after)
}

/// 最大化按钮在网页里的位置（CSS 像素，相对窗口内容区左上角）；宽或高为 0 时收起。
#[tauri::command]
pub fn px_snap_zone(window: WebviewWindow, x: f64, y: f64, width: f64, height: f64) -> Result<(), String> {
    #[cfg(windows)]
    {
        let parent = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
        let zoom = window.scale_factor().unwrap_or(1.0);
        let emitter = window.clone();
        let emit: snap::Emit = std::sync::Arc::new(move |what: &'static str| {
            use tauri::Emitter;
            let _ = emitter.emit_to(emitter.label(), EVENT_SNAP, what);
        });
        window
            .run_on_main_thread(move || snap::place(parent, snap::Zone { x, y, width, height }, zoom, emit))
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = (window, x, y, width, height);
        Ok(())
    }
}

#[cfg(windows)]
mod snap {
    use std::mem::size_of;
    use std::sync::{Arc, Mutex};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GetWindowLongPtrW, IsWindow, IsZoomed, LoadCursorW, RegisterClassW,
        SendMessageW, SetCursor, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_USERDATA, HTMAXBUTTON, HWND_TOP,
        IDC_ARROW, SC_MAXIMIZE, SC_RESTORE, SM_CYFRAME, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND,
        WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_PAINT,
        WM_SETCURSOR, WM_SYSCOMMAND, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_VISIBLE,
    };

    pub type Emit = Arc<dyn Fn(&'static str) + Send + Sync>;

    pub struct Zone {
        pub x: f64,
        pub y: f64,
        pub width: f64,
        pub height: f64,
    }

    struct State {
        parent: HWND,
        hovering: bool,
        /// 按下时在按钮上：松开时还在才算点了（和系统按钮一样）。
        pressed: bool,
        emit: Emit,
    }

    /// 只有一个主窗口：记下盖上去的那块小窗。
    static CHILD: Mutex<isize> = Mutex::new(0);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 主线程里调。
    pub fn place(parent: isize, zone: Zone, zoom: f64, emit: Emit) {
        let parent = parent as HWND;
        let mut child = CHILD.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            if IsWindow(parent) == 0 {
                return;
            }
            let (x, mut y) = ((zone.x * zoom).round() as i32, (zone.y * zoom).round() as i32);
            let (w, mut h) = ((zone.width * zoom).round() as i32, (zone.height * zoom).round() as i32);
            // 没最大化时让出顶上的缩放条（和 Tauri 用的同一个厚度）。
            if IsZoomed(parent) == 0 {
                let frame = GetSystemMetricsForDpi(SM_CYFRAME, GetDpiForWindow(parent));
                if y < frame {
                    h -= frame - y;
                    y = frame;
                }
            }
            if *child != 0 && IsWindow(*child as HWND) == 0 {
                *child = 0;
            }
            if w <= 0 || h <= 0 {
                if *child != 0 {
                    ShowWindow(*child as HWND, SW_HIDE);
                }
                return;
            }
            if *child == 0 {
                *child = create(parent, emit) as isize;
                if *child == 0 {
                    log::warn!("[PONTEX] 最大化按钮的分屏区没建起来：按钮照常能点，只是没有分屏菜单");
                    return;
                }
            }
            // 每次都放回最上层：WebView 自己的窗口在它下面。
            SetWindowPos(*child as HWND, HWND_TOP, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    unsafe fn create(parent: HWND, emit: Emit) -> HWND {
        let class = wide("PonteXSnapZone");
        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            // 不给背景刷：什么都不画，下面的 WebView 照常显示。
            ..std::mem::zeroed()
        };
        // 已经注册过时返回 0，不影响。
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            class.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
            0,
            0,
            0,
            0,
            parent,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if !hwnd.is_null() {
            let state = Box::new(State { parent, hovering: false, pressed: false, emit });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        }
        hwnd
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
        let is_max = wparam == HTMAXBUTTON as usize;
        match msg {
            WM_NCHITTEST => {
                if let Some(state) = state.as_mut() {
                    if !state.hovering {
                        state.hovering = true;
                        (state.emit)("enter");
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE | TME_NONCLIENT,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        TrackMouseEvent(&mut track);
                    }
                }
                return HTMAXBUTTON as LRESULT;
            }
            WM_NCMOUSELEAVE => {
                if let Some(state) = state.as_mut() {
                    state.hovering = false;
                    state.pressed = false;
                    (state.emit)("leave");
                }
                return 0;
            }
            // 双击按钮不算双击标题栏：当成一次按下。
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_max => {
                if let Some(state) = state.as_mut() {
                    state.pressed = true;
                    (state.emit)("down");
                }
                return 0;
            }
            WM_NCLBUTTONUP if is_max => {
                if let Some(state) = state.as_mut() {
                    let clicked = std::mem::replace(&mut state.pressed, false);
                    (state.emit)("up");
                    if clicked {
                        let command = if IsZoomed(state.parent) != 0 { SC_RESTORE } else { SC_MAXIMIZE };
                        SendMessageW(state.parent, WM_SYSCOMMAND, command as WPARAM, 0);
                    }
                }
                return 0;
            }
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
                return 1;
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut paint: PAINTSTRUCT = std::mem::zeroed();
                BeginPaint(hwnd, &mut paint);
                EndPaint(hwnd, &paint);
                return 0;
            }
            WM_NCDESTROY if !state.is_null() => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state));
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
