//! 「从游戏文件启动」时由启动器自己拉起 JVM，因此能直接拿到它的退出码与 stderr 尾部。
//!
//! JVM 初始化失败（agent 库找不到、参数不合法、堆申请不到）时进程活不过几百毫秒，
//! 前端 300ms 一拍的进程轮询根本看不见它——旧版只会报笼统的「15 秒内没有拉起游戏
//! 进程」，真实原因无从得知（2026-11-15 用户反馈：无法启动游戏，日志里只有超时）。
//! 这里记下本次拉起的进程与它的退出，由 `check_game_process` 带给前端：窗口还没出现
//! 进程就没了，直接把退出码和 stderr 尾部报出来。
//!
//! Steam 启动的游戏不是启动器的子进程，拿不到这些信息，不经过这里。

use std::io::Read;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// stderr 尾部保留上限：JVM 初始化失败的报错只有几行，模组刷屏只留结尾。
const STDERR_TAIL_BYTES: usize = 8 * 1024;
/// 进程起来后多久之内退掉算「启动即退出」：只有这种情况才落日志、才报给前端。
/// 正常游玩后的退出由覆盖层会话自己的收尾负责（停止原因 / 退出码 / 崩溃诊断）。
const EARLY_EXIT_WINDOW_MS: u64 = 180_000;
/// 写进启动器日志的 stderr 摘要上限（日志是行协议，尾部会被压成一行）。
const LOG_DETAIL_CHARS: usize = 1_200;

/// 本次「从游戏文件启动」拉起的进程（PID + 拉起时刻）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpawnedGame {
    pub pid: u32,
    spawned_at_ms: u64,
}

/// 已经退出的那次启动：`check_game_process` 原样带给前端。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LaunchExit {
    pub pid: u32,
    pub exit_code: Option<i32>,
    /// stderr 尾部（已裁剪，保留换行），没有任何输出时是空串。
    pub detail: String,
    /// 退出时刻（UNIX 毫秒）：前端用它确认这是本次启动的退出，不是上一次的。
    pub exited_at_ms: u64,
    /// 进程存活时长（毫秒）。
    pub lifetime_ms: u64,
}

impl SpawnedGame {
    pub(crate) fn now(pid: u32) -> Self {
        Self {
            pid,
            spawned_at_ms: unix_ms(),
        }
    }

    /// 进程退出后整理成一条记录。`exit_code` 为 None 表示连退出状态都没等到。
    pub(crate) fn exit(self, exit_code: Option<i32>, detail: String) -> LaunchExit {
        let exited_at_ms = unix_ms();
        LaunchExit {
            pid: self.pid,
            exit_code,
            detail,
            exited_at_ms,
            lifetime_ms: exited_at_ms.saturating_sub(self.spawned_at_ms),
        }
    }
}

/// 只保留最后 [`STDERR_TAIL_BYTES`] 字节的缓冲：游戏整局都在往 stderr 写，不能无限攒。
#[derive(Debug, Default)]
pub(crate) struct StderrTail {
    bytes: Vec<u8>,
}

impl StderrTail {
    pub(crate) fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        // 超过两倍上限才裁一次，均摊掉逐块裁剪的开销。
        if self.bytes.len() > STDERR_TAIL_BYTES * 2 {
            let keep_from = self.bytes.len() - STDERR_TAIL_BYTES;
            self.bytes.drain(..keep_from);
        }
    }

    /// 尾部文本。开头若是被截断的多字节字符（`from_utf8_lossy` 会补成 U+FFFD）则去掉，
    /// 免得报错第一行顶着一个乱码字符。
    pub(crate) fn text(&self) -> String {
        let start = self.bytes.len().saturating_sub(STDERR_TAIL_BYTES);
        String::from_utf8_lossy(&self.bytes[start..])
            .trim()
            .trim_start_matches('\u{fffd}')
            .trim_start()
            .to_string()
    }
}

/// 持续排空游戏的 stderr 管道直到对端关闭（进程退出）。没有人读的话管道写满后
/// 游戏往 stderr 写的线程会一直阻塞，所以这个循环必须活到 EOF。
pub(crate) fn drain_stderr<R: Read>(reader: R, tail: &mut StderrTail) {
    let mut reader = reader;
    let mut buffer = [0u8; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => tail.push(&buffer[..count]),
        }
    }
}

/// 压成一行、限长的 stderr 摘要（启动器日志是行协议）。
pub(crate) fn flatten_detail(detail: &str) -> String {
    let mut flat = String::new();
    for line in detail
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if !flat.is_empty() {
            flat.push_str(" | ");
        }
        flat.push_str(line);
        if flat.chars().count() > LOG_DETAIL_CHARS {
            break;
        }
    }
    if flat.chars().count() > LOG_DETAIL_CHARS {
        flat = flat.chars().take(LOG_DETAIL_CHARS).collect();
        flat.push('…');
    }
    flat
}

/// 进程退出时要落进启动器日志的级别与正文；不需要记时返回 None。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExitLogLevel {
    Warn,
    Error,
}

pub(crate) fn exit_log_entry(exit: &LaunchExit) -> Option<(ExitLogLevel, String)> {
    if exit.lifetime_ms > EARLY_EXIT_WINDOW_MS {
        return None;
    }
    let seconds = exit.lifetime_ms / 1000;
    let code = match exit.exit_code {
        Some(code) => code.to_string(),
        None => "等待失败".to_string(),
    };
    if exit.exit_code == Some(0) {
        return Some((
            ExitLogLevel::Warn,
            format!("游戏进程启动 {seconds} 秒后即退出（退出码 0），可能是在窗口出现前被关闭。"),
        ));
    }
    let mut line = format!(
        "游戏进程启动 {seconds} 秒后已退出（退出码 {code}），窗口未正常出现——多半是 JVM 没能初始化。"
    );
    let detail = flatten_detail(&exit.detail);
    if !detail.is_empty() {
        line.push_str(" stderr：");
        line.push_str(&detail);
    }
    Some((ExitLogLevel::Error, line))
}

/// 最近一次「从游戏文件启动」的退出记录（None = 还没退，或这次启动不是启动器拉起的）。
static LAST_EXIT: Mutex<Option<LaunchExit>> = Mutex::new(None);

/// 进程退出后调用：落日志并记下退出，等前端下次轮询来取。
pub(crate) fn record_game_launch_exit(exit: LaunchExit) {
    match exit_log_entry(&exit) {
        Some((ExitLogLevel::Error, line)) => crate::launcher_log::error(&line),
        Some((ExitLogLevel::Warn, line)) => crate::launcher_log::warn(&line),
        None => {}
    }
    if let Ok(mut last) = LAST_EXIT.lock() {
        *last = Some(exit);
    }
}

pub(crate) fn last_game_launch_exit() -> Option<LaunchExit> {
    LAST_EXIT.lock().ok().and_then(|last| last.clone())
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}
