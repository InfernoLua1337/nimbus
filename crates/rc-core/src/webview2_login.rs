use crate::auth::{
    BrowserLoginStage, SOUNDCLOUD_SIGNIN_URL, is_strict_soundcloud_cookie_domain,
    parse_oauth_token_input,
};
use anyhow::{Result, anyhow};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, GetAvailableCoreWebView2BrowserVersionString,
    ICoreWebView2, ICoreWebView2_2, ICoreWebView2Controller, ICoreWebView2CookieManager,
    ICoreWebView2EnvironmentOptions,
};
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, GetCookiesCompletedHandler,
    NavigationCompletedEventHandler, SourceChangedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{COLORREF, E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWLP_USERDATA, GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, IDC_ARROW,
    KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_SIZE, WM_TIMER, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

const WINDOW_CLASS_NAME: PCWSTR = w!("NimbusWebView2SignInWindow");
const WINDOW_TITLE: PCWSTR = w!("Вход в SoundCloud - Nimbus");
const SOUNDCLOUD_COOKIE_URI: PCWSTR = w!("https://soundcloud.com");

const TIMER_POLL_ID: usize = 1;
const TIMER_POLL_MS: u32 = 400;
const WM_USER_TOKEN_CHECK: u32 = WM_APP + 1;
const WM_USER_CLOSE_OK: u32 = WM_APP + 2;

const BASE_WIN_WIDTH: i32 = 540;
const BASE_WIN_HEIGHT: i32 = 760;

static REGISTER_CLASS: Once = Once::new();

pub(crate) enum WebView2LoginError {
    /// WebView2 Runtime is missing or failed to initialize — caller may fall back to Chromium/Edge.
    RuntimeUnavailable(anyhow::Error),
    /// User closed the window, cancelled, or login verification failed — do not open another browser.
    Aborted(anyhow::Error),
}

/// Checks whether Microsoft Edge WebView2 Runtime is installed and discoverable.
pub fn is_webview2_available() -> bool {
    let mut version = PWSTR::null();
    let hr = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    if hr.is_err() || version.is_null() {
        return false;
    }
    let text = take_pwstr(version);
    !text.trim().is_empty()
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr.0 == windows::Win32::Foundation::RPC_E_CHANGED_MODE.0 {
            // Thread already initialized in another apartment mode.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(windows::core::Error::from_hresult(hr).into())
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct TempProfileDir(PathBuf);

impl TempProfileDir {
    fn create() -> Result<Self> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "nimbus-webview2-signin-{}-{stamp}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempProfileDir {
    fn drop(&mut self) {
        let dir = self.0.clone();
        if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
            return;
        }
        // WebView2 browser subprocesses may hold lock files for a fraction of a second after Close().
        std::thread::spawn(move || {
            for _ in 0..25 {
                std::thread::sleep(Duration::from_millis(200));
                if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                    break;
                }
            }
        });
    }
}

struct WindowControl {
    hwnd_raw: AtomicIsize,
    cancel_flag: AtomicBool,
    close_ok: AtomicBool,
}

impl WindowControl {
    fn new() -> Self {
        Self {
            hwnd_raw: AtomicIsize::new(0),
            cancel_flag: AtomicBool::new(false),
            close_ok: AtomicBool::new(false),
        }
    }

    fn post_message(&self, msg: u32) {
        let raw = self.hwnd_raw.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut _);
            unsafe {
                let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Ensures the native WebView2 window closes promptly if the owning Tokio task is aborted/dropped.
struct WebView2LoginGuard {
    control: Arc<WindowControl>,
    finished: bool,
}

impl Drop for WebView2LoginGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.control.cancel_flag.store(true, Ordering::Release);
            self.control.post_message(WM_CLOSE);
        }
    }
}

struct WindowState {
    hwnd: HWND,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    cookie_manager: Option<ICoreWebView2CookieManager>,
    nav_token: i64,
    src_token: i64,
    poll_in_flight: Rc<Cell<bool>>,
    token_tx: mpsc::UnboundedSender<String>,
    control: Arc<WindowControl>,
}

impl WindowState {
    fn resize_webview(&self) {
        let Some(ref controller) = self.controller else {
            return;
        };
        let mut rect = RECT::default();
        unsafe {
            if GetClientRect(self.hwnd, &mut rect).is_ok() {
                let _ = controller.SetBounds(rect);
            }
        }
    }

    fn close_webview(&mut self) {
        if let Some(ref webview) = self.webview {
            unsafe {
                if self.nav_token != 0 {
                    let _ = webview.remove_NavigationCompleted(self.nav_token);
                    self.nav_token = 0;
                }
                if self.src_token != 0 {
                    let _ = webview.remove_SourceChanged(self.src_token);
                    self.src_token = 0;
                }
            }
        }
        self.cookie_manager = None;
        self.webview = None;
        if let Some(controller) = self.controller.take() {
            unsafe {
                let _ = controller.Close();
            }
        }
    }

    fn poll_cookies(&self) {
        if self.control.cancel_flag.load(Ordering::Acquire)
            || self.control.close_ok.load(Ordering::Acquire)
        {
            return;
        }
        if self.poll_in_flight.get() {
            return;
        }
        let Some(ref cookie_manager) = self.cookie_manager else {
            return;
        };
        self.poll_in_flight.set(true);
        let in_flight = self.poll_in_flight.clone();
        let token_tx = self.token_tx.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list_opt| {
            in_flight.set(false);
            if hr.is_err() {
                return Ok(());
            }
            let Some(list) = list_opt else {
                return Ok(());
            };
            let mut count: u32 = 0;
            unsafe {
                if list.Count(&mut count).is_err() {
                    return Ok(());
                }
            }
            let mut ranked: Vec<(bool, i64, String)> = Vec::new();
            for i in 0..count {
                let Ok(cookie) = (unsafe { list.GetValueAtIndex(i) }) else {
                    continue;
                };
                let (name, domain, value, expires) = unsafe {
                    let mut name_p = PWSTR::null();
                    let mut domain_p = PWSTR::null();
                    let mut value_p = PWSTR::null();
                    let mut exp = 0.0f64;
                    let _ = cookie.Name(&mut name_p);
                    let _ = cookie.Domain(&mut domain_p);
                    let _ = cookie.Value(&mut value_p);
                    let _ = cookie.Expires(&mut exp);
                    (
                        pwstr_to_string_free(name_p),
                        pwstr_to_string_free(domain_p),
                        pwstr_to_string_free(value_p),
                        exp as i64,
                    )
                };
                if name == "oauth_token"
                    && is_strict_soundcloud_cookie_domain(&domain)
                    && let Some(token) = parse_oauth_token_input(&value)
                {
                    let is_root_sc = domain
                        .trim()
                        .trim_start_matches('.')
                        .eq_ignore_ascii_case("soundcloud.com");
                    ranked.push((is_root_sc, expires, token));
                }
            }
            ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            let mut sent = Vec::new();
            for (_, _, token) in ranked {
                if !sent.contains(&token) {
                    sent.push(token.clone());
                    let _ = token_tx.send(token);
                }
            }
            Ok(())
        }));

        let call_res = unsafe { cookie_manager.GetCookies(SOUNDCLOUD_COOKIE_URI, &handler) };
        if call_res.is_err() {
            self.poll_in_flight.set(false);
        }
    }
}

fn pwstr_to_string_free(ptr: PWSTR) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        take_pwstr(ptr)
    }
}

fn register_window_class() -> Result<()> {
    let mut reg_err: Option<windows::core::Error> = None;
    REGISTER_CLASS.call_once(|| unsafe {
        let hinstance = GetModuleHandleW(None)
            .ok()
            .map(|h| HINSTANCE(h.0))
            .unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let bg: HBRUSH = CreateSolidBrush(COLORREF(0x00181512));
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            hbrBackground: bg,
            lpszClassName: WINDOW_CLASS_NAME,
            ..Default::default()
        };
        let atom = RegisterClassW(&wc);
        if atom == 0 {
            let err = windows::core::Error::from_win32();
            // ERROR_CLASS_ALREADY_EXISTS (1410) is benign.
            if err.code().0 != 0x8007_0582_u32 as i32 {
                reg_err = Some(err);
            }
        }
    });
    if let Some(err) = reg_err {
        return Err(err.into());
    }
    Ok(())
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState };
    match msg {
        WM_SIZE => {
            if !state_ptr.is_null() {
                unsafe { (*state_ptr).resize_webview() };
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_POLL_ID && !state_ptr.is_null() {
                unsafe { (*state_ptr).poll_cookies() };
            }
            LRESULT(0)
        }
        WM_USER_TOKEN_CHECK => {
            if !state_ptr.is_null() {
                unsafe { (*state_ptr).poll_cookies() };
            }
            LRESULT(0)
        }
        WM_USER_CLOSE_OK => {
            if !state_ptr.is_null() {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_POLL_ID);
                    (*state_ptr).close_webview();
                }
            }
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_CLOSE => {
            if !state_ptr.is_null() {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_POLL_ID);
                    (*state_ptr).close_webview();
                }
            }
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            if !state_ptr.is_null() {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_POLL_ID);
                    let state = &mut *state_ptr;
                    state.close_webview();
                    state.control.hwnd_raw.store(0, Ordering::Release);
                }
            }
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn enable_dark_titlebar(hwnd: HWND) {
    let dark: BOOL = BOOL::from(true);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

fn run_webview2_thread(
    proxy_args: Vec<String>,
    control: Arc<WindowControl>,
    ready_tx: oneshot::Sender<Result<()>>,
    token_tx: mpsc::UnboundedSender<String>,
    done_tx: oneshot::Sender<Result<()>>,
) {
    let mut ready_tx = Some(ready_tx);
    let result = (|| -> Result<()> {
        let _com = ComGuard::init_sta()?;
        let profile_dir = TempProfileDir::create()?;
        register_window_class()?;

        let hinstance = unsafe {
            GetModuleHandleW(None)
                .ok()
                .map(|h| HINSTANCE(h.0))
                .unwrap_or_default()
        };
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let init_x = ((screen_w - BASE_WIN_WIDTH) / 2).max(40);
        let init_y = ((screen_h - BASE_WIN_HEIGHT) / 2).max(40);

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                WINDOW_CLASS_NAME,
                WINDOW_TITLE,
                WS_OVERLAPPEDWINDOW,
                init_x,
                init_y,
                BASE_WIN_WIDTH,
                BASE_WIN_HEIGHT,
                None,
                None,
                Some(hinstance),
                None,
            )?
        };
        enable_dark_titlebar(hwnd);

        // Adjust window size for monitor DPI if available.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi > 96 {
            let w = (BASE_WIN_WIDTH as f32 * dpi as f32 / 96.0).round() as i32;
            let h = (BASE_WIN_HEIGHT as f32 * dpi as f32 / 96.0).round() as i32;
            let x = ((screen_w - w) / 2).max(20);
            let y = ((screen_h - h) / 2).max(20);
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    w,
                    h,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
        }

        let mut state = Box::new(WindowState {
            hwnd,
            controller: None,
            webview: None,
            cookie_manager: None,
            nav_token: 0,
            src_token: 0,
            poll_in_flight: Rc::new(Cell::new(false)),
            token_tx,
            control: control.clone(),
        });
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut WindowState) as isize);
        }
        control.hwnd_raw.store(hwnd.0 as isize, Ordering::Release);

        // Ensure GWLP_USERDATA is always cleared before `state` drops.
        struct StatePtrCleanup(HWND);
        impl Drop for StatePtrCleanup {
            fn drop(&mut self) {
                unsafe {
                    SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
                }
            }
        }
        let _state_cleanup = StatePtrCleanup(hwnd);

        if control.cancel_flag.load(Ordering::Acquire) {
            state.close_webview();
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err(anyhow!("Вход отменён"));
        }

        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }

        // Configure WebView2 environment (normal native User-Agent, isolated temp user_data_folder, proxy/PAC args).
        let options = CoreWebView2EnvironmentOptions::default();
        if !proxy_args.is_empty() {
            let joined = proxy_args.join(" ");
            tracing::info!(args = %joined, "Launching WebView2 sign-in with proxy options");
            unsafe {
                options.set_additional_browser_arguments(joined);
            }
        }
        let env_options: ICoreWebView2EnvironmentOptions = options.into();
        let user_data_wide: Vec<u16> = profile_dir
            .path()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let environment = {
            let (tx, rx) = std::sync::mpsc::channel();
            let user_data_ptr = user_data_wide.as_ptr();
            CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| unsafe {
                    CreateCoreWebView2EnvironmentWithOptions(
                        PCWSTR::null(),
                        PCWSTR::from_raw(user_data_ptr),
                        &env_options,
                        &handler,
                    )
                    .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |hr, env| {
                    hr?;
                    tx.send(env.ok_or_else(|| windows::core::Error::from(E_POINTER)))
                        .map_err(|_| windows::core::Error::from(E_POINTER))?;
                    Ok(())
                }),
            )
            .map_err(|e| anyhow!("WebView2 environment error: {e}"))?;
            rx.recv()
                .map_err(|_| anyhow!("WebView2 environment channel closed"))?
                .map_err(|e| anyhow!("WebView2 environment init failed: {e}"))?
        };

        if control.cancel_flag.load(Ordering::Acquire) {
            state.close_webview();
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err(anyhow!("Вход отменён"));
        }

        let controller = {
            let env_for_ctrl = environment.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| unsafe {
                    env_for_ctrl
                        .CreateCoreWebView2Controller(hwnd, &handler)
                        .map_err(webview2_com::Error::WindowsError)
                }),
                Box::new(move |hr, ctrl| {
                    hr?;
                    tx.send(ctrl.ok_or_else(|| windows::core::Error::from(E_POINTER)))
                        .map_err(|_| windows::core::Error::from(E_POINTER))?;
                    Ok(())
                }),
            )
            .map_err(|e| anyhow!("WebView2 controller error: {e}"))?;
            rx.recv()
                .map_err(|_| anyhow!("WebView2 controller channel closed"))?
                .map_err(|e| anyhow!("WebView2 controller init failed: {e}"))?
        };

        let webview = unsafe { controller.CoreWebView2()? };
        let webview2: ICoreWebView2_2 = webview.cast()?;
        let cookie_manager = unsafe { webview2.CookieManager()? };

        // Keep User-Agent completely untouched (native Edge WebView2 UA matches real Client Hints & TLS).
        if let Ok(settings) = unsafe { webview.Settings() } {
            unsafe {
                let _ = settings.SetIsStatusBarEnabled(false);
                let _ = settings.SetAreDefaultContextMenusEnabled(true);
                let _ = settings.SetIsZoomControlEnabled(true);
            }
        }

        // Trigger immediate cookie check whenever navigation finishes or URL changes.
        let hwnd_raw_for_nav = hwnd.0 as isize;
        let nav_handler = NavigationCompletedEventHandler::create(Box::new(move |_, _| {
            let h = HWND(hwnd_raw_for_nav as *mut _);
            unsafe {
                let _ = PostMessageW(Some(h), WM_USER_TOKEN_CHECK, WPARAM(0), LPARAM(0));
            }
            Ok(())
        }));
        let mut nav_token: i64 = 0;
        unsafe {
            let _ = webview.add_NavigationCompleted(&nav_handler, &mut nav_token);
        }

        let hwnd_raw_for_src = hwnd.0 as isize;
        let src_handler = SourceChangedEventHandler::create(Box::new(move |_, _| {
            let h = HWND(hwnd_raw_for_src as *mut _);
            unsafe {
                let _ = PostMessageW(Some(h), WM_USER_TOKEN_CHECK, WPARAM(0), LPARAM(0));
            }
            Ok(())
        }));
        let mut src_token: i64 = 0;
        unsafe {
            let _ = webview.add_SourceChanged(&src_handler, &mut src_token);
        }

        state.controller = Some(controller);
        state.webview = Some(webview.clone());
        state.cookie_manager = Some(cookie_manager);
        state.nav_token = nav_token;
        state.src_token = src_token;

        state.resize_webview();
        if let Some(ref ctrl) = state.controller {
            unsafe {
                let _ = ctrl.SetIsVisible(true);
            }
        }

        // Start periodic HttpOnly cookie polling every ~400 ms.
        unsafe {
            let _ = SetTimer(Some(hwnd), TIMER_POLL_ID, TIMER_POLL_MS, None);
        }

        let signin_wide: Vec<u16> = SOUNDCLOUD_SIGNIN_URL
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            webview.Navigate(PCWSTR::from_raw(signin_wide.as_ptr()))?;
        }

        if let Some(tx) = ready_tx.take() {
            let _ = tx.send(Ok(()));
        }

        // Standard Win32 message loop until WM_USER_CLOSE_OK or user closes the window (WM_CLOSE).
        let mut msg = MSG::default();
        loop {
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
            if ret <= 0 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Ensure WebView2 controller/COM objects are released BEFORE temp profile_dir drops.
        state.close_webview();
        drop(state);
        drop(webview2);
        drop(webview);
        // Wait for controller close to return before freeing COM / temp dir.
        drop(environment);

        if control.close_ok.load(Ordering::Acquire) {
            Ok(())
        } else if control.cancel_flag.load(Ordering::Acquire) {
            Err(anyhow!("Вход отменён"))
        } else {
            Err(anyhow!("Окно входа закрыто до подтверждения входа."))
        }
    })();

    if let Some(tx) = ready_tx.take()
        && let Err(ref e) = result
    {
        let _ = tx.send(Err(anyhow!("{e:#}")));
    }
    let _ = done_tx.send(result);
}

/// Opens a clean native WebView2 window for SoundCloud sign-in, polls HttpOnly `oauth_token`
/// directly via `ICoreWebView2CookieManager::GetCookies`, and closes + cleans up as soon as
/// `confirm(token)` accepts the session or the user closes/cancels.
pub(crate) async fn login_via_webview2<T, F, Fut, S>(
    proxy_args: Vec<String>,
    mut on_stage: S,
    mut confirm: F,
) -> std::result::Result<T, WebView2LoginError>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
    S: FnMut(BrowserLoginStage),
{
    if !is_webview2_available() {
        return Err(WebView2LoginError::RuntimeUnavailable(anyhow!(
            "Microsoft Edge WebView2 Runtime не установлен"
        )));
    }

    let control = Arc::new(WindowControl::new());
    let (ready_tx, ready_rx) = oneshot::channel::<Result<()>>();
    let (token_tx, mut token_rx) = mpsc::unbounded_channel::<String>();
    let (done_tx, mut done_rx) = oneshot::channel::<Result<()>>();

    let thread_control = control.clone();
    let thread_handle = std::thread::Builder::new()
        .name("nimbus-webview2-login".to_string())
        .spawn(move || {
            run_webview2_thread(proxy_args, thread_control, ready_tx, token_tx, done_tx);
        })
        .map_err(|e| {
            WebView2LoginError::RuntimeUnavailable(anyhow!(
                "Не удалось запустить поток WebView2: {e}"
            ))
        })?;

    let mut guard = WebView2LoginGuard {
        control: control.clone(),
        finished: false,
    };

    // Wait for WebView2 window + controller initialization.
    match ready_rx.await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            guard.finished = true;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = thread_handle.join();
            })
            .await;
            return Err(WebView2LoginError::RuntimeUnavailable(err));
        }
        Err(_) => {
            guard.finished = true;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = thread_handle.join();
            })
            .await;
            return Err(WebView2LoginError::RuntimeUnavailable(anyhow!(
                "Поток WebView2 завершился до инициализации"
            )));
        }
    }

    on_stage(BrowserLoginStage::WaitingForSignIn);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    let mut last_attempt: Option<(String, tokio::time::Instant)> = None;
    let mut last_error: Option<anyhow::Error> = None;

    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                control.cancel_flag.store(true, Ordering::Release);
                control.post_message(WM_CLOSE);
                guard.finished = true;
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = thread_handle.join();
                }).await;
                return Err(WebView2LoginError::Aborted(last_error.unwrap_or_else(|| {
                    anyhow!("Время ожидания входа истекло (5 минут). Попробуй снова.")
                })));
            }
            done = &mut done_rx => {
                guard.finished = true;
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = thread_handle.join();
                }).await;
                return match done {
                    Ok(Err(err)) => Err(WebView2LoginError::Aborted(last_error.unwrap_or(err))),
                    _ => Err(WebView2LoginError::Aborted(last_error.unwrap_or_else(|| {
                        anyhow!("Окно входа закрыто до подтверждения входа.")
                    }))),
                };
            }
            maybe_tok = token_rx.recv() => {
                let Some(token) = maybe_tok else {
                    continue;
                };
                let now = tokio::time::Instant::now();
                if last_attempt
                    .as_ref()
                    .is_some_and(|(prev, retry_at)| prev == &token && now < *retry_at)
                {
                    continue;
                }
                on_stage(BrowserLoginStage::VerifyingSession);
                let res = tokio::time::timeout_at(
                    deadline.min(now + Duration::from_secs(45)),
                    confirm(token.clone()),
                ).await;
                last_attempt = Some((token, tokio::time::Instant::now() + Duration::from_secs(12)));
                match res {
                    Ok(Ok(profile)) => {
                        control.close_ok.store(true, Ordering::Release);
                        control.post_message(WM_USER_CLOSE_OK);
                        guard.finished = true;
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = thread_handle.join();
                        }).await;
                        return Ok(profile);
                    }
                    Ok(Err(err)) => {
                        let reason = format!("{err:#}");
                        last_error = Some(err);
                        on_stage(BrowserLoginStage::VerificationRetrying {
                            reason,
                            retry_in_secs: 12,
                        });
                    }
                    Err(_) => {
                        let msg = "SoundCloud не подтвердил сессию вовремя".to_string();
                        last_error = Some(anyhow!("{msg}"));
                        on_stage(BrowserLoginStage::VerificationRetrying {
                            reason: msg,
                            retry_in_secs: 12,
                        });
                    }
                }
            }
        }
    }
}

