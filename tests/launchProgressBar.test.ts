import assert from "node:assert/strict";
import test from "node:test";

import { appSource, cssSource, rustSource } from "./sourceText.ts";

// 2026-12-26 用户反馈：点下「启动游戏」后只有一个转圈，看不出启动器此刻在做什么。
// 现在卡片上是阶段式进度条 + 一行实时说明，进度由后端的 launch-progress 事件和
// 覆盖层会话的阶段消息推进。

test("launch card shows a staged progress bar instead of a spinner after clicking launch", () => {
  assert.match(appSource, /<LaunchProgressView progress=\{launchProgress\} \/>/);
  // 启动按钮不再用 Chakra 的 loading（那是个转圈）；进行中靠 launchProgress 禁用。
  assert.doesNotMatch(appSource, /loading=\{launchingGame\}/);
  assert.match(appSource, /launchingGame \|\|\s*launchProgress !== null/);
  // 按钮虽 disabled，但带 is-launching：不套用禁用态的 0.5 透明度（进度条要清楚），
  // 悬停也不点亮粉色底和极光描边。
  assert.match(
    appSource,
    /pz-launch-card-button\$\{launchProgress !== null \? " is-launching" : ""\}/,
  );
  const launching = cssSource.slice(
    cssSource.indexOf(".pz-launch-card-button.is-launching:disabled {"),
    cssSource.indexOf("}", cssSource.indexOf(".pz-launch-card-button.is-launching:disabled {")),
  );
  assert.match(launching, /opacity:\s*1;/);
  assert.match(cssSource, /\.pz-launch-card-button\.is-launching:hover \{\s*background:\s*transparent !important;/);
  assert.match(
    cssSource,
    /\.pz-launch-command:has\(\.pz-launch-card-button:hover:not\(\.pz-launch-stop-button\):not\(\.is-launching\)\)::before \{\s*opacity: 1;/,
  );
  // 空闲时的「启动游戏 / Project Zomboid」两行仍在（launchVersionLabel 也钉着它们）。
  assert.match(appSource, /<Text className="pz-launch-card-title">启动游戏<\/Text>/);
});

test("progress bar is split by stage with a moving highlight on the current one", () => {
  // 分段按 LAUNCH_STAGES 渲染；走过的段、当前段各有状态类。
  assert.match(appSource, /LAUNCH_STAGES\.map\(\(stage, index\) =>/);
  assert.match(appSource, /index < current \? " is-done" : index === current \? " is-active" : ""/);
  assert.match(cssSource, /\.pz-launch-progress-segment\.is-done \{[\s\S]*?background: var\(--pz-pink-line\);/);
  assert.match(cssSource, /@keyframes pz-launch-progress-sweep \{/);
  // 动画尊重系统的「减少动态效果」。
  assert.match(
    cssSource,
    /@media \(prefers-reduced-motion: reduce\) \{\s*\.pz-launch-progress-segment\.is-active::after \{\s*opacity: 0\.6;\s*transform: none;\s*animation: none;/,
  );
  // 阶段名固定在进度条右侧；标题行右侧留出右上角两个图标按钮的位置，步数不会压在齿轮上。
  assert.match(appSource, /<Text className="pz-launch-progress-stage">\{stageLabel\}<\/Text>/);
  assert.match(cssSource, /\.pz-launch-progress-head \{\s*padding-right: 3\.5rem;/);
  const stageRule = cssSource.slice(
    cssSource.indexOf(".pz-launch-progress-stage {"),
    cssSource.indexOf("}", cssSource.indexOf(".pz-launch-progress-stage {")),
  );
  assert.match(stageRule, /flex: 0 0 4\.9rem;/);
  assert.match(stageRule, /text-align: right;/);
  // 说明文字单行截断，长句子不会把卡片撑高。
  const rule = cssSource.slice(
    cssSource.indexOf(".pz-launch-progress-detail {"),
    cssSource.indexOf("}", cssSource.indexOf(".pz-launch-progress-detail {")),
  );
  assert.match(rule, /white-space: nowrap/);
  assert.match(rule, /text-overflow: ellipsis/);
  assert.match(rule, /overflow: hidden/);
  // 不换行的长说明不得撑宽启动面板（否则启动瞬间卡片宽度会跳）。
  assert.match(rule, /contain: inline-size;/);
});

test("backend launch command reports every step and the frontend listens", () => {
  assert.match(rustSource, /pub\(crate\) const LAUNCH_PROGRESS_EVENT: &str = "launch-progress";/);
  // 步骤表里的每一步都有对应的报告调用。
  for (const stage of [
    "check", "steam-options", "launch-files", "java-command", "shaders",
    "auto-join", "memclean", "workshop-links", "spawn",
  ]) {
    assert.match(rustSource, new RegExp(`progress\\(\\s*"${stage}"`), stage);
  }
  assert.match(appSource, /listen<LaunchProgressEvent>\("launch-progress"/);
  // 会话等进程 / 等窗口 / 注入的文案也进了卡片；只在启动进行中采纳。
  assert.match(appSource, /launchProgressFromSession\(update\.phase, update\.message\)/);
  assert.match(appSource, /if \(!launchActiveRef\.current \|\| !event\.payload\) return;/);
});
