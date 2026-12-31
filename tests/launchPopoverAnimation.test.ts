import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import test from "node:test";

import { appSource } from "./sourceText.ts";
const cssSource = readFileSync(
  fileURLToPath(new URL("../src/App.css", import.meta.url)),
  "utf8",
);

test("keeps the launch details popover mounted for animated open and close states", () => {
  assert.match(appSource, /pz-launch-popover-shell[^"]*pz-launch-details-popover/);
  // 启动设置弹层已删除，相关选项移到「设置 › 启动」。
  assert.doesNotMatch(appSource, /pz-launch-settings-popover/);
  assert.match(cssSource, /\.pz-launch-popover-shell\s*\{[\s\S]*?grid-template-rows:\s*0fr;[\s\S]*?opacity:\s*0;/);
  assert.match(cssSource, /\.pz-launch-popover-shell\.is-open\s*\{[\s\S]*?grid-template-rows:\s*1fr;[\s\S]*?opacity:\s*1;/);
});

test("the launch gear button jumps to 设置 › 启动", () => {
  assert.match(
    appSource,
    /aria-label="启动设置"[\s\S]{0,600}?switchSettingsPage\("startup"\)[\s\S]{0,300}?navigateToPage\("settings"\)/,
  );
});
