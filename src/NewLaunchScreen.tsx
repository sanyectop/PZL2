import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import "./NewLaunchScreen.css";

/** 与 Rust 侧 `new_launch_screen::NewLaunchScreenState` 对应（camelCase）。 */
type NewLaunchScreenState = {
  active: boolean;
  prewarmed: boolean;
  phase: string;
  progress: number;
  hasProgress: boolean;
  lines: string[];
  elapsedMs: number;
  background: string;
  pid: number | null;
  statusAgeMs: number;
};

const INITIAL_STATE: NewLaunchScreenState = {
  active: false,
  prewarmed: false,
  phase: "准备中",
  progress: 0,
  hasProgress: false,
  lines: [],
  elapsedMs: 0,
  background: "#FF0000",
  pid: null,
  statusAgeMs: Number.MAX_SAFE_INTEGER,
};

const LOGO_SRC = "/icons/pzm-logo.png";

function formatElapsed(ms: number): string {
  const totalSeconds = Math.max(0, ms) / 1000;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds - minutes * 60;
  return `${String(minutes).padStart(2, "0")}:${seconds.toFixed(1).padStart(4, "0")}`;
}

/**
 * 「新启动界面（实验性）」的后台 HTML 页面。
 *
 * 由 `new_launch_screen.rs` 在一个屏幕外的 WebView2 窗口里加载
 * （`index.html?overlay=loading`），画面经 DWM 缩略图合成到游戏窗口客户区。
 * 这里只负责把状态文件里的阶段/进度/控制台行渲染出来，配色与官网一致：
 * 深色黑白、细线分隔，只有 Logo 保留品牌色。
 */
export default function NewLaunchScreen() {
  const [state, setState] = useState<NewLaunchScreenState>(INITIAL_STATE);
  const [backendError, setBackendError] = useState<string | null>(null);

  useEffect(() => {
    // 可行性验证：后台 HTML 页真正加载/渲染成功时在 launcher.log 里留一条记录。
    void invoke("log_frontend_message", {
      level: "info",
      message: "[新启动界面] 后台 WebView2 HTML 页已渲染",
    }).catch(() => {});

    let active = true;
    let inFlight = false;

    const poll = async () => {
      if (!active || inFlight) {
        return;
      }
      inFlight = true;
      try {
        const next = await invoke<NewLaunchScreenState>("get_new_launch_screen_state");
        if (active) {
          setState(next);
          setBackendError(null);
        }
      } catch (error: unknown) {
        if (active) {
          setBackendError(error instanceof Error ? error.message : String(error));
        }
      } finally {
        inFlight = false;
      }
    };

    void poll();
    const timer = window.setInterval(() => void poll(), 100);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, []);

  const percent = Math.round(state.progress * 100);
  const statusText = backendError
    ? `状态读取失败：${backendError}`
    : state.active
      ? "后台 WebView2 渲染中 · DWM 缩略图合成"
      : state.prewarmed
        ? "后台已预启动 · 等待游戏进程"
        : "等待覆盖层会话";
  const statusState = backendError ? "error" : state.active ? "online" : "idle";
  const subphase = state.hasProgress
    ? `ZombieBuddy 注入进度 ${percent}%`
    : state.prewarmed && !state.active
      ? "后台页面已预启动，等待游戏进程…"
      : "等待 ZombieBuddy 输出进度…";

  return (
    <div className="nls-root">
      <header className="nls-header">
        <div className="nls-brand">
          <img className="nls-brand-logo" src={LOGO_SRC} alt="" width={28} height={28} />
          <span className="nls-brand-name">Plain Zomboid Launcher 2</span>
        </div>
        <span className="nls-tag">新启动界面 · 实验性</span>
      </header>

      <main className="nls-main">
        <img className="nls-logo" src={LOGO_SRC} alt="" width={64} height={64} />
        <h1 className="nls-phase">{state.phase}</h1>
        <p className="nls-subphase">{subphase}</p>

        <div
          className="nls-progress"
          data-indeterminate={state.hasProgress ? "false" : "true"}
          role="progressbar"
          aria-label="ZombieBuddy 注入进度"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={state.hasProgress ? percent : undefined}
        >
          <div
            className="nls-progress-fill"
            style={
              state.hasProgress ? { width: `${Math.max(2, percent)}%` } : undefined
            }
          />
        </div>
        <div className="nls-progress-meta">
          <span className="nls-percent">{state.hasProgress ? `${percent}%` : "准备中"}</span>
          <span>已用时 {formatElapsed(state.elapsedMs)}</span>
        </div>
      </main>

      <section className="nls-console" aria-label="控制台输出">
        <div className="nls-console-head">
          <span className="nls-console-title">控制台输出</span>
          <span className="nls-console-count">
            {state.lines.length > 0 ? `最近 ${state.lines.length} 行` : ""}
          </span>
        </div>
        {state.lines.length === 0 ? (
          <div className="nls-console-empty">等待游戏控制台输出…</div>
        ) : (
          state.lines.map((line, index) => (
            <div
              className="nls-console-line"
              data-latest={index === state.lines.length - 1 ? "true" : "false"}
              key={`${index}-${line}`}
            >
              {line}
            </div>
          ))
        )}
      </section>

      <footer className="nls-footer">
        <span className="nls-status">
          <i className="nls-status-dot" data-state={statusState} aria-hidden="true" />
          <span className="nls-status-text" data-state={statusState}>
            {statusText}
          </span>
        </span>
        <span className="nls-footer-meta">
          {state.pid ? `游戏 PID ${state.pid}` : "等待游戏进程"} · 背景色 {state.background}
        </span>
      </footer>
    </div>
  );
}
