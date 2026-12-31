import assert from "node:assert/strict";
import test from "node:test";
import type { ModSecurityItem } from "../src/app/types.ts";
import {
  formatModSecurityBytes,
  modSecurityChangeLabel,
  modSecurityLogFileName,
  modSecurityScanStatusLabel,
  modSecuritySeverityLabel,
  modSecuritySourceLabel,
  modSecurityVerdictLabel,
  sortModSecurityItems,
  summarizeModSecurity,
} from "../src/modSecurity.ts";
import { appSource, rustSource } from "./sourceText.ts";

function item(overrides: Partial<ModSecurityItem>): ModSecurityItem {
  return {
    key: "k",
    name: "Mod",
    modId: "mod",
    source: "workshop",
    workshopId: "1",
    rootPath: "C:/x",
    verdict: "clean",
    filesScanned: 1,
    totalBytes: 10,
    findings: [],
    changes: [],
    firstScan: false,
    ...overrides,
  };
}

test("labels avoid 'virus/clean' wording and map verdicts to review language", () => {
  assert.equal(modSecurityVerdictLabel("high"), "检出高风险特征");
  assert.equal(modSecurityVerdictLabel("review"), "建议复核");
  assert.equal(modSecurityVerdictLabel("notice"), "有提示");
  assert.equal(modSecurityVerdictLabel("clean"), "未发现风险特征");
  assert.equal(modSecuritySeverityLabel("high"), "高");
  assert.equal(modSecuritySeverityLabel("info"), "信息");
  assert.equal(modSecurityChangeLabel("added"), "新增");
  assert.equal(modSecurityChangeLabel("modified"), "变更");
  assert.equal(modSecurityChangeLabel("removed"), "移除");
  assert.equal(modSecuritySourceLabel("workshop"), "创意工坊");
  assert.equal(modSecuritySourceLabel("local"), "本地");
  assert.equal(modSecurityScanStatusLabel(3, 10), "正在扫描模组：3 / 10");
  assert.equal(
    modSecurityLogFileName("C:\\Users\\Demo\\Zomboid\\.pzmanager\\mod-security-logs\\scan-20261226-153012-123.json"),
    "scan-20261226-153012-123.json",
  );
  assert.equal(modSecurityLogFileName("/home/demo/.pzmanager/mod-security-logs/scan-1.json"), "scan-1.json");
  assert.equal(modSecurityLogFileName(null), "");
});

test("sorts risky mods first and keeps name order inside the same verdict", () => {
  const sorted = sortModSecurityItems([
    item({ key: "c1", name: "Zeta", verdict: "clean" }),
    item({ key: "h1", name: "Bravo", verdict: "high" }),
    item({ key: "r1", name: "Alpha", verdict: "review" }),
    item({ key: "h2", name: "Alpha", verdict: "high" }),
    item({ key: "c2", name: "Beta", verdict: "clean" }),
  ]);
  assert.deepEqual(
    sorted.map((entry) => entry.key),
    ["h2", "h1", "r1", "c2", "c1"],
  );
});

test("summarizes verdict counts and counts mods with medium/high changes", () => {
  const summary = summarizeModSecurity([
    item({ key: "1", verdict: "high" }),
    item({ key: "2", verdict: "review", changes: [{ kind: "modified", severity: "medium", path: "a.jar", detail: "" }] }),
    item({ key: "3", verdict: "notice", changes: [{ kind: "added", severity: "low", path: "b.lua", detail: "" }] }),
    item({ key: "4", verdict: "clean", changes: [{ kind: "removed", severity: "info", path: "c.zip", detail: "" }] }),
    item({ key: "5", verdict: "clean" }),
  ]);
  assert.deepEqual(summary, { total: 5, high: 1, review: 1, notice: 1, clean: 2, changed: 1 });
});

test("formats byte sizes compactly", () => {
  assert.equal(formatModSecurityBytes(0), "0 B");
  assert.equal(formatModSecurityBytes(512), "512 B");
  assert.equal(formatModSecurityBytes(1024), "1.00 KB");
  assert.equal(formatModSecurityBytes(1536), "1.50 KB");
  assert.equal(formatModSecurityBytes(1024 * 1024 * 12.34), "12.3 MB");
  assert.equal(formatModSecurityBytes(1024 * 1024 * 881), "881 MB");
});

test("wires the static scan command, event and experimental settings entry", () => {
  // 前端：调用命令、监听事件、入口。
  assert.match(appSource, /invoke<number>\("start_mod_security_scan"\)/);
  assert.match(appSource, /invoke<ModSecurityReport \| null>\("get_mod_security_report"\)/);
  assert.match(appSource, /"mod-security-scan-update"/);
  assert.match(appSource, /invoke<string>\("open_mod_security_log_folder"\)/);
  // 2026-12-26 用户要求：模组安全扫描从「模组管理」侧栏移到「设置 › 实验性功能」页，
  // 作为其中的一节（带实验性角标），进入该页时读取上次报告。侧栏不再有「安全扫描」入口。
  assert.match(
    appSource,
    /<SettingsSection\s+title="模组安全扫描"\s+titleExtra=\{<Badge colorPalette="orange" size="sm">实验性<\/Badge>\}\s*>\s*\{renderModSecuritySection\(\)\}\s*<\/SettingsSection>/,
  );
  assert.match(appSource, /function renderModSecuritySection\(\)/);
  assert.match(
    appSource,
    /if \(activePage !== "settings" \|\| settingsPage !== "experimental"\) return;\s*void loadModSecurityReport\(\);/,
  );
  assert.doesNotMatch(appSource, /setModManagementPage\("security"\)/);
  assert.doesNotMatch(appSource, />安全扫描<\/Button>/);

  // 后端：命令注册、模块与事件/文件命名；每次扫描存档到专用日志文件夹并按份数清理。
  assert.match(rustSource, /mod_security::start_mod_security_scan,/);
  assert.match(rustSource, /mod_security::get_mod_security_report,/);
  assert.match(rustSource, /mod_security::open_mod_security_log_folder,/);
  assert.match(rustSource, /"mod-security-scan-update"/);
  assert.match(rustSource, /mod-security-state\.json/);
  assert.match(rustSource, /mod-security-logs/);
  assert.match(rustSource, /const MAX_SCAN_LOGS: usize = 60;/);
  assert.match(rustSource, /prune_scan_logs\(&logs_dir, MAX_SCAN_LOGS, &file_name\)/);
});
