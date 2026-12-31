//! 「通用 › 新启动界面（实验性）」：验证用 DWM 缩略图把后台 WebView2 窗口的
//! HTML 加载页合成进游戏窗口的可行性。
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
//!
//! HTML 页通过 `get_new_launch_screen_state` 轮询同一份状态文件展示阶段/进度/控制台行。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE,
    SM_CXVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// 后台 WebView2 窗口的 Tauri label。
const OVERLAY_WINDOW_LABEL: &str = "overlay-loading";
/// 与 DLL 共用的状态文件（位于 `%TEMP%`）。
const STATUS_FILE: &str = "pz_overlay_status.txt";
/// 状态文件里最多展示的控制台行数（与 DLL/overlay-core 对齐）。
const MAX_LINES: usize = 6;

/// 当前是否有新启动界面会话在进行。
static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
/// 当前游戏进程 PID（页面只做展示/诊断）。
static SESSION_PID: AtomicU32 = AtomicU32::new(0);
/// 后台 HTML 窗口句柄（0 = 没有）。写进状态文件交给 DLL 注册 DWM 缩略图。
static SOURCE_HWND: AtomicUsize = AtomicUsize::new(0);
/// 预启动：后台窗口已创建但还没被覆盖层会话接管（与模组兼容性检查并行）。
static PREWARMED: AtomicBool = AtomicBool::new(false);
/// 预启动窗口等待被覆盖层会话接管的安全上限；超时自动销毁，避免残留屏幕外窗口。
const PREWARM_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// 后台 HTML 源窗口句柄（供 `overlay_session` 写进状态文件）。
pub(crate) fn source_hwnd() -> Option<usize> {
    let hwnd = SOURCE_HWND.load(Ordering::Acquire);
    (hwnd != 0).then_some(hwnd)
}

/// 一次覆盖层会话的新启动界面守卫：Drop 时销毁后台窗口并清空句柄。
pub(crate) struct NewLaunchScreenGuard {
    app: AppHandle,
    source_hwnd: usize,
}

impl Drop for NewLaunchScreenGuard {
    fn drop(&mut self) {
        SESSION_ACTIVE.store(false, Ordering::SeqCst);
        PREWARMED.store(false, Ordering::SeqCst);
        SOURCE_HWND.store(0, Ordering::SeqCst);
        SESSION_PID.store(0, Ordering::SeqCst);
        destroy_overlay_window(&self.app);
        crate::launcher_log::info(&format!(
            "新启动界面：会话结束，后台窗口已请求销毁（源窗口=0x{:X}）。",
            self.source_hwnd
        ));
    }
}

/// 覆盖层会话找到游戏窗口后调用：设置开启时创建后台 HTML 窗口并把句柄交给 DLL。
/// 返回的守卫必须存活到会话结束；任何失败只写日志并返回 None（自动回退原 DLL 覆盖层）。
pub(crate) fn maybe_start(app: &AppHandle, pid: u32) -> Option<NewLaunchScreenGuard> {
    let enabled = crate::app_settings_path()
        .and_then(|path| crate::load_app_settings_at(&path))
        .map(|settings| settings.new_launch_screen)
        .unwrap_or(false);
    if !enabled {
        return None;
    }

    // 优先复用预启动（与模组检查并行创建）的后台窗口，避免在游戏窗口出现后再等 WebView2 冷启动。
    let prewarmed_hwnd = SOURCE_HWND.load(Ordering::Acquire);
    let reuse_prewarmed = PREWARMED.load(Ordering::Acquire)
        && prewarmed_hwnd != 0
        && app.get_webview_window(OVERLAY_WINDOW_LABEL).is_some();
    let source = if reuse_prewarmed {
        PREWARMED.store(false, Ordering::SeqCst);
        crate::launcher_log::info(&format!(
            "新启动界面：复用预启动的后台 HTML 窗口（PID {pid}，源窗口=0x{prewarmed_hwnd:X}）。"
        ));
        prewarmed_hwnd
    } else {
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
    };

    SESSION_PID.store(pid, Ordering::SeqCst);
    SOURCE_HWND.store(source, Ordering::SeqCst);
    SESSION_ACTIVE.store(true, Ordering::SeqCst);
    crate::launcher_log::info(&format!(
        "新启动界面：后台 HTML 窗口已就绪（PID {pid}，源窗口=0x{source:X}），等待 DLL 注册 DWM 缩略图。"
    ));
    Some(NewLaunchScreenGuard {
        app: app.clone(),
        source_hwnd: source,
    })
}

/// 「预启动」：点击启动时与模组兼容性检查并行创建后台 WebView2 窗口并开始加载 HTML 页面。
/// 返回 true = 已预启动（或此前已经预启动/正在进行会话）；false = 设置未开启。
pub(crate) fn prewarm(app: &AppHandle) -> Result<bool, String> {
    let enabled = crate::app_settings_path()
        .and_then(|path| crate::load_app_settings_at(&path))
        .map(|settings| settings.new_launch_screen)
        .unwrap_or(false);
    if !enabled {
        return Ok(false);
    }
    if PREWARMED.load(Ordering::Acquire) || SESSION_ACTIVE.load(Ordering::Acquire) {
        return Ok(true);
    }
    let source = create_overlay_window(app)?;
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
    .inner_size(1280.0, 720.0)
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
            1280,
            720,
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
    NewLaunchScreenState {
        active: SESSION_ACTIVE.load(Ordering::Relaxed),
        prewarmed: PREWARMED.load(Ordering::Relaxed),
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
