/** 启动卡片上的阶段式进度：分段进度条 + 一行实时说明，替代点下「启动游戏」后的转圈。
 *
 *  从点下按钮到游戏窗口出现，启动器依次经过 `LAUNCH_STAGES` 里的几个阶段；`progress`
 *  只往前走（见 gameProcess.ts 的 `mergeLaunchProgress`），这里照着画：
 *
 *    正在启动                2/4      ← 标题行右侧要让开面板右上角的图标按钮（见 CSS）
 *    [━━━][███][   ][   ]  写入启动配置  ← 走过的段填满、当前段来回扫光、阶段名固定宽度
 *    正在应用光影包设置…                  ← 此刻在做什么，单行截断（完整在 title 里）
 *
 *  卡片高度由 `.pz-launch-card-button` 的 min-height 定死，这三行合起来不超过它，
 *  所以启动前后卡片不会跳。 */
import { HStack, Stack, Text } from "@chakra-ui/react";
import {
  LAUNCH_STAGES,
  launchStageIndex,
  launchStageLabel,
  type LaunchProgressState,
} from "../gameProcess";

export function LaunchProgressView({ progress }: { progress: LaunchProgressState }) {
  const current = launchStageIndex(progress.stage);
  const stageLabel = launchStageLabel(progress.stage);
  return (
    <Stack className="pz-launch-progress" gap="1" width="100%">
      <HStack align="baseline" className="pz-launch-progress-head" gap="2" justify="space-between">
        <Text className="pz-launch-card-title">正在启动</Text>
        <Text className="pz-launch-progress-step">
          {current + 1}/{LAUNCH_STAGES.length}
        </Text>
      </HStack>
      <HStack align="center" gap="2" width="100%">
        <div
          aria-label={`启动进度：${stageLabel}（第 ${current + 1}/${LAUNCH_STAGES.length} 步）`}
          aria-valuemax={LAUNCH_STAGES.length}
          aria-valuemin={0}
          aria-valuenow={current}
          className="pz-launch-progress-track"
          role="progressbar"
        >
          {LAUNCH_STAGES.map((stage, index) => (
            <span
              className={`pz-launch-progress-segment${
                index < current ? " is-done" : index === current ? " is-active" : ""
              }`}
              key={stage}
              title={launchStageLabel(stage)}
            />
          ))}
        </div>
        <Text className="pz-launch-progress-stage">{stageLabel}</Text>
      </HStack>
      <Text className="pz-launch-progress-detail" title={progress.detail}>
        {progress.detail}
      </Text>
    </Stack>
  );
}
