import assert from "node:assert/strict";
import test from "node:test";
import {
  LAUNCH_PREPARE_TIMEOUT_MS,
  LAUNCH_STAGES,
  LAUNCH_START_TIMEOUT_MS,
  isExitFromLaunch,
  launchExitedMessage,
  launchProgressFromSession,
  launchStageFor,
  launchStageIndex,
  launchStageLabel,
  launchTimeoutMessage,
  launchWaitStartForStage,
  mergeLaunchProgress,
  rejectWarningDialog,
  shouldBreakLaunchWait,
  shouldResetGameWindow,
  type LaunchedGameExit,
  type LaunchProgressState,
} from "../src/gameProcess.ts";

function launchedExit(overrides: Partial<LaunchedGameExit>): LaunchedGameExit {
  return { pid: 4242, exitCode: 1, detail: "", exitedAtMs: 0, lifetimeMs: 0, ...overrides };
}

test("launch exit is only trusted when it belongs to this launch", () => {
  // 没有记录（Steam 启动 / 进程还活着）
  assert.equal(isExitFromLaunch(null, 1000), false);
  assert.equal(isExitFromLaunch(undefined, 1000), false);
  // 上一次启动残留的退出记录不算
  assert.equal(isExitFromLaunch(launchedExit({ exitedAtMs: 999 }), 1000), false);
  assert.equal(isExitFromLaunch(launchedExit({ exitedAtMs: 1000 }), 1000), true);
  assert.equal(isExitFromLaunch(launchedExit({ exitedAtMs: 5000 }), 1000), true);
});

test("early launch exit message carries the exit code and stderr tail", () => {
  // 2026-11-15 用户反馈：JVM 初始化即败时只能报一句笼统的超时。现在带上真实原因。
  const message = launchExitedMessage(
    launchedExit({
      exitCode: 1,
      detail: "Error occurred during initialization of VM\nCould not find agent library zbNative",
    }),
  );
  assert.match(message, /窗口出现前就已退出（退出码 1）/);
  assert.ok(message.endsWith("Could not find agent library zbNative"));

  assert.match(launchExitedMessage(launchedExit({ exitCode: 1, detail: "  " })), /没有任何错误输出/);
  assert.match(launchExitedMessage(launchedExit({ exitCode: null, detail: "x" })), /退出码 未知/);

  // 太长只留结尾：JVM 的结论在最后几行。
  const long = launchExitedMessage(launchedExit({ detail: `${"a".repeat(2000)}\nlast line` }));
  assert.ok(long.endsWith("last line"));
  assert.ok(long.includes("…\n"));
  assert.ok(long.length < 1000);
});

test("steam launch timeout message tells a startup crash apart from steam not starting the game", () => {
  // Steam 拉起的游戏拿不到退出码：console.txt 被这次启动改写过 = 起过一次又闪退。
  assert.equal(launchTimeoutMessage(true, null), launchTimeoutMessage(true));
  const crashed = launchTimeoutMessage(true, { consoleUpdated: true, diagnosis: null });
  assert.match(crashed, /起过一次又退出/);
  assert.match(crashed, /hs_err/);
  assert.doesNotMatch(crashed, /可能是更新未完成或被拦截/);
  const diagnosed = launchTimeoutMessage(true, { consoleUpdated: true, diagnosis: "诊断：xxx" });
  assert.ok(diagnosed.endsWith("诊断：xxx"));
  // Steam 没起来时不看 console。
  assert.match(
    launchTimeoutMessage(false, { consoleUpdated: true, diagnosis: null }),
    /没有拉起 Steam/,
  );
});

test("reject warning dialog keeps game, ZombieBuddy and missing mods apart", () => {
  // 2026-12-26 用户反馈：Java 模组有没有被拒绝，得看 ZombieBuddy 自己的日志，不是 Lua 壳的
  // loading 行。只被 ZombieBuddy 拒绝时，不能写成「被游戏拒绝 / 版本要求」。
  const javaOnly = rejectWarningDialog({
    rejectedMods: [],
    blockedJavaMods: [
      { name: "ViewpointUI", reason: "之前在 ZombieBuddy 的审批里被拒绝，拒绝记录仍在生效" },
    ],
    missingMods: [],
  });
  assert.ok(javaOnly);
  assert.equal(javaOnly.title, "有模组被拒绝加载");
  assert.match(javaOnly.body, /Java 部分被 ZombieBuddy 拒绝加载的模组（1 个/);
  assert.match(javaOnly.body, /ViewpointUI（之前在 ZombieBuddy 的审批里被拒绝，拒绝记录仍在生效）/);
  assert.match(javaOnly.body, /%USERPROFILE%\\\.zombie_buddy\\mod_approvals\.json/);
  assert.doesNotMatch(javaOnly.body, /被游戏拒绝加载|版本要求/);

  // 三类都有：各占一段，互不混淆。
  const all = rejectWarningDialog({
    rejectedMods: ["BasileDoors3D"],
    blockedJavaMods: [{ name: "ViewpointUI", reason: "r" }],
    missingMods: ["GhostMod"],
  });
  const sections = all?.body.split("\n\n") ?? [];
  assert.equal(sections.length, 4);
  assert.match(sections[0], /^被游戏拒绝加载的模组（1 个[\s\S]*\nBasileDoors3D。/);
  assert.match(sections[1], /^Java 部分被 ZombieBuddy 拒绝加载的模组（1 个[\s\S]*\nViewpointUI（r）。/);
  assert.match(sections[2], /^启用了但本机找不到的模组（1 个[\s\S]*\nGhostMod。$/);
  assert.match(sections[3], /launcher\.log/);

  // 只有本机没装的：不叫「被拒绝」。
  const missingOnly = rejectWarningDialog({
    rejectedMods: [],
    blockedJavaMods: [],
    missingMods: ["GhostMod"],
  });
  assert.equal(missingOnly?.title, "有启用的模组本机未找到");

  // 超过 12 个只列前 12 个；空载荷不弹窗。
  const many = rejectWarningDialog({
    rejectedMods: Array.from({ length: 14 }, (_, index) => `Mod${index}`),
    blockedJavaMods: [],
    missingMods: [],
  });
  assert.match(many?.body ?? "", /Mod0、Mod1、[\s\S]*Mod11 等 14 个/);
  assert.doesNotMatch(many?.body ?? "", /Mod12/);
  assert.equal(rejectWarningDialog(null), null);
  assert.equal(rejectWarningDialog(undefined), null);
  assert.equal(
    rejectWarningDialog({ rejectedMods: [], blockedJavaMods: [], missingMods: [] }),
    null,
  );
  assert.equal(
    rejectWarningDialog({
      rejectedMods: [""],
      blockedJavaMods: [{ name: "", reason: "" }],
      missingMods: [""],
    }),
    null,
  );
});

test("launch progress maps backend steps and session phases onto the card stages", () => {
  // 四个阶段就是进度条的段数，顺序固定。
  assert.deepEqual([...LAUNCH_STAGES], ["prepare", "config", "launch", "window"]);
  assert.deepEqual(LAUNCH_STAGES.map((stage) => launchStageIndex(stage)), [0, 1, 2, 3]);
  assert.equal(launchStageLabel("config"), "写入启动配置");

  // 检查算准备；启动命令里的各步都落在「写入启动配置」；拉起游戏是下一段。
  assert.equal(launchStageFor("check"), "prepare");
  for (const stage of [
    "steam-options", "launch-files", "java-command", "shaders",
    "auto-join", "memclean", "workshop-links",
  ]) {
    assert.equal(launchStageFor(stage), "config", stage);
  }
  assert.equal(launchStageFor("spawn"), "launch");
  // 后端以后新增的步骤也归到启动配置那一段。
  assert.equal(launchStageFor("something-new"), "config");

  // 覆盖层会话等进程 / 等窗口 / 注入时自带的文案直接当说明。
  assert.deepEqual(launchProgressFromSession("waitingProcess", "等待游戏进程…"), {
    stage: "launch",
    detail: "等待游戏进程…",
  });
  assert.deepEqual(launchProgressFromSession("waitingWindow", "已找到游戏进程…"), {
    stage: "window",
    detail: "已找到游戏进程…",
  });
  assert.deepEqual(launchProgressFromSession("injecting", "正在注入覆盖层…"), {
    stage: "window",
    detail: "正在注入覆盖层…",
  });
  // 结束类事件不属于启动进度。
  for (const phase of ["finished", "game-exited", "error"]) {
    assert.equal(launchProgressFromSession(phase, "x"), null, phase);
  }
});

test("launch progress never moves backwards and does not churn on repeats", () => {
  const config: LaunchProgressState = { stage: "config", detail: "正在改写游戏启动配置…" };
  const launch: LaunchProgressState = { stage: "launch", detail: "已请求 Steam 启动，等待游戏进程…" };

  // 同一阶段换成最新的说明。
  assert.deepEqual(mergeLaunchProgress(config, { stage: "config", detail: "正在清理内存…" }), {
    stage: "config",
    detail: "正在清理内存…",
  });
  // 往前走。
  assert.equal(mergeLaunchProgress(config, launch), launch);
  // 晚到的旧阶段（例如卡住的启动命令才返回）不会让进度条倒退。
  assert.equal(mergeLaunchProgress(launch, config), launch);
  // 轮询每 0.3 秒重复报同一句话：原样返回同一个对象，不触发重渲染。
  assert.equal(mergeLaunchProgress(launch, { ...launch }), launch);
});

test("hides the stop button when the game window disappears", () => {
  assert.equal(shouldResetGameWindow(true, { running: false, windowReady: false }), true);
  assert.equal(shouldResetGameWindow(true, { running: true, windowReady: false }), true);
});

test("keeps the stop button while the game window is present", () => {
  assert.equal(shouldResetGameWindow(true, { running: true, windowReady: true }), false);
  assert.equal(shouldResetGameWindow(false, { running: true, windowReady: false }), false);
});

test("launch wait breaks only after the timeout with no game process", () => {
  // 15 秒内没见过游戏进程 → 熔断
  assert.equal(shouldBreakLaunchWait({ sawRunning: false, elapsedMs: 15_000 }), true);
  assert.equal(shouldBreakLaunchWait({ sawRunning: false, elapsedMs: 40_000 }), true);
  // 还没到点：继续等
  assert.equal(shouldBreakLaunchWait({ sawRunning: false, elapsedMs: 14_999 }), false);
  assert.equal(shouldBreakLaunchWait({ sawRunning: false, elapsedMs: 0 }), false);
  // 见过进程（哪怕后来退了）不熔断，交给原有的"游戏退出"分支处理
  assert.equal(shouldBreakLaunchWait({ sawRunning: true, elapsedMs: 60_000 }), false);
  // 自定义阈值
  assert.equal(
    shouldBreakLaunchWait({ sawRunning: false, elapsedMs: 5_000, timeoutMs: 5_000 }),
    true,
  );
});

test("launch timeout message points at the right culprit", () => {
  const steamDown = launchTimeoutMessage(false);
  assert.match(steamDown, /没有拉起 Steam/);
  assert.match(steamDown, /15 秒/);
  const steamUp = launchTimeoutMessage(true);
  assert.match(steamUp, /没有拉起游戏进程/);
  assert.match(steamUp, /Steam 正在运行/);
  assert.notEqual(steamDown, steamUp);
});

test("launch timeout default is 15 seconds", () => {
  assert.equal(LAUNCH_START_TIMEOUT_MS, 15_000);
});

test("launch wait only starts when the game is actually being spawned", () => {
  // 写配置 / 清理内存 / 映射工坊等前置步骤：计时还没开始，不能因为花了十几秒就熔断。
  for (const stage of [
    "check", "steam-options", "launch-files", "java-command",
    "shaders", "auto-join", "memclean", "workshop-links",
  ]) {
    assert.equal(launchWaitStartForStage(stage, null, 1_000), null, stage);
  }
  // 「spawn」= 开始拉起游戏：15 秒等待计时从这一刻起算。
  assert.equal(launchWaitStartForStage("spawn", null, 1_000), 1_000);
  // 已经起算过：后续（重复的 spawn / 别的阶段）不能把起点往后推。
  assert.equal(launchWaitStartForStage("spawn", 1_000, 9_999), 1_000);
  assert.equal(launchWaitStartForStage("memclean", 1_000, 9_999), 1_000);
  // 前置步骤的兜底上限只防命令彻底卡死，必须远大于拉起后的 15 秒。
  assert.ok(LAUNCH_PREPARE_TIMEOUT_MS > LAUNCH_START_TIMEOUT_MS * 4);
});
