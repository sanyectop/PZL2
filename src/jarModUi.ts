const JAR_SCAN_FRAME_COUNT = 4;

export function jarScanStatusLabel(frame: number, scanned: number, total: number): string {
  const normalizedFrame = ((frame % JAR_SCAN_FRAME_COUNT) + JAR_SCAN_FRAME_COUNT) % JAR_SCAN_FRAME_COUNT;
  return `后台扫描中${".".repeat(normalizedFrame)}：${scanned} / ${total}`;
}

export type JarModConflictRisk = "high" | "mediumHigh" | "mediumLow";

export type JarModConflict = {
  risk: JarModConflictRisk;
  annotation: string;
  methodName: string;
  modIds: [string, string];
};

type JarModConflictInput = {
  id: string;
  decision: boolean | null;
  patchMethods: Array<{
    annotation: string;
    methodName: string;
  }>;
};

/** 按共享的「注解 + 方法名」分组，而不是两两比较所有已批准模组：
 *  模组数量大（重复 JAR、几百上千条）时 O(n²) 会把界面卡死，这里按方法建桶后
 *  只对真正共享同一方法的模组组合产生冲突，复杂度降到接近 O(全部方法数)。 */
export function analyzeJarModConflicts(mods: JarModConflictInput[]): JarModConflict[] {
  const buckets = new Map<
    string,
    { risk: JarModConflictRisk; annotation: string; methodName: string; modIds: string[] }
  >();

  for (const mod of mods) {
    if (mod.decision !== true) {
      continue;
    }
    const seenInMod = new Set<string>();
    for (const patchMethod of mod.patchMethods) {
      const risk = conflictRiskForAnnotation(patchMethod.annotation);
      if (risk === null) {
        continue;
      }
      const key = `${patchMethod.annotation}\u0000${patchMethod.methodName}`;
      if (seenInMod.has(key)) {
        continue;
      }
      seenInMod.add(key);
      let bucket = buckets.get(key);
      if (!bucket) {
        bucket = {
          risk,
          annotation: patchMethod.annotation,
          methodName: patchMethod.methodName,
          modIds: [],
        };
        buckets.set(key, bucket);
      }
      bucket.modIds.push(mod.id);
    }
  }

  const conflicts: JarModConflict[] = [];
  for (const bucket of buckets.values()) {
    if (bucket.modIds.length < 2) {
      continue;
    }
    for (let leftIndex = 0; leftIndex < bucket.modIds.length; leftIndex += 1) {
      for (let rightIndex = leftIndex + 1; rightIndex < bucket.modIds.length; rightIndex += 1) {
        conflicts.push({
          risk: bucket.risk,
          annotation: bucket.annotation,
          methodName: bucket.methodName,
          modIds: [bucket.modIds[leftIndex], bucket.modIds[rightIndex]],
        });
      }
    }
  }

  const riskOrder: Record<JarModConflictRisk, number> = {
    high: 0,
    mediumHigh: 1,
    mediumLow: 2,
  };
  conflicts.sort(
    (left, right) =>
      riskOrder[left.risk] - riskOrder[right.risk] ||
      left.methodName.localeCompare(right.methodName) ||
      left.annotation.localeCompare(right.annotation) ||
      left.modIds.join("\u0000").localeCompare(right.modIds.join("\u0000")),
  );
  return conflicts;
}

function conflictRiskForAnnotation(annotation: string): JarModConflictRisk | null {
  switch (annotation) {
    case "Overwrite":
      return "high";
    case "Redirect":
    case "ModifyConstant":
      return "mediumHigh";
    case "Inject":
    case "ModifyVariable":
      return "mediumLow";
    default:
      return null;
  }
}

export function toggleJarModExpansion(expandedKeys: ReadonlySet<string>, key: string): Set<string> {
  const next = new Set(expandedKeys);
  if (next.has(key)) {
    next.delete(key);
  } else {
    next.add(key);
  }
  return next;
}

/** 「注入项搜索」要匹配的字段来源：诊断里点名的可能是游戏类，也可能是模组自身类名/方法名。 */
export type JarModInjectionFields = {
  classReferences: string[];
  patchClasses: string[];
  luaClasses: string[];
  patchMethods: Array<{
    annotation: string;
    methodName: string;
  }>;
};

/** 归一化注入项查询：去空白、转小写、斜杠归一成点分（支持两种输入形式）。 */
function normalizeInjectionQuery(query: string): string {
  return query.trim().toLowerCase().replace(/\//g, ".");
}

/** 模组是否拥有这条注入项：对游戏类引用、补丁类、Lua 暴露类、注入方法名做子串匹配。 */
export function jarModMatchesInjectionItem(
  mod: JarModInjectionFields,
  query: string,
): boolean {
  const normalized = normalizeInjectionQuery(query);
  if (!normalized) {
    return true;
  }
  const haystacks = [
    ...mod.classReferences,
    ...mod.patchClasses,
    ...mod.luaClasses,
    ...mod.patchMethods.map((patchMethod) => patchMethod.methodName),
  ];
  return haystacks.some((value) => value.toLowerCase().replace(/\//g, ".").includes(normalized));
}

/** 按注入项过滤模组；query 为空白时原样返回（不过滤）。 */
export function filterJarModsByInjectionItem<T extends JarModInjectionFields>(
  mods: T[],
  query: string,
): T[] {
  if (!query.trim()) {
    return mods;
  }
  return mods.filter((mod) => jarModMatchesInjectionItem(mod, query));
}
