/** 检测 / 模组 / 启动流程命令。 */
import { delay, emit } from "./bus";
import { modPosterPng } from "./media";
import {
  appendLog, detection, game, jarMods, luaMods, memory, modPresets, settings,
} from "./state";
import { launchGame, startJarScan, startOverlaySession, stopGame } from "./operations";
import type { LuaModEntry, ModPreset, ModSecurityItem, ModSecurityReport } from "../../src/app/types";

let lastModSecurityReport: ModSecurityReport | null = null;
let nextModSecurityScanId = 1;

/** 演示用：按序号稳定地造出 高风险 / 建议复核 / 有提示 / 未发现风险 四类结论。 */
function demoModSecurityItem(
  mod: { key: string; name: string; modId: string; source: string; workshopId: string | null; rootPath: string; files: number },
  index: number,
): ModSecurityItem {
  const item: ModSecurityItem = {
    key: mod.key,
    name: mod.name,
    modId: mod.modId,
    source: mod.source,
    workshopId: mod.workshopId,
    rootPath: mod.rootPath,
    verdict: "clean",
    filesScanned: mod.files,
    totalBytes: 180_000 + index * 133_337,
    findings: [],
    changes: [],
    firstScan: false,
  };
  const variant = index % 6;
  if (variant === 0) {
    item.verdict = "high";
    item.findings = [
      {
        severity: "high",
        code: "java-exec",
        title: "调用系统命令（Runtime.exec）",
        detail: "命中：java/lang/Runtime.exec；涉及类：demo/mod/Loader",
        path: "42/media/java/client/DemoMod.jar",
      },
      {
        severity: "medium",
        code: "java-file-write",
        title: "直接写入文件（FileOutputStream / FileWriter 等）",
        detail: "命中：java/io/FileOutputStream.<init>；涉及类：demo/mod/Loader",
        path: "42/media/java/client/DemoMod.jar",
      },
    ];
    item.changes = [
      {
        kind: "modified",
        severity: "medium",
        path: "42/media/java/client/DemoMod.jar",
        detail: "JAR / 压缩包内容已更新（常见于模组更新，也可能是被替换）",
      },
    ];
  } else if (variant === 2) {
    item.verdict = "review";
    item.findings = [
      {
        severity: "medium",
        code: "java-network",
        title: "网络访问（URL / Socket / HTTP）",
        detail: "命中：java/net/URL.openConnection；涉及类：demo/mod/UpdateCheck",
        path: "42/media/java/client/DemoMod.jar",
      },
    ];
  } else if (variant === 4) {
    item.verdict = "notice";
    item.findings = [
      {
        severity: "low",
        code: "lua-dynamic-code",
        title: "使用了动态代码加载（loadstring / load）",
        detail: "动态拼接或解码后再执行的代码无法在静态阶段看清意图，需要结合上下文判断",
        path: "media/lua/client/demo_helpers.lua",
        line: 12,
      },
    ];
  }
  return item;
}

function enabledLuaIds(): string[] {
  return luaMods.filter((mod) => mod.enabled).map((mod) => mod.id);
}

function snapshotPreset(name: string): ModPreset {
  return {
    id: `preset-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
    name,
    luaModIds: enabledLuaIds(),
    jarMods: jarMods.map((mod) => ({
      modDir: mod.modRoot,
      modId: mod.id,
      workshopId: mod.workshopId,
      packageName: mod.packageName,
      enabled: mod.decision === true,
    })),
  };
}

function reorderLuaMods(): void {
  const enabled = luaMods.filter((mod) => mod.enabled);
  enabled.forEach((mod, index) => { mod.loadOrder = index; });
  luaMods.filter((mod) => !mod.enabled).forEach((mod) => { mod.loadOrder = null; });
}

export const modCommands: Record<string, (args: Record<string, unknown>) => Promise<unknown>> = {
  detect_project_zomboid: async () => {
    await delay(500 + Math.random() * 400);
    const customEnabled = Boolean(settings.customGamePathEnabled);
    return {
      ...detection,
      installPath:
        customEnabled && settings.customGamePath ? settings.customGamePath : detection.installPath,
      steamInstallPath: detection.installPath,
      customGamePath: settings.customGamePath ?? null,
      customGamePathEnabled: customEnabled,
    };
  },

  list_lua_mods: async () => {
    await delay(200 + Math.random() * 200);
    return luaMods;
  },

  set_lua_mods_enabled: async (args) => {
    await delay(150);
    const ids = ((args.modIds as string[]) ?? []).map((id) => id.toLowerCase());
    const enabled = Boolean(args.enabled);
    const changed: string[] = [];
    const added: string[] = [];
    for (const mod of luaMods) {
      if (!ids.includes(mod.id.toLowerCase())) continue;
      if (mod.enabled !== enabled) {
        mod.enabled = enabled;
        changed.push(mod.id);
        if (enabled) added.push(mod.id);
      }
    }
    reorderLuaMods();
    const enabledSet = new Set(enabledLuaIds().map((id) => id.toLowerCase()));
    const missingRequires: string[] = [];
    const dependents: string[] = [];
    for (const mod of luaMods) {
      if (!ids.includes(mod.id.toLowerCase())) continue;
      if (enabled) {
        for (const requirement of mod.requires) {
          if (!enabledSet.has(requirement.toLowerCase())) missingRequires.push(requirement);
        }
      }
    }
    if (!enabled) {
      for (const mod of luaMods) {
        if (mod.enabled && mod.requires.some((requirement) => ids.includes(requirement.toLowerCase()))) {
          dependents.push(mod.id);
        }
      }
    }
    return { enabled, changed, added, missingRequires, dependents, skipped: [] };
  },

  save_lua_mod_order: async (args) => {
    await delay(150);
    const modIds = (args.modIds as string[]) ?? [];
    modIds.forEach((id, index) => {
      const mod = luaMods.find((entry) => entry.id.toLowerCase() === id.toLowerCase());
      if (mod) mod.loadOrder = index;
    });
    appendLog("info", `已保存 Lua 模组加载顺序（${modIds.length} 个）。`);
    return modIds;
  },

  auto_sort_lua_mods: async (args) => {
    await delay(300);
    const backupName = (args.backupName as string | null) ?? null;
    let backupPreset: string | null = null;
    if (backupName) {
      const preset = snapshotPreset(backupName);
      modPresets.push(preset);
      backupPreset = preset.name;
    }
    const enabled = luaMods.filter((mod) => mod.enabled);
    const before = enabled.map((mod) => mod.id);
    const depth = (mod: LuaModEntry, seen: Set<string> = new Set()): number => {
      if (seen.has(mod.id)) return 0;
      seen.add(mod.id);
      let value = mod.isLoader || mod.loadFirst ? -10 : 0;
      for (const requirement of mod.requires) {
        const parent = luaMods.find((entry) => entry.id.toLowerCase() === requirement.toLowerCase());
        if (parent) value = Math.max(value, depth(parent, seen) + 1);
      }
      return value;
    };
    enabled.sort((a, b) => depth(a) - depth(b) || (a.loadOrder ?? 0) - (b.loadOrder ?? 0));
    enabled.forEach((mod, index) => { mod.loadOrder = index; });
    const after = enabled.map((mod) => mod.id);
    const moved = before.filter((id, index) => after[index] !== id).length;
    return { backupPreset, moved, total: enabled.length };
  },

  apply_jar_mod_file_state: async () => {
    await delay(120);
    return 0;
  },

  start_zombie_buddy_jar_scan: async (args) => {
    await delay(100);
    void args.refreshCache;
    return startJarScan(jarMods);
  },

  get_mod_security_report: async () => {
    await delay(80);
    return lastModSecurityReport;
  },

  open_mod_security_log_folder: async () => {
    await delay(80);
    return "C:\\Users\\Demo\\Zomboid\\.pzmanager\\mod-security-logs";
  },

  start_mod_security_scan: async () => {
    await delay(80);
    const scanId = nextModSecurityScanId++;
    const mods = [
      ...luaMods.map((mod) => ({
        key: mod.path,
        name: mod.name,
        modId: mod.id,
        source: mod.source,
        workshopId: mod.workshopId,
        rootPath: mod.path,
        files: 4 + (mod.name.length % 40),
      })),
      ...jarMods.map((mod) => ({
        key: mod.modRoot,
        name: mod.id,
        modId: mod.infoId,
        source: mod.workshopId ? "workshop" : "local",
        workshopId: mod.workshopId ? String(mod.workshopId) : null,
        rootPath: mod.modRoot,
        files: 12 + (mod.patchClasses.length % 50),
      })),
    ];
    const items = mods.map((mod, index) => demoModSecurityItem(mod, index));
    const scannedAt = Math.floor(Date.now() / 1000);
    const stamp = new Date(scannedAt * 1000);
    const pad = (value: number, width = 2) => String(value).padStart(width, "0");
    const logName = `scan-${stamp.getFullYear()}${pad(stamp.getMonth() + 1)}${pad(stamp.getDate())}-${pad(stamp.getHours())}${pad(stamp.getMinutes())}${pad(stamp.getSeconds())}-${pad(stamp.getMilliseconds(), 3)}.json`;
    const report: ModSecurityReport = {
      version: 1,
      scannedAt,
      durationMs: 1800,
      items,
      logPath: `C:\\Users\\Demo\\Zomboid\\.pzmanager\\mod-security-logs\\${logName}`,
    };
    void (async () => {
      emit("mod-security-scan-update", { scanId, status: "started", scanned: 0, total: items.length, item: null, error: null });
      await delay(350);
      for (let index = 0; index < items.length; index += 1) {
        await delay(90 + Math.random() * 80);
        emit("mod-security-scan-update", {
          scanId,
          status: "item",
          scanned: index + 1,
          total: items.length,
          item: items[index],
          error: null,
        });
      }
      lastModSecurityReport = report;
      await delay(150);
      emit("mod-security-scan-update", { scanId, status: "completed", scanned: items.length, total: items.length, item: null, error: null });
    })();
    return scanId;
  },

  set_zombie_buddy_mods_decisions: async (args) => {
    await delay(250);
    const updates = (args.updates as Array<Record<string, unknown>>) ?? [];
    let updated = 0;
    const luaModsEnabled: string[] = [];
    for (const update of updates) {
      const jar = jarMods.find((mod) => mod.id === update.modId);
      if (!jar) continue;
      jar.decision = Boolean(update.decision);
      updated += 1;
      if (update.decision) {
        const luaId = String(update.luaModId ?? jar.infoId);
        const lua = luaMods.find((mod) => mod.id.toLowerCase() === luaId.toLowerCase());
        if (lua && !lua.enabled) {
          lua.enabled = true;
          luaModsEnabled.push(lua.id);
        }
      }
    }
    reorderLuaMods();
    return { updated, luaModsEnabled };
  },

  find_jar_mods_with_injection_item: async (args) => {
    await delay(250);
    const item = String(args.item ?? "").toLowerCase();
    if (!item) return [];
    return jarMods
      .map((jar) => {
        const matched = [
          ...jar.classReferences.filter((entry) => entry.toLowerCase().includes(item)),
          ...jar.patchClasses.filter((entry) => entry.toLowerCase().includes(item)),
          ...jar.luaClasses.filter((entry) => entry.toLowerCase().includes(item)),
          ...jar.patchMethods.filter((entry) => entry.methodName.toLowerCase().includes(item)).map((entry) => entry.methodName),
        ];
        return { jar, matched };
      })
      .filter((entry) => entry.matched.length > 0)
      .map(({ jar, matched }) => ({
        id: jar.id, infoId: jar.infoId, workshopId: jar.workshopId, jarPath: jar.jarPath,
        disabled: jar.disabled, decision: jar.decision, matched,
      }));
  },

  check_mod_compatibility: async () => {
    await delay(400 + Math.random() * 400);
    const scanned = jarMods.filter((mod) => !mod.disabled).length;
    if (Math.random() < 0.15) {
      const suspect = jarMods.find((mod) => !mod.disabled && mod.decision === true) ?? jarMods[0];
      return {
        issues: [{
          modId: suspect.id, name: suspect.id, workshopId: suspect.workshopId,
          modInfoPath: suspect.modInfoPath, jarPath: suspect.jarPath,
          missingClasses: ["zombie.network.GameClient"],
        }],
        scanned, durationMs: 620, cacheHit: false,
      };
    }
    return { issues: [], scanned, durationMs: 320, cacheHit: true };
  },

  disable_mods_for_launch: async (args) => {
    await delay(200);
    const paths = ((args.modInfoPaths as string[]) ?? []).map((path) => path.toLowerCase());
    let count = 0;
    for (const jar of jarMods) {
      if (paths.includes(jar.modInfoPath.toLowerCase()) && !jar.disabled) {
        jar.disabled = true;
        count += 1;
      }
    }
    return count;
  },

  list_mod_presets: async () => {
    await delay(120);
    return modPresets;
  },

  save_mod_preset: async (args) => {
    await delay(180);
    const name = String(args.name ?? "").trim();
    if (!name) throw new Error("预设名称不能为空。");
    const existing = modPresets.findIndex((preset) => preset.name === name);
    const preset = snapshotPreset(name);
    if (existing >= 0) {
      preset.id = modPresets[existing].id;
      modPresets.splice(existing, 1, preset);
    } else {
      modPresets.push(preset);
    }
    return preset;
  },

  apply_mod_preset: async (args) => {
    await delay(300);
    const preset = modPresets.find((entry) => entry.id === String(args.id ?? ""));
    if (!preset) throw new Error("找不到该预设。");
    const wanted = new Set(preset.luaModIds.map((id) => id.toLowerCase()));
    let luaEnabled = 0;
    const luaSkipped: string[] = [];
    for (const mod of luaMods) {
      const shouldEnable = wanted.has(mod.id.toLowerCase());
      if (shouldEnable && !mod.enabled) {
        mod.enabled = true;
        luaEnabled += 1;
      }
      if (shouldEnable && mod.requires.some((requirement) => !wanted.has(requirement.toLowerCase()))) {
        luaSkipped.push(mod.id);
      }
    }
    let jarChanged = 0;
    for (const entry of preset.jarMods) {
      const jar = jarMods.find((mod) => mod.id === entry.modId);
      if (jar && jar.decision !== entry.enabled) {
        jar.decision = entry.enabled;
        jarChanged += 1;
      }
    }
    reorderLuaMods();
    return { luaEnabled, luaSkipped, jarChanged };
  },

  delete_mod_preset: async (args) => {
    await delay(120);
    const index = modPresets.findIndex((preset) => preset.id === String(args.id ?? ""));
    if (index >= 0) modPresets.splice(index, 1);
  },

  read_lua_mod_poster: async (args) => {
    const path = String(args.path ?? "");
    const mod = luaMods.find((entry) => entry.posterPath === path);
    return modPosterPng(path, mod?.name ?? path.split("\\").pop() ?? "Mod");
  },

  read_jar_mod_poster: async (args) => {
    const path = String(args.path ?? "");
    const jar = jarMods.find((entry) => entry.posterPath === path);
    return modPosterPng(path, jar?.id ?? path.split("\\").pop() ?? "Mod");
  },

  /* ---------- 启动 / 进程 ---------- */

  launch_project_zomboid: async (args) => {
    await delay(300);
    if (game.running) throw new Error("游戏已在运行。");
    const memoryMb = Number(args.memoryMb ?? 0);
    if (memoryMb < 1024 || memoryMb > memory.totalMb) throw new Error("内存限制超出可用范围。");
    const launchSource = (args.launchSource as string | null) ?? null;
    // 和真实后端一样逐步报告「此刻在做什么」，启动卡片上的阶段式进度条才看得到每一步。
    const steps: Array<[stage: string, message: string]> =
      launchSource === "files"
        ? [
            ["check", "正在检查内存上限与启动设置…"],
            ["launch-files", "正在改写游戏启动配置（内存上限与加载器）…"],
            ["java-command", "正在解析游戏启动命令…"],
            ["shaders", "正在应用光影包设置…"],
            ["workshop-links", "正在映射创意工坊模组…"],
            ["spawn", "正在启动游戏程序…"],
          ]
        : [
            ["check", "正在检查内存上限与启动设置…"],
            ["steam-options", "正在写入 Steam 启动项（内存上限与加载器参数）…"],
            ["launch-files", "正在改写游戏启动配置（内存上限与加载器）…"],
            ["shaders", "正在应用光影包设置…"],
            ["memclean", "正在清理内存…"],
            ["spawn", "正在通过 Steam 拉起游戏…"],
          ];
    for (const [stage, message] of steps) {
      emit("launch-progress", { stage, message });
      await delay(260);
    }
    return launchGame(launchSource);
  },

  start_overlay_session: async (args) => {
    await delay(150);
    const dllPath = String(args.dllPath ?? "").trim();
    if (!dllPath) throw new Error("覆盖层 DLL 路径为空。");
    return startOverlaySession();
  },

  inject_overlay: async (args) => {
    await delay(600);
    if (!game.running) throw new Error("没有找到正在运行的游戏进程。");
    const dllPath = String(args.dllPath ?? "").trim();
    if (!dllPath) throw new Error("覆盖层 DLL 路径为空。");
    return `已向 ${game.processName}（PID ${game.pid}）注入覆盖层 DLL：${dllPath}`;
  },

  check_game_process: async () => ({
    running: game.running,
    pid: game.pid,
    processName: game.processName,
    windowReady: game.windowReady,
  }),

  steam_process_running: async () => true,

  stop_game_process: async () => {
    await delay(250);
    return stopGame();
  },

  install_zombie_buddy: async () => {
    await delay(900);
    return { changed: false, alreadyInstalled: true, backupPath: null };
  },

  install_pz_optimization: async (args) => {
    await delay(1400);
    void args.force;
    const target = detection.pzOptimization;
    if (target.installed) {
      return { changed: false, alreadyInstalled: true, sourcePath: target.sourcePath ?? "", installedRevision: target.installedRevision };
    }
    target.installed = true;
    target.installedRevision = target.availableRevision;
    appendLog("info", `已安装 PZ Optimization（${target.installedRevision}）。`);
    return { changed: true, alreadyInstalled: false, sourcePath: target.sourcePath ?? "", installedRevision: target.installedRevision };
  },

  uninstall_pz_optimization: async () => {
    await delay(1000);
    detection.pzOptimization.installed = false;
    detection.pzOptimization.installedRevision = null;
    return { changed: true, message: "已卸载 PZ Optimization，游戏类文件已还原。" };
  },

  configure_viewpoint_three_d: async () => {
    await delay(1100);
    detection.viewpoint3d.ready = true;
    return { changed: true, alreadyInstalled: false, backupPath: null };
  },
};