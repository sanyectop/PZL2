export function shouldResetGameWindow(
  gameWindowReady: boolean,
  status: { running: boolean; windowReady: boolean },
): boolean {
  return gameWindowReady && (!status.running || !status.windowReady);
}

/** 真正拉起游戏（后端 `spawn` 阶段）后等待游戏进程出现的上限：超过就熔断本次"等待启动"，
 *  让用户能立刻重试。15 秒足够 Steam 从协议调用到拉起游戏；超过基本是 Steam 没起、被拦或没装。
 *  写启动配置、清理内存、映射工坊这些前置步骤发生在拉起之前，不计入这 15 秒。 */
export const LAUNCH_START_TIMEOUT_MS = 15_000;

/** 前置步骤（写启动配置 / 清理内存 / 映射工坊）的兜底上限：只防启动命令彻底卡死，
 *  正常清理内存几秒内完成，不会触发；也不该让前置步骤算进拉起后的 15 秒等待。 */
export const LAUNCH_PREPARE_TIMEOUT_MS = 120_000;

/**
 *  等待计时的起点：后端进度走到 `spawn`（开始拉起游戏）这一刻才起算。
 *  之前已经起算过就保持不变；其他阶段返回 null（仍在写配置 / 清理内存等前置步骤）。
 */
export function launchWaitStartForStage(
  stage: string,
  startedAt: number | null,
  now: number,
): number | null {
  if (startedAt !== null) {
    return startedAt;
  }
  return stage === "spawn" ? now : null;
}

/** 是否需要熔断本次启动等待：只有在超时前始终没见过游戏进程才算。 */
export function shouldBreakLaunchWait({
  sawRunning,
  elapsedMs,
  timeoutMs = LAUNCH_START_TIMEOUT_MS,
}: {
  sawRunning: boolean;
  elapsedMs: number;
  timeoutMs?: number;
}): boolean {
  return !sawRunning && elapsedMs >= timeoutMs;
}

/** 熔断提示文案：Steam 都没起来和"Steam 在但游戏没拉起"是两种排查方向，分开说。
 *  `diagnosis` 是 Steam 启动熔断后的补充诊断：console.txt 在本次启动后被改写过，
 *  说明游戏其实起过一次又退了——这和"Steam 没把游戏拉起来"是两回事。 */
export function launchTimeoutMessage(
  steamRunning: boolean,
  diagnosis?: LaunchTimeoutDiagnosis | null,
): string {
  const seconds = Math.round(LAUNCH_START_TIMEOUT_MS / 1000);
  if (!steamRunning) {
    return `启动超时：${seconds} 秒内没有拉起 Steam，已中断本次启动等待。请确认 Steam 已安装并能正常启动，然后重试。`;
  }
  if (diagnosis?.consoleUpdated) {
    // 后端认出的崩溃签名自带"诊断："开头；认不出时给一条能照着做的排查方向。
    const advice = diagnosis.diagnosis?.trim() ||
      "请查看 console.txt 尾部与游戏目录下的 hs_err 日志；仍失败可先在「模组管理」停用最近新增或更新过的模组。";
    return `启动超时：${seconds} 秒内没有检测到游戏进程，已中断本次启动等待。游戏的 console.txt 在本次启动后有更新：游戏已经起过一次又退出了（启动后闪退），不是 Steam 没有拉起。${advice}`;
  }
  return `启动超时：${seconds} 秒内没有拉起游戏进程，已中断本次启动等待。Steam 正在运行，可能是更新未完成或被拦截，可直接重试。`;
}

/** Steam 启动熔断后的补充诊断（后端 `diagnose_launch_timeout`）。 */
export interface LaunchTimeoutDiagnosis {
  consoleUpdated: boolean;
  diagnosis: string | null;
}

/** 「从游戏文件启动」时启动器自己拉起的进程的退出记录（后端 `game_launch.rs`）。
 *  Steam 拉起的游戏不是启动器的子进程，拿不到这些信息。 */
export interface LaunchedGameExit {
  pid: number;
  exitCode: number | null;
  /** stderr 尾部（保留换行），没有任何输出时是空串。 */
  detail: string;
  /** 退出时刻（UNIX 毫秒）。 */
  exitedAtMs: number;
  lifetimeMs: number;
}

/** 这条退出记录是否属于本轮启动（不是上一次启动残留的）。 */
export function isExitFromLaunch(
  exit: LaunchedGameExit | null | undefined,
  watchStart: number,
): exit is LaunchedGameExit {
  return exit !== null && exit !== undefined && exit.exitedAtMs >= watchStart;
}

/** 提示里最多放多少字符的 stderr：JVM 的结论在最后几行，太长只留结尾。 */
const EXIT_DETAIL_CHARS = 600;

/** 进程在窗口出现前就退出时的提示：带上后端抓到的退出码与 stderr 尾部。 */
export function launchExitedMessage(exit: LaunchedGameExit): string {
  const code = exit.exitCode === null ? "未知" : String(exit.exitCode);
  const head = `游戏进程在窗口出现前就已退出（退出码 ${code}）`;
  const detail = exit.detail.trim();
  if (!detail) {
    return `${head}，且没有任何错误输出。`;
  }
  const shown = detail.length > EXIT_DETAIL_CHARS
    ? `…\n${detail.slice(-EXIT_DETAIL_CHARS)}`
    : detail;
  return `${head}：\n${shown}`;
}

/** 「有模组没加载」事件（后端 `overlay-reject-warning`）的载荷。
 *
 *  三类分开给，因为处理方式不同：游戏拒绝的要把游戏和模组更新到同一版本，ZombieBuddy
 *  拒绝的要去它的审批里重新允许，本机没有的要装回来。启动器自己禁用的模组
 *  （mod.info.disabled）不在其中——那是用户自己的操作，只记 launcher.log。 */
export interface RejectWarning {
  /** 游戏按 mod.info 的版本 / 依赖检查拒绝加载的模组 id。 */
  rejectedMods: string[];
  /** ZombieBuddy 拒绝加载 jar 的 Java 模组：Lua 部分照常加载，Java 部分没有生效。 */
  blockedJavaMods: { name: string; reason: string }[];
  /** default.txt 里启用着、本机却找不到的模组 id。 */
  missingMods: string[];
}

/** 弹窗里每一类最多列几个名字，其余用「等 N 个」带过。 */
const REJECT_WARNING_SHOWN = 12;

function rejectWarningList(items: string[]): string {
  const shown = items.slice(0, REJECT_WARNING_SHOWN).join("、");
  return items.length > REJECT_WARNING_SHOWN ? `${shown} 等 ${items.length} 个` : shown;
}

/** 收尾确认框的标题和正文；三类都为空时不弹。 */
export function rejectWarningDialog(
  warning: RejectWarning | null | undefined,
): { title: string; body: string } | null {
  const rejected = (warning?.rejectedMods ?? []).filter(Boolean);
  const blocked = (warning?.blockedJavaMods ?? []).filter((mod) => Boolean(mod?.name));
  const missing = (warning?.missingMods ?? []).filter(Boolean);
  const sections: string[] = [];
  if (rejected.length > 0) {
    sections.push(
      `被游戏拒绝加载的模组（${rejected.length} 个，常见原因：模组的版本要求高于当前游戏版本，或依赖链上指向了这类模组）：\n${rejectWarningList(rejected)}。\n如需恢复，请把游戏和模组更新到同一版本。`,
    );
  }
  if (blocked.length > 0) {
    sections.push(
      `Java 部分被 ZombieBuddy 拒绝加载的模组（${blocked.length} 个；它们的 Lua 部分已正常加载，只是 jar 没有生效）：\n${rejectWarningList(blocked.map((mod) => `${mod.name}（${mod.reason}）`))}。\n拒绝记录保存在 %USERPROFILE%\\.zombie_buddy\\mod_approvals.json；要恢复，请在 ZombieBuddy 的审批里重新允许这些模组。`,
    );
  }
  if (missing.length > 0) {
    sections.push(
      `启用了但本机找不到的模组（${missing.length} 个，没有安装，或已被移走）：\n${rejectWarningList(missing)}。`,
    );
  }
  if (sections.length === 0) return null;
  return {
    title: rejected.length > 0 || blocked.length > 0 ? "有模组被拒绝加载" : "有启用的模组本机未找到",
    body: `${sections.join("\n\n")}\n\n完整列表见启动器日志（launcher.log）。游戏将继续启动。`,
  };
}

/** 启动卡片上阶段式进度的一个阶段：从点下「启动游戏」到游戏窗口出现，依次经过。 */
export type LaunchStage = "prepare" | "config" | "launch" | "window";

/** 阶段顺序，也是进度条的段数。 */
export const LAUNCH_STAGES: readonly LaunchStage[] = ["prepare", "config", "launch", "window"];

const LAUNCH_STAGE_LABELS: Record<LaunchStage, string> = {
  prepare: "启动准备",
  config: "写入启动配置",
  launch: "拉起游戏",
  window: "等待游戏窗口",
};

export interface LaunchProgressState {
  stage: LaunchStage;
  /** 给用户看的一句话：此刻启动器在做什么。 */
  detail: string;
}

/** 后端 `launch-progress` 事件的载荷：`launch_project_zomboid` 每做一步发一次。 */
export interface LaunchProgressEvent {
  stage: string;
  message: string;
}

/** 阶段在进度条上的序号（0 起）。 */
export function launchStageIndex(stage: LaunchStage): number {
  const index = LAUNCH_STAGES.indexOf(stage);
  return index < 0 ? LAUNCH_STAGES.length - 1 : index;
}

export function launchStageLabel(stage: LaunchStage): string {
  return LAUNCH_STAGE_LABELS[stage] ?? stage;
}

/**
 *  后端步骤 → 卡片上的阶段。启动命令里的各步（Steam 启动项 / 启动文件 / java 命令 / 光影 /
 *  自动加入 / 清理内存 / 工坊映射）都算「写入启动配置」；以后后端新增步骤时不必改这里，
 *  自然落进这一段。
 */
export function launchStageFor(stage: string): LaunchStage {
  switch (stage) {
    case "check":
      return "prepare";
    case "spawn":
      return "launch";
    default:
      return "config";
  }
}

/**
 *  覆盖层会话的阶段消息 → 卡片进度。会话等进程、等窗口、注入时自带的文案直接拿来当说明；
 *  结束类事件（finished / game-exited / error）不属于启动进度，返回 null。
 */
export function launchProgressFromSession(
  phase: string,
  message: string,
): LaunchProgressState | null {
  switch (phase) {
    case "waitingProcess":
      return { stage: "launch", detail: message };
    case "waitingWindow":
    case "injecting":
    case "loading":
      return { stage: "window", detail: message };
    default:
      return null;
  }
}

/**
 *  合并一次进度更新：阶段只往前走（晚到或乱序的消息不会让进度条倒退），同一阶段内换成
 *  最新的说明；内容没变时原样返回当前对象，轮询每 0.3 秒重复报同一句话不会触发重渲染。
 */
export function mergeLaunchProgress(
  current: LaunchProgressState,
  next: LaunchProgressState,
): LaunchProgressState {
  if (current.stage === next.stage) {
    return current.detail === next.detail ? current : next;
  }
  return launchStageIndex(next.stage) > launchStageIndex(current.stage) ? next : current;
}
