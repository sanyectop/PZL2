//! 「通用 › 新启动界面」：用 DWM 缩略图把后台 WebView2 窗口的
//! HTML 加载页合成进游戏窗口。
//!
//! 链路（注册缩略图必须在游戏进程内做，这是 DWM 的硬性要求）：
//! 1. 覆盖层会话检测到游戏窗口后，启动器在进程内创建一个屏幕外的 Tauri/WebView2
//!    窗口渲染 HTML 加载页（与主窗口共享同一 WebView2 环境：相同数据目录与浏览器
//!    参数；关闭遮挡/后台节流的参数通过 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`
//!    在进程启动时对全部 WebView2 统一追加，避免环境选项不一致触发 0x8007139F）；
//! 2. 窗口句柄通过状态文件 `%TEMP%\pz_overlay_status.txt` 的 `htmlsrc=0x...` 行
//!    传给注入到游戏进程的 `pz_overlay.dll`；
//! 3. DLL 在游戏进程内调用 `DwmRegisterThumbnail(游戏窗口, HTML 源窗口)` ——
//!    `DwmRegisterThumbnail` 要求目标窗口属于调用进程，所以启动器进程自己调会被
//!    拒绝（E_INVALIDARG），必须由游戏进程里的 DLL 注册；
//! 4. 会话结束时守卫销毁后台窗口；DLL 发现源窗口失效后自行注销缩略图。
//! 5. 会话期间尺寸同步线程每 50ms 读取游戏窗口客户区，把后台窗口（连同
//!    WebView2 视口）调整为相同大小，HTML 的响应式布局按游戏窗口真实尺寸重排，
//!    DWM 缩略图按 1:1 映射，不再从固定 1280×720 拉伸。
//!
//! HTML 页通过 `get_new_launch_screen_state` 轮询同一份状态文件展示阶段/进度/控制台行。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, TRUE};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetClientRect, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetWindowLongPtrW,
    SetWindowPos,
    GWL_EXSTYLE, SM_CXVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// 后台 WebView2 窗口的 Tauri label。
const OVERLAY_WINDOW_LABEL: &str = "overlay-loading";
/// 后台窗口的初始大小（游戏窗口出现前 / 预启动阶段使用）。
const OVERLAY_WIDTH: i32 = 1280;
const OVERLAY_HEIGHT: i32 = 720;
/// 与 DLL 共用的状态文件（位于 `%TEMP%`）。
const STATUS_FILE: &str = "pz_overlay_status.txt";
/// 状态文件里最多展示的控制台行数（与 DLL/overlay-core 对齐）。
const MAX_LINES: usize = 6;
/// 尺寸同步轮询间隔：游戏窗口拖动 / 最大化时 50ms 内让 HTML 跟着重排。
const SIZE_SYNC_INTERVAL: Duration = Duration::from_millis(50);
/// 尺寸稳定这么久才写一条日志，避免拖动窗口时刷屏。
const SIZE_LOG_SETTLE: Duration = Duration::from_millis(300);
/// 过小的候选窗口（启动期闪屏 / 辅助窗）不参与同步，避免把 HTML 挤成窄条。
const MIN_GAME_CLIENT_WIDTH: i32 = 320;
const MIN_GAME_CLIENT_HEIGHT: i32 = 240;

/// 当前是否有新启动界面会话在进行。
static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
/// 当前游戏进程 PID（页面只做展示/诊断）。
static SESSION_PID: AtomicU32 = AtomicU32::new(0);
/// 后台 HTML 窗口句柄（0 = 没有）。写进状态文件交给 DLL 注册 DWM 缩略图。
static SOURCE_HWND: AtomicUsize = AtomicUsize::new(0);
/// 预启动：后台窗口已创建但还没被覆盖层会话接管（与模组兼容性检查并行）。
static PREWARMED: AtomicBool = AtomicBool::new(false);
/// 会话代号：每开始一次会话自增，上一轮的尺寸同步线程发现代号变化后自行退出。
static SESSION_GEN: AtomicU64 = AtomicU64::new(0);
/// 预启动窗口等待被覆盖层会话接管的安全上限；超时自动销毁，避免残留屏幕外窗口。
const PREWARM_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// 后台 HTML 源窗口句柄（供 `overlay_session` 写进状态文件）。
pub(crate) fn source_hwnd() -> Option<usize> {
    let hwnd = SOURCE_HWND.load(Ordering::Acquire);
    (hwnd != 0).then_some(hwnd)
}

/// 会话结束后状态文件会被删除；这里缓存最后一次会话状态，让后台 HTML 在等待
/// 游戏画面期间继续显示“加载完成 100%”，而不是闪回“准备中”。
static LAST_FINAL_STATE: Mutex<Option<NewLaunchScreenState>> = Mutex::new(None);

fn reset_last_final_state() {
    if let Ok(mut slot) = LAST_FINAL_STATE.lock() {
        *slot = None;
    }
}

/// 后台 `overlay-loading` 窗口当前是否仍在（可能处于预启动、会话中或会话结束后的复用缓存态）。
fn existing_overlay_hwnd(app: &AppHandle) -> Option<usize> {
    app.get_webview_window(OVERLAY_WINDOW_LABEL)
        .and_then(|window| window.hwnd().ok())
        .map(|raw| raw.0 as usize)
        .filter(|hwnd| *hwnd != 0)
}

/// 一次覆盖层会话的新启动界面守卫。
///
/// Drop 时**不再销毁后台窗口**：DLL 还要用 DWM 缩略图把 HTML 画面压到游戏呈现下一帧
/// （与旧覆盖层的最后一帧同一时机撤下），窗口留在屏幕外继续轮询状态，下一轮启动直接复用。
pub(crate) struct NewLaunchScreenGuard {
    source_hwnd: usize,
}

impl Drop for NewLaunchScreenGuard {
    fn drop(&mut self) {
        SESSION_ACTIVE.store(false, Ordering::SeqCst);
        PREWARMED.store(false, Ordering::SeqCst);
        SESSION_PID.store(0, Ordering::SeqCst);
        // 清掉句柄，避免下一轮（例如全屏模式禁用新启动界面时）状态文件还把 htmlsrc 写给 DLL；
        // 后台窗口本身仍保留，下一轮需要时按窗口 label 重新取句柄复用。
        SOURCE_HWND.store(0, Ordering::SeqCst);
        crate::launcher_log::info(&format!(
            "新启动界面：会话结束，后台 HTML 窗口保留等待游戏画面接管（源窗口=0x{:X}），下一轮启动直接复用。",
            self.source_hwnd
        ));
    }
}

/// 设置 › 通用 › 新启动界面 是否开启。默认开启。
fn enabled_in_settings() -> bool {
    crate::app_settings_path()
        .and_then(|path| crate::load_app_settings_at(&path))
        .map(|settings| settings.new_launch_screen)
        .unwrap_or(true)
}

/// 设置 › 游戏设置（options.ini）是否声明了真全屏。
///
/// 无边框窗口仍走 DWM 合成路径，按非全屏处理；只有在 `fullScreen=true` 且未开
/// 无边框（真全屏）时禁用新启动界面，改由旧覆盖层显示。
fn game_is_fullscreen() -> bool {
    matches!(crate::game_display_mode(), Some(crate::GameDisplayMode::Fullscreen))
}

/// 丢弃后台 HTML 窗口（关闭新启动界面设置 / 游戏设置为全屏时清理，不参与本轮启动）。
fn discard_overlay_window(app: &AppHandle) {
    if SESSION_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    PREWARMED.store(false, Ordering::SeqCst);
    SOURCE_HWND.store(0, Ordering::SeqCst);
    reset_last_final_state();
    destroy_overlay_window(app);
}

/// 覆盖层会话找到游戏窗口后调用：设置开启时创建后台 HTML 窗口并把句柄交给 DLL。
/// 返回的守卫必须存活到会话结束；任何失败只写日志并返回 None（自动回退原 DLL 覆盖层）。
pub(crate) fn maybe_start(app: &AppHandle, pid: u32) -> Option<NewLaunchScreenGuard> {
    if !enabled_in_settings() {
        return None;
    }
    // 游戏设置为真全屏：禁用新启动界面，交给旧覆盖层（GL 绘制/真全屏路径）。
    if game_is_fullscreen() {
        crate::launcher_log::info(
            "新启动界面：游戏设置为全屏（options.ini fullScreen=true 且未开无边框），已禁用新启动界面，改用旧覆盖层显示。",
        );
        discard_overlay_window(app);
        return None;
    }

    // 复用已有后台窗口（预启动的，或上一轮会话结束后保留的），避免再等 WebView2 冷启动。
    let source = match existing_overlay_hwnd(app) {
        Some(hwnd) => {
            PREWARMED.store(false, Ordering::SeqCst);
            crate::launcher_log::info(&format!(
                "新启动界面：复用后台 HTML 窗口（PID {pid}，源窗口=0x{hwnd:X}）。"
            ));
            hwnd
        }
        None => {
            PREWARMED.store(false, Ordering::SeqCst);
            SOURCE_HWND.store(0, Ordering::SeqCst);
            match create_overlay_window(app) {
                Ok(hwnd) => hwnd,
                Err(error) => {
                    crate::launcher_log::warn(&format!(
                        "新启动界面：后台 WebView2 窗口创建失败，回退 DLL 覆盖层：{error}"
                    ));
                    return None;
                }
            }
        }
    };

    reset_last_final_state();
    SESSION_PID.store(pid, Ordering::SeqCst);
    SOURCE_HWND.store(source, Ordering::SeqCst);
    SESSION_ACTIVE.store(true, Ordering::SeqCst);
    let generation = SESSION_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    crate::launcher_log::info(&format!(
        "新启动界面：后台 HTML 窗口已就绪（PID {pid}，源窗口=0x{source:X}），等待 DLL 注册 DWM 缩略图。"
    ));
    start_size_sync(app, source, pid, generation);
    Some(NewLaunchScreenGuard {
        source_hwnd: source,
    })
}

/// 「预启动」：点击启动时与模组兼容性检查并行创建后台 WebView2 窗口并开始加载 HTML 页面。
/// 返回 true = 已预启动（或此前已经预启动/正在进行会话）；false = 设置未开启。
pub(crate) fn prewarm(app: &AppHandle) -> Result<bool, String> {
    if !enabled_in_settings() {
        discard_overlay_window(app);
        return Ok(false);
    }
    if game_is_fullscreen() {
        discard_overlay_window(app);
        return Ok(false);
    }
    if PREWARMED.load(Ordering::Acquire) || SESSION_ACTIVE.load(Ordering::Acquire) {
        return Ok(true);
    }
    let source = match existing_overlay_hwnd(app) {
        Some(hwnd) => {
            crate::launcher_log::info(&format!(
                "新启动界面：复用已保留的后台 HTML 窗口（源窗口=0x{hwnd:X}），无需重新创建 WebView2。"
            ));
            hwnd
        }
        None => create_overlay_window(app)?,
    };
    reset_last_final_state();
    SOURCE_HWND.store(source, Ordering::SeqCst);
    PREWARMED.store(true, Ordering::SeqCst);
    crate::launcher_log::info(&format!(
        "新启动界面：后台 WebView2 窗口已预启动（源窗口=0x{source:X}），与启动前模组检查并行加载 HTML 页面。"
    ));
    let app_for_watchdog = app.clone();
    if let Err(error) = thread::Builder::new()
        .name("pz-new-launch-prewarm".to_string())
        .spawn(move || {
            let started = Instant::now();
            while PREWARMED.load(Ordering::Acquire) {
                if started.elapsed() >= PREWARM_TIMEOUT {
                    if PREWARMED.swap(false, Ordering::AcqRel)
                        && SOURCE_HWND
                            .compare_exchange(source, 0, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                    {
                        destroy_overlay_window(&app_for_watchdog);
                        crate::launcher_log::warn(
                            "新启动界面：预启动的后台窗口超过 15 分钟未被覆盖层会话接管，已销毁。",
                        );
                    }
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        })
    {
        crate::launcher_log::warn(&format!(
            "新启动界面：预启动超时看门狗线程启动失败：{error}"
        ));
    }
    Ok(true)
}

/// 取消尚未被覆盖层会话接管的预启动窗口（用户取消启动、启动失败或会话未接管时调用）。
pub(crate) fn cancel_prewarm(app: &AppHandle) {
    if SESSION_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    if !PREWARMED.swap(false, Ordering::AcqRel) {
        return;
    }
    let source = SOURCE_HWND.swap(0, Ordering::AcqRel);
    reset_last_final_state();
    destroy_overlay_window(app);
    crate::launcher_log::info(&format!(
        "新启动界面：已取消预启动的后台 HTML 窗口（源窗口=0x{source:X}）。"
    ));
}

/// 在主线程创建后台 WebView2 窗口并把它放到屏幕外显示（visible=true 才能让
/// Chromium 正常出帧；不能真正隐藏或最小化）。
fn create_overlay_window(app: &AppHandle) -> Result<usize, String> {
    let app_for_main = app.clone();
    let (sender, receiver) = mpsc::channel::<Result<usize, String>>();
    app.run_on_main_thread(move || {
        let _ = sender.send(create_overlay_window_on_main(&app_for_main));
    })
    .map_err(|error| format!("调度主线程失败：{error}"))?;
    receiver
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "等待主线程创建后台窗口超时".to_string())?
}

fn create_overlay_window_on_main(app: &AppHandle) -> Result<usize, String> {
    if app.get_webview_window(OVERLAY_WINDOW_LABEL).is_some() {
        return Err("已存在未清理的 overlay-loading 窗口".to_string());
    }

    // 与主窗口保持完全相同的 WebView2 环境选项：默认数据目录（Tauri 统一用
    // app_local_data_dir，`WEBVIEW2_USER_DATA_FOLDER` 若设置会覆盖两者）+ 主窗口
    // 配置里的 additionalBrowserArgs。环境选项不一致会触发 ERROR_INVALID_STATE。
    let main_browser_args = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .and_then(|window| window.additional_browser_args.clone());

    let mut builder = WebviewWindowBuilder::new(
        app,
        OVERLAY_WINDOW_LABEL,
        WebviewUrl::App("index.html?overlay=loading".into()),
    )
    .title("PZL2 New Launch Screen (experimental)")
    .inner_size(OVERLAY_WIDTH as f64, OVERLAY_HEIGHT as f64)
    // 直接创建在屏幕外，避免 visible(true) 时在桌面上闪一下。
    .position(-32000.0, -32000.0)
    .decorations(false)
    .shadow(false)
    .skip_taskbar(true)
    .resizable(false)
    .maximizable(false)
    .minimizable(false)
    .focusable(false)
    .focused(false)
    .visible(true);
    if let Some(args) = main_browser_args.as_deref() {
        builder = builder.additional_browser_args(args);
    }
    let window = builder
        .build()
        .map_err(|error| format!("WebviewWindowBuilder::build 失败：{error}"))?;

    let raw = window
        .hwnd()
        .map_err(|error| format!("获取窗口句柄失败：{error}"))?;
    let hwnd_raw = raw.0 as usize;
    // 加 TOOLWINDOW/NOACTIVATE，去掉任务栏与 Alt-Tab 身份，并确保窗口处于显示状态。
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next_style = ex_style | WS_EX_TOOLWINDOW.0 as isize | WS_EX_NOACTIVATE.0 as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_style);
        let (x, y) = offscreen_position();
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            OVERLAY_WIDTH,
            OVERLAY_HEIGHT,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        )
        .map_err(|error| format!("屏幕外定位后台窗口失败：{error}"))?;
    }
    crate::launcher_log::info(&format!(
        "新启动界面：后台 WebView2 窗口已创建（hwnd=0x{hwnd_raw:X}，browser_args={:?}）。",
        main_browser_args.as_deref().unwrap_or("<wry default>")
    ));
    Ok(hwnd_raw)
}

/// 把后台窗口放到虚拟桌面右侧之外（完全不入画，但仍是 WS_VISIBLE）。
fn offscreen_position() -> (i32, i32) {
    unsafe {
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        if width <= 0 {
            return (-32000, -32000);
        }
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) + width + 64;
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN) + 64;
        (x, y)
    }
}

/// 会话期间持续把后台 HTML 窗口的客户区大小同步为游戏窗口客户区大小。
///
/// DWM 缩略图会把源窗口客户区缩放到游戏窗口客户区；此前 HTML 固定按 1280×720
/// 渲染，游戏窗口不是 16:9 或分辨率不同时画面会被拉伸、文字发虚。这里每 50ms
/// 读取一次游戏窗口客户区并调整后台窗口大小，WebView2 视口随之变化，HTML 的
/// 响应式布局按游戏窗口真实尺寸重排，缩略图则 1:1 映射。
fn start_size_sync(app: &AppHandle, source: usize, pid: u32, generation: u64) {
    let app = app.clone();
    let result = thread::Builder::new()
        .name("pz-new-launch-resize".to_string())
        .spawn(move || {
            let mut applied: Option<(i32, i32)> = None;
            let mut logged: Option<(i32, i32)> = None;
            let mut error_logged = false;
            let mut changed_at = Instant::now();
            while SESSION_ACTIVE.load(Ordering::Acquire)
                && SESSION_GEN.load(Ordering::Acquire) == generation
                && SOURCE_HWND.load(Ordering::Acquire) == source
            {
                if let Some(size) = game_client_size(pid) {
                    if applied != Some(size) {
                        match resize_overlay_window(&app, size.0, size.1) {
                            Ok(()) => {
                                applied = Some(size);
                                logged = None;
                                error_logged = false;
                                changed_at = Instant::now();
                            }
                            Err(error) => {
                                if !error_logged {
                                    error_logged = true;
                                    crate::launcher_log::warn(&format!(
                                        "新启动界面：同步后台 HTML 窗口尺寸失败（{}×{}）：{error}",
                                        size.0, size.1
                                    ));
                                }
                            }
                        }
                    }
                    if applied == Some(size)
                        && logged != Some(size)
                        && changed_at.elapsed() >= SIZE_LOG_SETTLE
                    {
                        logged = Some(size);
                        crate::launcher_log::info(&format!(
                            "新启动界面：后台 HTML 窗口已同步为游戏客户区 {}×{}，响应式布局实时重排。",
                            size.0, size.1
                        ));
                    }
                }
                thread::sleep(SIZE_SYNC_INTERVAL);
            }
        });
    if let Err(error) = result {
        crate::launcher_log::warn(&format!("新启动界面：尺寸同步线程启动失败：{error}"));
    }
}

/// 调整后台窗口大小，保持屏幕外位置不变（Tauri 会连同 WebView2 视口一起调整）。
fn resize_overlay_window(app: &AppHandle, width: i32, height: i32) -> Result<(), String> {
    let window = app
        .get_webview_window(OVERLAY_WINDOW_LABEL)
        .ok_or_else(|| "后台窗口不存在".to_string())?;
    window
        .set_size(tauri::PhysicalSize::new(width as u32, height as u32))
        .map_err(|error| format!("{error}"))
}

/// 取游戏进程可见顶层窗口中客户区最大的那个的尺寸（物理像素）。
/// 忽略最小化窗口和 `#` 开头的系统对话框，避免把闪屏或对话框当成游戏窗口。
fn game_client_size(pid: u32) -> Option<(i32, i32)> {
    struct Search {
        pid: u32,
        best: Option<(i32, i32, i64)>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut window_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut window_pid)) };
        if window_pid != search.pid {
            return TRUE;
        }
        if !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { IsIconic(hwnd).as_bool() } {
            return TRUE;
        }
        let mut class_buffer = [0u16; 16];
        let class_length = unsafe { GetClassNameW(hwnd, &mut class_buffer) } as usize;
        if class_length > 0 && class_buffer[0] == b'#' as u16 {
            return TRUE;
        }
        // 与覆盖层会话的“游戏窗口出现”判定保持一致：忽略没有标题的辅助窗口。
        if unsafe { GetWindowTextLengthW(hwnd) } <= 0 {
            return TRUE;
        }
        let mut client = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            return TRUE;
        }
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        if width < MIN_GAME_CLIENT_WIDTH || height < MIN_GAME_CLIENT_HEIGHT {
            return TRUE;
        }
        let area = i64::from(width) * i64::from(height);
        if search.best.map_or(true, |(_, _, best)| area > best) {
            search.best = Some((width, height, area));
        }
        TRUE
    }

    let mut search = Search { pid, best: None };
    // SAFETY: 回调只在本次调用期间借用 search，EnumWindows 返回后不再引用。
    let _ = unsafe { EnumWindows(Some(callback), LPARAM(&mut search as *mut Search as isize)) };
    search.best.map(|(width, height, _)| (width, height))
}

fn destroy_overlay_window(app: &AppHandle) {
    let app_for_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = app_for_main.get_webview_window(OVERLAY_WINDOW_LABEL) {
            if let Err(error) = window.destroy() {
                crate::launcher_log::warn(&format!("新启动界面：销毁后台窗口失败：{error}"));
            }
        }
    });
}

/// HTML 加载页轮询的状态快照（字段名 camelCase 给前端）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NewLaunchScreenState {
    active: bool,
    prewarmed: bool,
    /// 会话已结束、保留缩略图等待游戏呈现下一帧：页面保持最后的“加载完成”画面。
    holding: bool,
    phase: String,
    progress: f32,
    has_progress: bool,
    lines: Vec<String>,
    elapsed_ms: u64,
    background: String,
    pid: Option<u32>,
    status_age_ms: u64,
}

#[derive(Default)]
struct StatusSnapshot {
    beat_ms: Option<u64>,
    session_ms: Option<u64>,
    phase: String,
    progress: Option<f32>,
    lines: Vec<String>,
    background: Option<String>,
}

fn read_status_snapshot() -> StatusSnapshot {
    let path = std::env::temp_dir().join(STATUS_FILE);
    let Ok(content) = std::fs::read_to_string(path) else {
        return StatusSnapshot::default();
    };
    parse_status_snapshot(&content)
}

/// 解析 `pz_overlay_status.txt` 的纯文本版本（单独拆出来便于单元测试）。
fn parse_status_snapshot(content: &str) -> StatusSnapshot {
    let mut snapshot = StatusSnapshot::default();
    for line in content.lines() {
        if let Some(value) = line.strip_prefix("beat=") {
            snapshot.beat_ms = value.trim().parse().ok();
        } else if let Some(value) = line.strip_prefix("session=") {
            snapshot.session_ms = value.trim().parse().ok();
        } else if let Some(value) = line.strip_prefix("phase=") {
            snapshot.phase = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("progress=") {
            snapshot.progress = value.trim().parse().ok();
        } else if let Some(value) = line.strip_prefix("line=") {
            if snapshot.lines.len() < MAX_LINES {
                snapshot.lines.push(value.trim().to_string());
            }
        } else if let Some(value) = line.strip_prefix("bgcolor=") {
            snapshot.background = crate::normalize_overlay_background_color(value);
        }
    }
    snapshot
}

/// 后台 HTML 加载页（`index.html?overlay=loading`）每 ~100ms 轮询一次。
#[tauri::command]
pub(crate) fn get_new_launch_screen_state() -> NewLaunchScreenState {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let snapshot = read_status_snapshot();
    let background = snapshot
        .background
        .clone()
        .or_else(|| {
            crate::app_settings_path()
                .and_then(|path| crate::load_app_settings_at(&path))
                .ok()
                .and_then(|settings| settings.overlay_background_color)
                .and_then(|value| crate::normalize_overlay_background_color(&value))
        })
        .unwrap_or_else(|| crate::DEFAULT_OVERLAY_BACKGROUND_COLOR.to_string());
    let pid = match SESSION_PID.load(Ordering::Relaxed) {
        0 => None,
        value => Some(value),
    };
    let active = SESSION_ACTIVE.load(Ordering::Relaxed);
    let prewarmed = PREWARMED.load(Ordering::Relaxed);
    let has_snapshot = snapshot.beat_ms.is_some()
        || snapshot.session_ms.is_some()
        || !snapshot.phase.is_empty()
        || snapshot.progress.is_some()
        || !snapshot.lines.is_empty();
    let state = NewLaunchScreenState {
        active,
        prewarmed,
        holding: false,
        phase: if snapshot.phase.is_empty() {
            "准备中".to_string()
        } else {
            snapshot.phase.clone()
        },
        progress: snapshot.progress.unwrap_or(0.0).clamp(0.0, 1.0),
        has_progress: snapshot.progress.is_some(),
        lines: snapshot.lines,
        elapsed_ms: snapshot
            .session_ms
            .map(|session| now_ms.saturating_sub(session))
            .unwrap_or(0),
        background,
        pid,
        status_age_ms: snapshot
            .beat_ms
            .map(|beat| now_ms.saturating_sub(beat))
            .unwrap_or(u64::MAX),
    };
    if active || prewarmed || has_snapshot {
        if has_snapshot {
            if let Ok(mut slot) = LAST_FINAL_STATE.lock() {
                *slot = Some(state.clone());
            }
        }
        state
    } else if let Some(mut cached) = LAST_FINAL_STATE
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
    {
        // 会话结束：保持最后一帧“加载完成 100%”，等待 DLL 在游戏呈现下一帧后注销缩略图。
        cached.active = false;
        cached.prewarmed = false;
        cached.holding = true;
        cached.phase = "加载完成".to_string();
        cached.progress = 1.0;
        cached.has_progress = true;
        cached
    } else {
        state
    }
}

/// 启动前预启动：与模组兼容性检查并行创建后台 WebView2 窗口并加载 HTML 页面。
#[tauri::command(async)]
pub(crate) fn prewarm_new_launch_screen(app: AppHandle) -> Result<bool, String> {
    prewarm(&app)
}

/// 取消尚未被覆盖层会话接管的预启动窗口。
#[tauri::command(async)]
pub(crate) fn cancel_new_launch_screen(app: AppHandle) {
    cancel_prewarm(&app);
}

#[cfg(test)]
mod tests {
    use super::{parse_status_snapshot, MAX_LINES};

    #[test]
    fn parses_overlay_status_for_the_html_page() {
        let content = "\
beat=1700000000000
session=1699999999000
progress=0.420
phase=注入游戏类 · 注入 42/100
bgcolor=#1e90ff
line=第一行
line=第二行
line=第三行
line=第四行
line=第五行
line=第六行
line=第七行
";
        let snapshot = parse_status_snapshot(content);
        assert_eq!(snapshot.beat_ms, Some(1_700_000_000_000));
        assert_eq!(snapshot.session_ms, Some(1_699_999_999_000));
        assert_eq!(snapshot.progress, Some(0.42));
        assert_eq!(snapshot.phase, "注入游戏类 · 注入 42/100");
        assert_eq!(snapshot.background.as_deref(), Some("#1E90FF"));
        assert_eq!(snapshot.lines.len(), MAX_LINES);
        assert_eq!(snapshot.lines.first().map(String::as_str), Some("第一行"));
        assert_eq!(snapshot.lines.last().map(String::as_str), Some("第六行"));
    }

    #[test]
    fn missing_status_file_fields_use_defaults() {
        let snapshot = parse_status_snapshot("");
        assert!(snapshot.progress.is_none());
        assert!(snapshot.phase.is_empty());
        assert!(snapshot.lines.is_empty());
        assert!(snapshot.background.is_none());
    }
}
