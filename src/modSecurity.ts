import type {
  ModSecurityChange,
  ModSecurityFinding,
  ModSecurityItem,
} from "./app/types";

export type ModSecurityVerdict = ModSecurityItem["verdict"];
export type ModSecuritySeverity = ModSecurityFinding["severity"];

const VERDICT_ORDER: Record<ModSecurityVerdict, number> = {
  high: 0,
  review: 1,
  notice: 2,
  clean: 3,
};

/** 结论标签。注意措辞：这里只描述“是否命中已知风险特征”，不等于“病毒/已查杀”。 */
export function modSecurityVerdictLabel(verdict: ModSecurityVerdict): string {
  switch (verdict) {
    case "high":
      return "检出高风险特征";
    case "review":
      return "建议复核";
    case "notice":
      return "有提示";
    default:
      return "未发现风险特征";
  }
}

export function modSecuritySeverityLabel(severity: ModSecuritySeverity): string {
  switch (severity) {
    case "high":
      return "高";
    case "medium":
      return "中";
    case "low":
      return "低";
    default:
      return "信息";
  }
}

export function modSecurityChangeLabel(kind: ModSecurityChange["kind"]): string {
  switch (kind) {
    case "added":
      return "新增";
    case "modified":
      return "变更";
    case "removed":
      return "移除";
    default:
      return kind;
  }
}

export function modSecuritySourceLabel(source: string): string {
  if (source === "workshop") {
    return "创意工坊";
  }
  if (source === "local") {
    return "本地";
  }
  return source;
}

/** 风险高的排前面；同结论按名称、再按 key 稳定排序。 */
export function sortModSecurityItems(items: readonly ModSecurityItem[]): ModSecurityItem[] {
  return [...items].sort(
    (left, right) =>
      VERDICT_ORDER[left.verdict] - VERDICT_ORDER[right.verdict] ||
      left.name.localeCompare(right.name, "zh-CN", { sensitivity: "base" }) ||
      left.key.localeCompare(right.key),
  );
}

export type ModSecuritySummary = {
  total: number;
  high: number;
  review: number;
  notice: number;
  clean: number;
  /** 本次扫描相对基线发生实质变化（中/高风险变更）的模组数。 */
  changed: number;
};

export function summarizeModSecurity(items: readonly ModSecurityItem[]): ModSecuritySummary {
  const summary: ModSecuritySummary = {
    total: items.length,
    high: 0,
    review: 0,
    notice: 0,
    clean: 0,
    changed: 0,
  };
  for (const item of items) {
    summary[item.verdict] += 1;
    if (item.changes.some((change) => change.severity === "medium" || change.severity === "high")) {
      summary.changed += 1;
    }
  }
  return summary;
}

export function formatModSecurityBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const text = unit === 0 ? String(Math.round(value)) : value >= 100 ? String(Math.round(value)) : value >= 10 ? value.toFixed(1) : value.toFixed(2);
  return `${text} ${units[unit]}`;
}

export function modSecurityScanStatusLabel(scanned: number, total: number): string {
  return `正在扫描模组：${scanned} / ${total}`;
}

/** 从扫描存档路径里取文件名（兼容 Windows 反斜杠与正斜杠）。 */
export function modSecurityLogFileName(logPath: string | null | undefined): string {
  if (!logPath) {
    return "";
  }
  const parts = logPath.split(/[\\/]/).filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? "";
}
