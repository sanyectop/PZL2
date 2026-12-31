//! Project Zomboid 覆盖层 / 启动器共享的纯解析逻辑。
//!
//! 这里只放不依赖 Windows、Tauri 或文件系统的函数：阶段识别、advice 计数、
//! 完成标记、空闲判定、进度估算和控制台行规范化。启动器与注入 DLL 共用同一份，
//! 避免两边的完成条件/阶段名漂移。

use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

/// 主菜单/加载完成标记（游戏自身与 ZombieBuddy 的控制台输出）。
pub const COMPLETION_MARKERS: [&str; 3] = [
    "STATE: exit zombie.gameStates.TermsOfServiceState",
    "added to the main menu",
    "ZombieBuddy.getVersion()",
];

/// 允许「静默即完成」的收尾阶段。
pub const SILENCE_COMPLETION_PHASES: [&str; 2] = ["注册 Lua 接口", "初始化完成回调"];

/// 收尾阶段的 `[ZB]` 静默阈值。
pub const ZB_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// 其它阶段的静默兜底阈值（ZB 中途联网/ClassGraph 扫描会长时间无输出）。
///
/// 实测联网（Authors list fetch）最长静默 41 秒，60 秒留了余量；再长就会让
/// 加载界面压在已经能玩的游戏上（42.22 上实测到过 2 分钟仍未收尾）。
pub const ZB_IDLE_TIMEOUT_ANY_PHASE: Duration = Duration::from_secs(60);

/// 覆盖层左下角保留的控制台行数。
pub const MAX_CONSOLE_LINES: usize = 6;
/// 单行控制台输出的最大字符数（超出加省略号）。
pub const MAX_CONSOLE_LINE_CHARS: usize = 120;


/// 从 `[ZB]` 行推导当前加载阶段（用于界面显示）。
pub fn zb_phase(line: &str) -> &'static str {
    if line.contains("ZomboidFileSystem.loadMods") {
        "扫描模组列表"
    } else if line.contains("java mod list to load") {
        "读取 Java 模组清单"
    } else if line.contains("Java mod approvals read") {
        "读取模组审批记录"
    } else if line.contains("checking mods ban status") {
        "校验模组来源"
    } else if line.contains("ZBS verification") {
        "校验模组签名"
    } else if line.contains("Waiting for Java mods approval") {
        "等待模组审批"
    } else if line.contains("onGameInitComplete") {
        "初始化完成回调"
    } else if line.contains("Exposing class to Lua") {
        "注册 Lua 接口"
    } else if line.contains("Transformed:") {
        "转换游戏类"
    } else if line.contains("patching ") {
        "注入游戏类"
    } else {
        "加载中"
    }
}

/// ZombieBuddy 的初始化完成回调是它在退出前的最后一条里程碑。
///
/// 之后游戏还要加载纹理和主菜单，主菜单会播放 Bink 过场；覆盖层应在这里结束。
pub fn on_game_init_complete(line: &str) -> bool {
    line.contains("Running callbacks for onGameInitComplete")
}

/// 匹配主菜单/加载完成标记（返回命中的标记文本）。
pub fn completion_marker(line: &str) -> Option<&'static str> {
    COMPLETION_MARKERS
        .iter()
        .find(|marker| line.contains(**marker))
        .copied()
}

/// 根据 `[ZB]` 阶段与已输出行数估算加载进度（0.0~1.0）。
///
/// 只用于没有精确 advice 分母的兜底路径；阶段里程碑 + 行数缓慢增长。
pub fn progress_for(phase: &str, zb_lines: u64) -> f32 {
    let phase_value: f32 = match phase {
        "扫描模组列表" => 0.15,
        "读取 Java 模组清单" => 0.25,
        "读取模组审批记录" => 0.35,
        "校验模组来源" => 0.45,
        "校验模组签名" => 0.55,
        "等待模组审批" => 0.62,
        "注入游戏类" => 0.72,
        "转换游戏类" => 0.82,
        "注册 Lua 接口" => 0.88,
        "初始化完成回调" => 0.94,
        "加载中" => 0.5,
        _ => 0.08,
    };
    let creep = (zb_lines as f32 / 3000.0 * 0.6).min(0.6);
    phase_value.max(creep)
}

/// 是否可以因为 `[ZB]` 静默而判定加载完成。
///
/// 必须等游戏真正开始渲染（`overlay_started`），否则早期类加载空档会误判。
pub fn idle_completion(
    overlay_started: bool,
    phase: &str,
    last_zb_at: Option<Instant>,
    now: Instant,
) -> bool {
    if !overlay_started {
        return false;
    }
    let Some(last) = last_zb_at else {
        return false;
    };
    let idle = now.duration_since(last);
    if SILENCE_COMPLETION_PHASES.contains(&phase) {
        idle >= ZB_IDLE_TIMEOUT
    } else {
        idle >= ZB_IDLE_TIMEOUT_ANY_PHASE
    }
}

/// 解析 `[ZB] patching <目标> with N advice(s)` 里的 N。
pub fn parse_advice_count(line: &str) -> Option<u64> {
    let tail = line.split("patching ").nth(1)?.split(" with ").nth(1)?;
    let digits: String = tail
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// 从 `LOG  : Mod      f:0> loading <modId>` 里取出模组 id。
///
/// 游戏把每个**实际加载**的模组挂进 Lua 时都会打这一行；被版本/依赖检查拒绝的
/// 模组没有它。用「启用列表 − 该集合」就能得到被拒绝的模组（见
/// [`rejected_mod_ids`]）。只认 `Mod` 分类，避免把其它含 "loading" 的行算进来。
pub fn parse_loading_mod_line(line: &str) -> Option<&str> {
    if !line.contains(": Mod") {
        return None;
    }
    let id = line.split("> loading ").nth(1)?.trim();
    if id.is_empty() || id.chars().count() > MAX_CONSOLE_LINE_CHARS {
        return None;
    }
    Some(id)
}

/// 解析 `default.txt` 的 mods 块里启用的模组 id（保持文件顺序）。
///
/// 与启动器 lua_mods 的解析同规则：定位 `mods {` 块，按逗号拆分取 `mod = <id>`，
/// 兼容引号包裹；块外的 `VERSION = 1` 等行不算。
pub fn parse_enabled_mod_ids(content: &str) -> Vec<String> {
    let Some(mods_start) = content.find("mods") else {
        return Vec::new();
    };
    let Some(open) = content[mods_start..].find('{') else {
        return Vec::new();
    };
    let remainder = &content[mods_start + open + 1..];
    let end = remainder.find('}').unwrap_or(remainder.len());
    remainder[..end]
        .split(',')
        .filter_map(|part| {
            let (key, value) = part.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("mod")
                .then(|| value.trim().trim_matches(['"', '\'']).to_string())
        })
        .filter(|value| !value.is_empty())
        .collect()
}

/// 启用列表里**没有被实际加载**的模组 id（大小写不敏感，保持 enabled 顺序）。
///
/// `loaded` 里应存放小写化的模组 id（游戏按 `loading <id>` 行给出的原样 id，
/// 由调用方统一转小写）。启动器与覆盖层 DLL 用它生成「被拒绝加载的模组」列表。
pub fn rejected_mod_ids(enabled: &[String], loaded: &HashSet<String>) -> Vec<String> {
    enabled
        .iter()
        .filter(|id| !loaded.contains(&id.to_lowercase()))
        .cloned()
        .collect()
}

/// 从 `[ZB]     <modId>   <路径>.jar` 行里取出最后的 jar 路径。
pub fn extract_jar_path(line: &str) -> Option<String> {
    line.split_whitespace()
        .rev()
        .find(|token| token.to_ascii_lowercase().ends_with(".jar"))
        .map(str::to_string)
}

/// 从 `[ZB]     <javaId>   <路径>.jar` 行里取出 (Java 模组 id, jar 路径)。
///
/// ZombieBuddy 的 `java mod list to load` / `java mod list after processing` 两个列表
/// 用这个形状。路径取「id 之后的全部内容」：模组目录名带空格很常见
/// （`Yeah it's water bitch`），按空白切 token 会把路径截断。
/// 不是列表条目（没有以 jar 结尾的路径）返回 None。
pub fn parse_zb_java_entry(line: &str) -> Option<(&str, &str)> {
    let rest = line.rsplit_once("[ZB]")?.1.trim_start();
    let (id, path) = rest.split_once(char::is_whitespace)?;
    let path = path.trim();
    let looks_like_id = !id.is_empty() && !id.chars().any(|character| matches!(character, ':' | '\\' | '/'));
    if !looks_like_id || !path.to_ascii_lowercase().ends_with(".jar") {
        return None;
    }
    Some((id, path))
}

/// ZombieBuddy 拒绝某个 Java 模组的说明行，形如
/// `[ZB] [?] Blocking Java mod by stored denial: <显示名> (<jar 路径>)`，
/// 取出 (原因, 显示名, jar 路径)。
///
/// 只认括号里是**盘符开头的 jar 路径**的行：`[ZB] Excluded: …\mod.info (loaded as Java
/// agent…)` 的括号里是说明文字，不是拒绝某个 jar。显示名自己可以带括号
/// （`VariableSkinBoobBounceViewpoint(Requires ZombieBuddy)`），所以从右往左找第一个
/// 后面紧跟盘符路径的 `(`。
pub fn parse_zb_java_block(line: &str) -> Option<(&str, &str, &str)> {
    let rest = line.rsplit_once("[ZB] [?]")?.1.trim();
    let body = rest.strip_suffix(')')?;
    let open = body.char_indices().rev().find_map(|(index, character)| {
        (character == '(' && is_drive_path(&body[index + 1..])).then_some(index)
    })?;
    let jar = body[open + 1..].trim();
    if !jar.to_ascii_lowercase().ends_with(".jar") {
        return None;
    }
    let (reason, name) = rest[..open].split_once(':')?;
    Some((reason.trim(), name.trim(), jar))
}

/// `C:\…` / `d:/…` 这种盘符开头的绝对路径。
fn is_drive_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// jar 路径的比较键：小写、统一斜杠、消掉 `..` 段。
///
/// ZombieBuddy 打印的路径常写成 `…\ZombieBuddy\42\..\libs\ZombieBuddy.jar`，和启动器从
/// mod.info 推出来的路径不是一个字符串，但指的是同一个文件。
pub fn normalize_jar_path(path: &str) -> String {
    let forward = path.replace('\\', "/");
    let mut segments: Vec<&str> = Vec::new();
    for segment in forward.split('/') {
        match segment {
            "" | "." => {}
            ".." if segments.last().is_some_and(|last| *last != "..") => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/").to_lowercase()
}

/// 规范化一行游戏控制台输出：去掉 `LOG ... > ` 前缀、截断到 120 字符。
pub fn normalize_console_line(line: &str) -> Option<String> {
    let trimmed = line.trim_end_matches(['\r', '\n']).trim();
    let content = match trimmed.rfind("> ") {
        Some(index) => trimmed[index + 2..].trim(),
        None => trimmed,
    };
    if content.is_empty() {
        return None;
    }
    let mut value: String = content.chars().take(MAX_CONSOLE_LINE_CHARS).collect();
    if content.chars().count() > MAX_CONSOLE_LINE_CHARS {
        value.push('…');
    }
    Some(value)
}

/// 追加一行到界面日志队列（连续去重，最多保留 6 行）。
pub fn push_console_line(lines: &mut VecDeque<String>, line: &str) {
    let Some(value) = normalize_console_line(line) else {
        return;
    };
    if lines.back().is_some_and(|last| last == &value) {
        return;
    }
    lines.push_back(value);
    while lines.len() > MAX_CONSOLE_LINES {
        lines.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_zombie_buddy_stages() {
        assert_eq!(
            zb_phase("[ZB] ZomboidFileSystem.loadMods(102 mods) ..."),
            "扫描模组列表"
        );
        assert_eq!(zb_phase("[ZB] checking mods ban status"), "校验模组来源");
        assert_eq!(
            zb_phase("[ZB] Running callbacks for onGameInitComplete"),
            "初始化完成回调"
        );
        assert_eq!(zb_phase("[ZB] Exposing class to Lua"), "注册 Lua 接口");
        assert_eq!(zb_phase("[ZB] patching zombie.IsoChunk"), "注入游戏类");
        assert_eq!(zb_phase("[ZB] something else"), "加载中");
    }

    #[test]
    fn detects_completion_markers_and_init_complete() {
        assert!(on_game_init_complete(
            "LOG  : General      f:0> [ZB] Running callbacks for onGameInitComplete"
        ));
        assert!(!on_game_init_complete("[ZB] patching zombie.IsoChunk"));
        assert_eq!(
            completion_marker("LOG  : General      f:0> STATE: exit zombie.gameStates.TermsOfServiceState"),
            Some("STATE: exit zombie.gameStates.TermsOfServiceState")
        );
        assert_eq!(
            completion_marker("LOG  : Lua          f:0> :\t[ZombieBuddy] ZombieBuddy.getVersion() = 2.3.4"),
            Some("ZombieBuddy.getVersion()")
        );
        assert_eq!(completion_marker("[ZB] patching"), None);
    }

    #[test]
    fn parses_advice_counts_and_jar_paths() {
        assert_eq!(
            parse_advice_count("[ZB] patching zombie.core.textures.SmartTexture with 3 advice(s)"),
            Some(3)
        );
        assert_eq!(parse_advice_count("[ZB] no advice"), None);
        assert_eq!(
            extract_jar_path(
                "LOG  : General      f:0> [ZB]     viewpoint                     H:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3809306528\\mods\\Viewpoint\\42\\media\\java\\client\\Viewpoint.jar"
            ),
            Some("H:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3809306528\\mods\\Viewpoint\\42\\media\\java\\client\\Viewpoint.jar".to_string())
        );
        assert_eq!(extract_jar_path("[ZB] Java mod approvals read from ..."), None);
    }

    /// ZombieBuddy 对 Java 模组的处理有自己的日志，游戏的 `loading <id>` 只说明 Lua 壳
    /// 被挂进了 Lua。判定「Java 模组被拒绝加载」要读这些行（2026-12-26 用户反馈）。
    #[test]
    fn parses_zombie_buddy_java_mod_lines() {
        // 两个列表的条目：id + 路径；路径里带空格也要完整取出。
        let entry = "LOG  : General      f:0> [ZB]     poolpitvp   C:\\Users\\Me\\Zomboid\\mods\\pzmanager-ws-3816856700-Yeah it's water bitch\\42\\media\\java\\client\\PoolPitVP.jar";
        assert_eq!(
            parse_zb_java_entry(entry),
            Some((
                "poolpitvp",
                "C:\\Users\\Me\\Zomboid\\mods\\pzmanager-ws-3816856700-Yeah it's water bitch\\42\\media\\java\\client\\PoolPitVP.jar"
            ))
        );
        // 列表标题、审批文件、说明行都不是条目。
        assert_eq!(parse_zb_java_entry("LOG  : General      f:0> [ZB] java mod list to load:"), None);
        assert_eq!(parse_zb_java_entry("[ZB] Java mod approvals read from C:\\Users\\Me\\.zombie_buddy\\mod_approvals.json: 50 mod(s)"), None);
        assert_eq!(parse_zb_java_entry("[ZB] Excluded: F:\\PZ\\ZombieBuddy\\42\\mod.info (loaded as Java agent, skipping normal mod loading) (version 2.3.4)"), None);
        assert_eq!(parse_zb_java_entry("[ZB] patching zombie.iso.IsoWorld with 2 advice(s)"), None);

        // 点名拒绝：原因 + 显示名 + jar。
        assert_eq!(
            parse_zb_java_block("LOG  : General      f:0> [ZB] [?] Blocking Java mod by stored denial: ViewpointUI (F:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3812616893\\mods\\ViewpointUI\\42\\media\\java\\client\\ViewpointUI.jar)"),
            Some((
                "Blocking Java mod by stored denial",
                "ViewpointUI",
                "F:\\SteamLibrary\\steamapps\\workshop\\content\\108600\\3812616893\\mods\\ViewpointUI\\42\\media\\java\\client\\ViewpointUI.jar"
            ))
        );
        // 显示名自己带括号：仍以「后面紧跟盘符路径的那个括号」为准。
        assert_eq!(
            parse_zb_java_block("[ZB] [?] Blocking Java mod by stored denial: VariableSkinBoobBounceViewpoint(Requires ZombieBuddy) (F:\\PZ\\VSDynamicsViewpoint.jar)"),
            Some((
                "Blocking Java mod by stored denial",
                "VariableSkinBoobBounceViewpoint(Requires ZombieBuddy)",
                "F:\\PZ\\VSDynamicsViewpoint.jar"
            ))
        );
        // 括号里不是 jar 路径的说明行不算拒绝某个 Java 模组。
        assert_eq!(parse_zb_java_block("[ZB] Excluded: F:\\PZ\\ZombieBuddy\\42\\mod.info (loaded as Java agent, skipping normal mod loading) (version 2.3.4)"), None);
        assert_eq!(parse_zb_java_block("[ZB] [?] Skipping server-only mod F:\\PZ\\Movement\\common\\mod.info"), None);
        assert_eq!(parse_zb_java_block("[ZB] [?] Authors list fetch failed: request timed out"), None);

        // 路径比较键：大小写、斜杠方向、`..` 段都不影响。
        assert_eq!(
            normalize_jar_path("F:\\PZ\\ZombieBuddy\\42\\..\\libs\\ZombieBuddy.jar"),
            normalize_jar_path("f:/pz/zombiebuddy/libs/zombiebuddy.jar")
        );
        assert_ne!(
            normalize_jar_path("F:\\PZ\\A\\mods\\x.jar"),
            normalize_jar_path("F:\\PZ\\B\\mods\\x.jar")
        );
    }

    #[test]
    fn estimates_progress_by_phase_and_line_count() {
        assert!(progress_for("扫描模组列表", 0) >= 0.15);
        assert!(progress_for("注入游戏类", 1000) >= 0.72);
        assert!(progress_for("初始化完成回调", 0) >= 0.94);
        assert!(progress_for("未知", 10_000) <= 0.6);
    }

    #[test]
    fn idle_completion_requires_rendering_and_late_phase() {
        let now = Instant::now();
        let old = now - (ZB_IDLE_TIMEOUT + Duration::from_secs(5));
        let ancient = now - (ZB_IDLE_TIMEOUT_ANY_PHASE + Duration::from_secs(5));

        assert!(!idle_completion(false, "初始化完成回调", Some(old), now));
        assert!(!idle_completion(true, "初始化完成回调", Some(now), now));
        assert!(!idle_completion(true, "初始化完成回调", None, now));
        assert!(idle_completion(true, "初始化完成回调", Some(old), now));
        assert!(idle_completion(true, "注册 Lua 接口", Some(old), now));
        assert!(!idle_completion(true, "校验模组来源", Some(old), now));
        assert!(idle_completion(true, "校验模组来源", Some(ancient), now));
    }

    #[test]
    fn parses_loading_lines_enabled_ids_and_rejected_diff() {
        // 游戏的 `loading <id>` 行：只认 Mod 分类，id 原样取出。
        assert_eq!(
            parse_loading_mod_line("LOG  : Mod          f:0> loading TheShortcut"),
            Some("TheShortcut")
        );
        assert_eq!(
            parse_loading_mod_line("LOG  : Mod          f:0> loading Nettle Township B42 version"),
            Some("Nettle Township B42 version")
        );
        // Lua / General 分类里的 loading 字样不算。
        assert_eq!(
            parse_loading_mod_line("LOG  : Lua          f:0> :	loading something"),
            None
        );
        assert_eq!(
            parse_loading_mod_line("LOG  : General      f:0> loading world"),
            None
        );

        let content = "VERSION = 1,\n\nmods\n{\n    mod = ZombieBuddy,\n    mod = \"Damn Lib\",\n    mod = ,\n}\n";
        let enabled = parse_enabled_mod_ids(content);
        assert_eq!(enabled, vec!["ZombieBuddy".to_string(), "Damn Lib".to_string()]);

        let loaded: HashSet<String> = ["zombiebuddy".to_string()].into_iter().collect();
        assert_eq!(
            rejected_mod_ids(&enabled, &loaded),
            vec!["Damn Lib".to_string()]
        );
        // 全部加载了 → 空列表。
        let all: HashSet<String> = enabled.iter().map(|id| id.to_lowercase()).collect();
        assert!(rejected_mod_ids(&enabled, &all).is_empty());
    }

    #[test]
    fn normalizes_and_keeps_only_the_latest_lines() {
        assert_eq!(
            normalize_console_line("LOG  : General      f:0> hello\r\n"),
            Some("hello".to_string())
        );
        assert_eq!(normalize_console_line("   "), None);
        let long = "x".repeat(MAX_CONSOLE_LINE_CHARS + 5);
        let normalized = normalize_console_line(&long).unwrap();
        assert_eq!(normalized.chars().count(), MAX_CONSOLE_LINE_CHARS + 1);
        assert!(normalized.ends_with('…'));

        let mut lines = VecDeque::new();
        for index in 0..10 {
            push_console_line(&mut lines, &format!("LOG  : General f:0> line {index}"));
        }
        assert_eq!(lines.len(), MAX_CONSOLE_LINES);
        assert_eq!(lines.back().unwrap(), "line 9");
        push_console_line(&mut lines, "line 9");
        assert_eq!(lines.len(), MAX_CONSOLE_LINES);
    }
}
