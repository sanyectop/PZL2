//! 模组静态安全扫描（只读）。
//!
//! 目标：在启动器里做**安装/更新前的体检**，覆盖三类线索：
//! 1. 文件结构：可执行文件/脚本、双扩展名、伪装成图片/文本的 PE、压缩包路径穿越与嵌套可执行文件；
//! 2. JAR 字节码：读取每个 `.class` 的常量池，按“危险调用”给出证据（`Runtime.exec`、`ProcessBuilder`、
//!    `System.load`、`defineClass`、网络访问、文件写入等），并识别类名混淆；
//! 3. Lua 源码：动态代码加载、标准库 os/io 调用、相对路径穿越写文件、可疑编码串。
//!
//! 另外为每个模组维护一份文件哈希基线（`mod-security-state.json`）：以后每次扫描对比出
//! “已存在的模组新增了可执行文件 / JAR 被更新 / Lua 被改动”等变化 —— 这是“可信模组更新后变坏”
//! 的主要暴露面。首次扫描只建立基线，不报变更。
//!
//! 设计红线：
//! * 只读：不执行、不修改、不移动被扫描的文件；
//! * `clean` 只代表“未命中已知风险特征”，不代表“安全”；报告措辞避免“已杀毒/已清除”；
//! * 结果全部本地生成，不联网、不上传。

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::Emitter;
use zip::ZipArchive;

use crate::mod_versioning::ModRoot;
use crate::*;

const STATE_VERSION: u32 = 1;
const REPORT_VERSION: u32 = 1;
const MOD_SECURITY_EVENT: &str = "mod-security-scan-update";

pub(crate) static NEXT_MOD_SECURITY_SCAN_ID: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// 对外数据结构（全部 camelCase，前端 src/app/types.ts 同步）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SecurityFinding {
    /// info | low | medium | high
    pub(crate) severity: String,
    pub(crate) code: String,
    pub(crate) title: String,
    pub(crate) detail: String,
    /// 相对模组根目录的路径（压缩包内的证据写作 `jar!/entry`）
    pub(crate) path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SecurityChange {
    /// added | modified | removed
    pub(crate) kind: String,
    /// info | low | medium | high
    pub(crate) severity: String,
    pub(crate) path: String,
    pub(crate) detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModSecurityItem {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) mod_id: String,
    pub(crate) source: String,
    pub(crate) workshop_id: Option<String>,
    pub(crate) root_path: String,
    /// clean | notice | review | high
    pub(crate) verdict: String,
    pub(crate) files_scanned: usize,
    pub(crate) total_bytes: u64,
    pub(crate) findings: Vec<SecurityFinding>,
    pub(crate) changes: Vec<SecurityChange>,
    pub(crate) first_scan: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModSecurityReport {
    pub(crate) version: u32,
    pub(crate) scanned_at: u64,
    pub(crate) duration_ms: u64,
    pub(crate) items: Vec<ModSecurityItem>,
    /// 这次扫描存档文件（`mod-security-logs/scan-<时间>.json`）的完整路径；旧报告没有该字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) log_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModSecurityScanUpdate {
    pub(crate) scan_id: u64,
    /// started | item | completed | error
    pub(crate) status: String,
    pub(crate) scanned: usize,
    pub(crate) total: usize,
    pub(crate) item: Option<ModSecurityItem>,
    pub(crate) error: Option<String>,
}

// ---------------------------------------------------------------------------
// 基线快照（磁盘）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModSecuritySnapshotFile {
    pub(crate) size: u64,
    pub(crate) mtime: u64,
    pub(crate) sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModSecuritySnapshotMod {
    pub(crate) updated_at: u64,
    pub(crate) files: BTreeMap<String, ModSecuritySnapshotFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModSecurityState {
    pub(crate) version: u32,
    pub(crate) mods: BTreeMap<String, ModSecuritySnapshotMod>,
}

impl Default for ModSecurityState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            mods: BTreeMap::new(),
        }
    }
}

pub(crate) fn mod_security_state_path() -> Result<PathBuf, String> {
    Ok(pzmanager_directory()?.join("mod-security-state.json"))
}

/// 每次扫描的报告都归档在这个专用文件夹里（`.pzmanager/mod-security-logs/`）。
pub(crate) fn mod_security_logs_dir() -> Result<PathBuf, String> {
    Ok(pzmanager_directory()?.join("mod-security-logs"))
}

/// 升级前的单文件报告位置：只用于读取兼容，不再写入。
pub(crate) fn mod_security_report_path() -> Result<PathBuf, String> {
    Ok(pzmanager_directory()?.join("mod-security-report.json"))
}

const SCAN_LOG_PREFIX: &str = "scan-";
/// 扫描日志保留份数上限：超出后删最旧的（只动本目录里 `scan-*.json`）。
const MAX_SCAN_LOGS: usize = 60;

/// 本地时间戳（`YYYYMMDD-HHMMSS-mmm`）：文件名按字典序即按时间排序。
#[cfg(windows)]
fn scan_log_timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;

    let time = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}

#[cfg(not(windows))]
fn scan_log_timestamp() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    millis.to_string()
}

fn scan_log_file_name() -> String {
    format!("{SCAN_LOG_PREFIX}{}.json", scan_log_timestamp())
}

/// 只保留最新的 `keep` 份扫描日志；`current_name` 是刚写出的那份，永不删除。
fn prune_scan_logs(dir: &Path, keep: usize, current_name: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_file = entry.file_type().map(|kind| kind.is_file()).unwrap_or(false);
            (is_file && name.starts_with(SCAN_LOG_PREFIX) && name.ends_with(".json")).then_some(name)
        })
        .collect();
    names.sort();
    if names.len() <= keep {
        return;
    }
    let remove_count = names.len() - keep;
    for name in names.into_iter().take(remove_count) {
        if name == current_name {
            continue;
        }
        if let Err(error) = fs::remove_file(dir.join(&name)) {
            eprintln!("模组安全扫描：清理旧日志 {name} 失败: {error}");
        }
    }
}

/// 读日志文件夹里最新的一份报告（按文件名排序，时间戳前缀保证顺序）。
fn read_latest_scan_log(dir: &Path) -> Option<ModSecurityReport> {
    let entries = fs::read_dir(dir).ok()?;
    let mut newest: Option<(String, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_file = entry.file_type().map(|kind| kind.is_file()).unwrap_or(false);
        if !is_file || !name.starts_with(SCAN_LOG_PREFIX) || !name.ends_with(".json") {
            continue;
        }
        let is_newer = newest
            .as_ref()
            .map(|(current, _)| name.as_str() > current.as_str())
            .unwrap_or(true);
        if is_newer {
            newest = Some((name, entry.path()));
        }
    }
    let (_, path) = newest?;
    read_report(&path)
}

fn read_state(path: &Path) -> ModSecurityState {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<ModSecurityState>(&text).ok())
        .filter(|state| state.version == STATE_VERSION)
        .unwrap_or_default()
}

fn write_json_file<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let data = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    fs::write(path, data).map_err(|error| error.to_string())
}

fn read_report(path: &Path) -> Option<ModSecurityReport> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<ModSecurityReport>(&text).ok())
        .filter(|report| report.version == REPORT_VERSION)
}

// ---------------------------------------------------------------------------
// 轻量规则表
// ---------------------------------------------------------------------------

/// PE / 原生可执行扩展名（模组里几乎不应出现）。
const PE_EXTENSIONS: &[&str] = &[
    "exe", "dll", "com", "scr", "cpl", "sys", "msi", "msp", "ocx", "drv", "efi",
];
/// 脚本 / 快捷方式 / 注册表导入等可直接触发执行的扩展名。
const SCRIPT_EXTENSIONS: &[&str] = &[
    "bat", "cmd", "ps1", "psm1", "psd1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "lnk",
    "reg", "scf", "pif",
];
/// Python 脚本：不会随游戏加载自动执行，但出现在发布版模组里仍值得提示（很多模组带源码/工具目录）。
const PYTHON_EXTENSIONS: &[&str] = &["py"];
/// 其他平台的原生库（在 Windows 的 PZ 模组里出现只作中等风险提示）。
const FOREIGN_LIB_EXTENSIONS: &[&str] = &["so", "dylib"];

/// 类常量池里直接点名就值得报的类（类引用本身即可触发）。
fn java_class_rule(name: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match name {
        "java/lang/ProcessBuilder" | "java/lang/ProcessImpl" => {
            Some(("java-exec", "high", "调用系统命令（ProcessBuilder / ProcessImpl）"))
        }
        "java/net/URL"
        | "java/net/Socket"
        | "java/net/ServerSocket"
        | "java/net/DatagramSocket"
        | "java/net/HttpURLConnection"
        | "java/net/URLConnection"
        | "java/net/http/HttpClient"
        | "java/nio/channels/SocketChannel"
        | "java/nio/channels/ServerSocketChannel"
        | "javax/net/SocketFactory"
        | "javax/net/ssl/SSLSocketFactory" => {
            Some(("java-network", "medium", "网络访问（URL / Socket / HTTP）"))
        }
        "java/net/URLClassLoader" => {
            Some(("java-classloader", "medium", "使用 URLClassLoader 加载外部类"))
        }
        "java/io/FileOutputStream"
        | "java/io/FileWriter"
        | "java/io/RandomAccessFile"
        | "java/io/PrintWriter" => {
            Some(("java-file-write", "medium", "直接写入文件（FileOutputStream / FileWriter 等）"))
        }
        "sun/misc/Unsafe" | "jdk/internal/misc/Unsafe" => {
            Some(("java-unsafe", "medium", "使用 Unsafe 直接操作内存"))
        }
        "javax/script/ScriptEngineManager" => {
            Some(("java-script-engine", "medium", "运行时执行脚本（javax.script）"))
        }
        "java/lang/instrument/Instrumentation" => {
            Some(("java-instrument", "medium", "使用 java.lang.instrument 代理能力"))
        }
        _ => None,
    }
}

/// 常量池字符串里出现这些子串（小写比较）时提示“命令/持久化相关”。
const COMMAND_STRING_INDICATORS: &[&str] = &[
    "powershell",
    "cmd.exe",
    "cmd /c",
    "schtasks",
    "reg add",
    "regsvr32",
    "mshta",
    "wscript",
    "cscript",
    "certutil",
    "bitsadmin",
    "vssadmin",
    "programs\\startup",
    "currentversion\\run",
];

fn severity_rank(severity: &str) -> u8 {
    match severity {
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    }
}

fn lower_ext(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_pe_ext(ext: &str) -> bool {
    PE_EXTENSIONS.contains(&ext)
}

fn is_script_ext(ext: &str) -> bool {
    SCRIPT_EXTENSIONS.contains(&ext)
}

fn is_python_ext(ext: &str) -> bool {
    PYTHON_EXTENSIONS.contains(&ext)
}

fn is_executable_ext(ext: &str) -> bool {
    is_pe_ext(ext) || is_script_ext(ext) || is_python_ext(ext)
}

fn is_archive_ext(ext: &str) -> bool {
    matches!(ext, "jar" | "zip")
}

/// 压缩包成员名是否存在路径穿越 / 绝对路径（`../`、`/abs`、`C:\`）。
fn zip_entry_name_is_unsafe(name: &str) -> bool {
    if name.starts_with('/') || name.starts_with('\\') {
        return true;
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return true;
    }
    name.split(['/', '\\']).any(|segment| segment == "..")
}

// ---------------------------------------------------------------------------
// 扫描实现
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct JavaHit {
    severity: &'static str,
    title: &'static str,
    /// 命中的 API / 字符串特征
    members: BTreeSet<String>,
    /// 涉及的类（最多 4 个，避免报告膨胀）
    classes: Vec<String>,
}

#[derive(Debug, Default)]
struct JavaAccumulator {
    classes_total: usize,
    classes_unparsed: usize,
    unparsed_names: Vec<String>,
    short_names: usize,
    hits: BTreeMap<&'static str, JavaHit>,
}

impl JavaAccumulator {
    fn record(
        &mut self,
        code: &'static str,
        severity: &'static str,
        title: &'static str,
        member: &str,
        class_name: &str,
    ) {
        let hit = self.hits.entry(code).or_insert_with(|| JavaHit {
            severity,
            title,
            members: BTreeSet::new(),
            classes: Vec::new(),
        });
        hit.members.insert(member.to_string());
        if hit.classes.len() < 4 && !hit.classes.iter().any(|existing| existing == class_name) {
            hit.classes.push(class_name.to_string());
        }
    }
}

struct ScannedMod {
    item: ModSecurityItem,
    snapshot: ModSecuritySnapshotMod,
}

fn collect_mod_files(root: &Path) -> Vec<(String, PathBuf)> {
    fn visit(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            // 不跟随联接/符号链接，避免把离线映射的工坊目录再扫一遍或成环。
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("__MACOSX") {
                    continue;
                }
                visit(base, &path, out);
            } else if kind.is_file() {
                if let Ok(relative) = path.strip_prefix(base) {
                    out.push((
                        relative.to_string_lossy().replace('\\', "/"),
                        path,
                    ));
                }
            }
        }
    }

    let mut out = Vec::new();
    visit(root, root, &mut out);
    out.sort_by(|left, right| {
        left.0
            .to_lowercase()
            .cmp(&right.0.to_lowercase())
            .then_with(|| left.0.cmp(&right.0))
    });
    out
}

fn sha256_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

fn mtime_seconds(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn finding(
    severity: &str,
    code: &str,
    title: &str,
    detail: String,
    path: &str,
    line: Option<u32>,
) -> SecurityFinding {
    SecurityFinding {
        severity: severity.to_string(),
        code: code.to_string(),
        title: title.to_string(),
        detail,
        path: path.to_string(),
        line,
    }
}

/// 只读文件头 4 字节，用于判断真实类型（图片/文本扩展名伪装成 PE）。
fn file_magic(path: &Path) -> Option<[u8; 4]> {
    let mut file = fs::File::open(path).ok()?;
    let mut magic = [0_u8; 4];
    let mut filled = 0;
    while filled < magic.len() {
        let read = file.read(&mut magic[filled..]).ok()?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Some(magic)
}

/// 该扩展名属于“本应是无害内容”的类型，可用来判断 PE 伪装。
fn is_innocent_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "txt" | "md" | "json" | "xml"
            | "cfg" | "ini" | "log" | "csv" | "pdf" | "ogg" | "mp3" | "wav" | "ttf" | "otf"
    )
}

fn scan_mod_file(
    rel: &str,
    path: &Path,
    findings: &mut Vec<SecurityFinding>,
    size: u64,
) {
    let ext = lower_ext(rel);
    if is_pe_ext(&ext) {
        let title = if ext == "dll" { "携带原生 DLL 文件" } else { "携带可执行文件" };
        findings.push(finding(
            "high",
            "executable-file",
            title,
            format!("模组内包含 .{ext} 原生可执行文件（{} 字节）", size),
            rel,
            None,
        ));
    } else if is_script_ext(&ext) {
        findings.push(finding(
            "high",
            "script-file",
            "携带可执行脚本 / 快捷方式",
            format!("模组内包含 .{ext} 脚本或快捷方式文件（{} 字节）", size),
            rel,
            None,
        ));
    } else if is_python_ext(&ext) {
        findings.push(finding(
            "medium",
            "python-script",
            "携带 Python 脚本",
            format!(
                "模组内包含 .py 脚本（{} 字节）；通常只有源码/工具目录才需要它",
                size
            ),
            rel,
            None,
        ));
    } else if FOREIGN_LIB_EXTENSIONS.contains(&ext.as_str()) {
        findings.push(finding(
            "medium",
            "foreign-library",
            "携带其他平台的原生库",
            format!("模组内包含 .{ext} 原生库文件（{} 字节）", size),
            rel,
            None,
        ));
    }

    // 双扩展名：`readme.pdf.exe` / `poster.png.bat`
    if let Some((_stem, _)) = rel.rsplit_once('.') {
        let without_last = rel.trim_end_matches(&format!(".{ext}"));
        if without_last.contains('.') && is_executable_ext(&ext) {
            findings.push(finding(
                "high",
                "double-extension",
                "双扩展名伪装",
                format!("文件名以无害扩展名结尾再接 .{ext}，是典型的双扩展名伪装"),
                rel,
                None,
            ));
        }
    }

    // PE 伪装成图片 / 文本。
    if is_innocent_ext(&ext) {
        if let Some(magic) = file_magic(path) {
            if &magic[..2] == b"MZ" {
                findings.push(finding(
                    "high",
                    "disguised-pe",
                    "伪装成图片 / 文本的可执行文件",
                    format!("扩展名为 .{ext}，但文件头是 Windows PE（MZ）"),
                    rel,
                    None,
                ));
            } else if &magic == b"\x7fELF" {
                findings.push(finding(
                    "high",
                    "disguised-elf",
                    "伪装成图片 / 文本的 ELF 文件",
                    format!("扩展名为 .{ext}，但文件头是 ELF"),
                    rel,
                    None,
                ));
            }
        }
    }

    if is_archive_ext(&ext) {
        scan_archive(rel, &ext, path, findings);
    } else if ext == "lua" {
        scan_lua_file(rel, path, findings);
    }
}

fn scan_archive(rel: &str, archive_ext: &str, path: &Path, findings: &mut Vec<SecurityFinding>) {
    let Ok(file) = fs::File::open(path) else {
        return;
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        findings.push(finding(
            "low",
            "archive-unreadable",
            "无法解析的压缩包",
            "压缩包已损坏或不是标准 ZIP 格式，无法检查其内容".to_string(),
            rel,
            None,
        ));
        return;
    };

    let is_jar = archive_ext == "jar";
    let mut traversal: Vec<String> = Vec::new();
    let mut nested_pe: Vec<String> = Vec::new();
    let mut nested_script: Vec<String> = Vec::new();
    let mut java = JavaAccumulator::default();
    // 防 ZIP 炸弹：限制读取 class 的总字节数与条目数。
    let mut class_budget: u64 = 64 * 1024 * 1024;
    let entry_limit = archive.len().min(20_000);

    for index in 0..entry_limit {
        let Ok(mut entry) = archive.by_index(index) else {
            continue;
        };
        let name = entry.name().to_string();
        if name.ends_with('/') {
            continue;
        }
        if zip_entry_name_is_unsafe(&name) {
            if traversal.len() < 6 {
                traversal.push(name);
            }
            continue;
        }
        let entry_ext = lower_ext(&name);
        if is_pe_ext(&entry_ext) {
            if nested_pe.len() < 6 {
                nested_pe.push(name);
            }
            continue;
        }
        if is_script_ext(&entry_ext) {
            if nested_script.len() < 6 {
                nested_script.push(name);
            }
            continue;
        }
        if !is_jar || entry_ext != "class" || name.starts_with("META-INF/versions/") {
            continue;
        }
        let declared = entry.size();
        if declared > 8 * 1024 * 1024 || class_budget == 0 {
            continue;
        }
        let mut class_bytes = Vec::with_capacity(declared.min(1024 * 1024) as usize);
        // 只读限额内的字节，避免异常大条目拖垮内存。
        let remaining = usize::try_from(class_budget.min(8 * 1024 * 1024)).unwrap_or(8 * 1024 * 1024);
        if std::io::Read::by_ref(&mut entry)
            .take(remaining as u64)
            .read_to_end(&mut class_bytes)
            .is_err()
        {
            continue;
        }
        class_budget = class_budget.saturating_sub(class_bytes.len() as u64);
        let class_name = name.trim_end_matches(".class").to_string();
        if class_name.is_empty() {
            continue;
        }
        analyze_class(&class_name, &class_bytes, &mut java);
    }

    if !traversal.is_empty() {
        findings.push(finding(
            "high",
            "archive-path-traversal",
            "压缩包包含路径穿越条目",
            format!(
                "成员名含 `..` 或绝对路径（{}），解压时可能写到模组目录之外",
                traversal.join("、")
            ),
            rel,
            None,
        ));
    }
    if !nested_script.is_empty() {
        findings.push(finding(
            "high",
            "nested-script",
            "压缩包内藏有可执行脚本",
            format!("压缩包成员包含脚本/快捷方式：{}", nested_script.join("、")),
            rel,
            None,
        ));
    }
    if !nested_pe.is_empty() {
        findings.push(finding(
            "medium",
            "nested-executable",
            "压缩包内藏有原生可执行文件",
            format!(
                "压缩包成员包含 .exe/.dll 等原生可执行文件：{}",
                nested_pe.join("、")
            ),
            rel,
            None,
        ));
    }

    flush_java_findings(rel, &mut java, findings);
}

fn analyze_class(class_name: &str, bytes: &[u8], acc: &mut JavaAccumulator) {
    use java_class_rs::{parse_classfile, ConstantPoolEntry};

    acc.classes_total += 1;
    let simple = class_name.rsplit('/').next().unwrap_or(class_name);
    if simple.chars().count() <= 2 {
        acc.short_names += 1;
    }
    let Ok((_, class_file)) = parse_classfile(bytes) else {
        acc.classes_unparsed += 1;
        if acc.unparsed_names.len() < 3 {
            acc.unparsed_names.push(class_name.to_string());
        }
        return;
    };
    let pool = &class_file.constant_pool;
    // 常量池按槽位索引（Long / Double 占两个槽）。
    let mut slot_to_index: HashMap<u16, usize> = HashMap::with_capacity(pool.len());
    let mut slot: u16 = 1;
    for (index, entry) in pool.iter().enumerate() {
        slot_to_index.insert(slot, index);
        slot = slot.saturating_add(1);
        if entry.takes_two_slots() {
            slot = slot.saturating_add(1);
        }
    }

    for entry in pool {
        match entry {
            ConstantPoolEntry::Methodref(info) => {
                let owner = cp_class(pool, &slot_to_index, info.class_index);
                let (name, _desc) = cp_name_and_type(pool, &slot_to_index, info.name_and_type_index);
                if let (Some(owner), Some(name)) = (owner, name) {
                    record_method_rules(acc, class_name, owner, name);
                }
            }
            ConstantPoolEntry::InterfaceMethodref(info) => {
                let owner = cp_class(pool, &slot_to_index, info.class_index);
                let (name, _desc) = cp_name_and_type(pool, &slot_to_index, info.name_and_type_index);
                if let (Some(owner), Some(name)) = (owner, name) {
                    record_method_rules(acc, class_name, owner, name);
                }
            }
            ConstantPoolEntry::Class(info) => {
                if let Some(name) = cp_utf8(pool, &slot_to_index, info.name_index) {
                    let normalized = name.trim_start_matches('[');
                    if let Some((code, severity, title)) = java_class_rule(normalized) {
                        acc.record(code, severity, title, normalized, class_name);
                    }
                }
            }
            ConstantPoolEntry::Utf8(info) => {
                let lowered = info.value.to_ascii_lowercase();
                for indicator in COMMAND_STRING_INDICATORS {
                    if lowered.contains(indicator) {
                        acc.record(
                            "java-suspicious-string",
                            "medium",
                            "常量池出现可疑命令 / 持久化字符串",
                            indicator,
                            class_name,
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn cp_entry<'a>(
    pool: &'a [java_class_rs::ConstantPoolEntry],
    slots: &HashMap<u16, usize>,
    index: u16,
) -> Option<&'a java_class_rs::ConstantPoolEntry> {
    slots.get(&index).and_then(|&position| pool.get(position))
}

fn cp_utf8<'a>(
    pool: &'a [java_class_rs::ConstantPoolEntry],
    slots: &HashMap<u16, usize>,
    index: u16,
) -> Option<&'a str> {
    match cp_entry(pool, slots, index)? {
        java_class_rs::ConstantPoolEntry::Utf8(info) => Some(info.value.as_str()),
        _ => None,
    }
}

fn cp_class<'a>(
    pool: &'a [java_class_rs::ConstantPoolEntry],
    slots: &HashMap<u16, usize>,
    index: u16,
) -> Option<&'a str> {
    match cp_entry(pool, slots, index)? {
        java_class_rs::ConstantPoolEntry::Class(info) => cp_utf8(pool, slots, info.name_index),
        _ => None,
    }
}

fn cp_name_and_type<'a>(
    pool: &'a [java_class_rs::ConstantPoolEntry],
    slots: &HashMap<u16, usize>,
    index: u16,
) -> (Option<&'a str>, Option<&'a str>) {
    match cp_entry(pool, slots, index) {
        Some(java_class_rs::ConstantPoolEntry::NameAndType(info)) => (
            cp_utf8(pool, slots, info.name_index),
            cp_utf8(pool, slots, info.descriptor_index),
        ),
        _ => (None, None),
    }
}

fn record_method_rules(acc: &mut JavaAccumulator, class_name: &str, owner: &str, member: &str) {
    let member_label = format!("{owner}.{member}");
    if let Some((code, severity, title)) = java_class_rule(owner) {
        acc.record(code, severity, title, &member_label, class_name);
    }
    match (owner, member) {
        ("java/lang/Runtime", "exec") => acc.record(
            "java-exec",
            "high",
            "调用系统命令（Runtime.exec）",
            &member_label,
            class_name,
        ),
        ("java/lang/Runtime", "load")
        | ("java/lang/Runtime", "loadLibrary")
        | ("java/lang/System", "load")
        | ("java/lang/System", "loadLibrary") => acc.record(
            "java-native-load",
            "high",
            "加载本机动态库（System.load / Runtime.loadLibrary）",
            &member_label,
            class_name,
        ),
        ("java/lang/ClassLoader", "defineClass")
        | ("java/lang/invoke/MethodHandles$Lookup", "defineClass")
        | ("java/lang/invoke/MethodHandles$Lookup", "defineHiddenClass") => acc.record(
            "java-define-class",
            "high",
            "运行时动态定义类（defineClass）",
            &member_label,
            class_name,
        ),
        (
            "java/nio/file/Files",
            "write"
            | "writeString"
            | "newOutputStream"
            | "newBufferedWriter"
            | "copy"
            | "move"
            | "delete"
            | "deleteIfExists"
            | "createFile"
            | "createDirectory"
            | "createDirectories"
            | "createTempFile"
            | "createTempDirectory",
        ) => acc.record(
            "java-file-write",
            "medium",
            "写入文件（Files.write 等）",
            &member_label,
            class_name,
        ),
        _ => {}
    }
    if owner.starts_with("javax/script/") {
        acc.record(
            "java-script-engine",
            "medium",
            "运行时执行脚本（javax.script）",
            &member_label,
            class_name,
        );
    }
}

fn flush_java_findings(rel: &str, java: &mut JavaAccumulator, findings: &mut Vec<SecurityFinding>) {
    if java.classes_total == 0 {
        return;
    }
    if java.classes_unparsed > 0 {
        findings.push(finding(
            "low",
            "java-unparsed-class",
            "部分 class 文件无法解析",
            format!(
                "{} / {} 个 class 无法解析（可能损坏或结构异常），例：{}",
                java.classes_unparsed,
                java.classes_total,
                java.unparsed_names.join("、")
            ),
            rel,
            None,
        ));
    }
    if java.classes_total >= 20 && java.short_names * 10 >= java.classes_total * 4 {
        findings.push(finding(
            "low",
            "java-obfuscated",
            "类名高度混淆",
            format!(
                "{} / {} 个类的类名不超过 2 个字符，常见于混淆/加壳的模组",
                java.short_names, java.classes_total
            ),
            rel,
            None,
        ));
    }
    for (code, hit) in std::mem::take(&mut java.hits) {
        let members: Vec<&str> = hit.members.iter().take(6).map(String::as_str).collect();
        findings.push(finding(
            hit.severity,
            code,
            hit.title,
            format!("命中：{}；涉及类：{}", members.join("、"), hit.classes.join("、")),
            rel,
            None,
        ));
    }
    java.classes_total = 0;
    java.classes_unparsed = 0;
    java.unparsed_names.clear();
    java.short_names = 0;
}

fn lua_loadstring_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)\bloadstring\s*\(").expect("lua loadstring 正则必须能编译"))
}

fn lua_plain_load_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?:^|[^.:\w])load\s*\(([^()]*)\)").expect("lua load 正则必须能编译"))
}

/// loadstring(...) 一律算动态代码加载；裸 load(...) 只在参数看起来是拼接/解码/匿名函数时才算，
/// 否则会把合法模组里常见的 obj.load(...)、load(self, ...) 误报成动态加载。
fn lua_line_has_dynamic_load(line: &str) -> bool {
    if lua_loadstring_re().is_match(line) {
        return true;
    }
    for capture in lua_plain_load_re().captures_iter(line) {
        let Some(argument) = capture.get(1) else {
            continue;
        };
        let normalized = argument.as_str().trim().replace("...", "");
        if normalized.contains("..")
            || normalized.contains("string.")
            || normalized.contains("base64")
            || normalized.contains("function")
        {
            return true;
        }
    }
    false
}

fn lua_os_io_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)\bos\s*\.\s*(execute|remove|rename|tmpname)\b|\bio\s*\.\s*(popen|open|lines|read)\b")
            .expect("lua os/io 正则必须能编译")
    })
}

fn lua_file_api_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"\b(getFileWriter|getFileReader|getModFileWriter|getModFileReader)\s*\(")
            .expect("lua 文件 API 正则必须能编译")
    })
}

fn lua_traversal_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"\.\.[/\\]|[A-Za-z]:[/\\]").expect("lua 路径穿越正则必须能编译")
    })
}

fn lua_native_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r#"(?i)\b(package\s*\.\s*loadlib|ffi\s*\.\s*cdef)\b|require\s*\(\s*["'][^"']*\.(dll|so)"#)
            .expect("lua 原生加载正则必须能编译")
    })
}

fn lua_hex_escape_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"\\x[0-9a-fA-F]{2}").expect("lua 十六进制转义正则必须能编译"))
}

fn lua_long_token_re() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"[A-Za-z0-9+/]{200,}={0,2}").expect("lua 长编码串正则必须能编译"))
}

fn scan_lua_file(rel: &str, path: &Path, findings: &mut Vec<SecurityFinding>) {
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if metadata.len() > 2 * 1024 * 1024 {
        return;
    }
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    let text = String::from_utf8_lossy(&bytes);

    let mut dynamic_line: Option<u32> = None;
    let mut os_io_line: Option<u32> = None;
    let mut native_line: Option<u32> = None;
    let mut encoded_line: Option<u32> = None;
    let mut file_api_lines: Vec<usize> = Vec::new();
    let mut traversal_lines: Vec<usize> = Vec::new();

    for (index, line) in text.lines().enumerate() {
        let line_number = (index + 1) as u32;
        if dynamic_line.is_none() && lua_line_has_dynamic_load(line) {
            dynamic_line = Some(line_number);
        }
        if os_io_line.is_none() && lua_os_io_re().is_match(line) {
            os_io_line = Some(line_number);
        }
        if native_line.is_none() && lua_native_re().is_match(line) {
            native_line = Some(line_number);
        }
        if lua_file_api_re().is_match(line) {
            file_api_lines.push(index);
        }
        if lua_traversal_re().is_match(line) {
            traversal_lines.push(index);
        }
        if encoded_line.is_none()
            && (lua_hex_escape_re().find_iter(line).count() >= 16
                || lua_long_token_re().is_match(line))
        {
            encoded_line = Some(line_number);
        }
    }

    // 只有“同一个调用（±2 行内）”同时出现文件 API 与路径穿越才算风险，
    // 避免把文件别处出现的 `../`（注释、相对 require、资源路径）误报成穿越写入。
    let traversal_line: Option<u32> = traversal_lines.iter().find_map(|&traversal| {
        let near_file_api = file_api_lines
            .iter()
            .any(|&api| api.abs_diff(traversal) <= 2);
        near_file_api.then_some((traversal + 1) as u32)
    });

    if let Some(line) = os_io_line {
        findings.push(finding(
            "medium",
            "lua-os-io",
            "Lua 中出现标准库 os / io 调用",
            "PZ 的 Lua 沙盒不提供完整的 os/io 标准库；出现这类调用通常意味着代码并非为游戏内 Lua 环境编写".to_string(),
            rel,
            Some(line),
        ));
    }
    if let Some(line) = traversal_line {
        findings.push(finding(
            "medium",
            "lua-path-traversal",
            "文件读写使用了相对路径穿越或绝对路径",
            "getFileWriter/getFileReader 调用里出现 `../` 或盘符绝对路径，可能读写 Zomboid 目录之外的文件".to_string(),
            rel,
            Some(line),
        ));
    }
    if let Some(line) = native_line {
        findings.push(finding(
            "medium",
            "lua-native-load",
            "Lua 尝试加载原生动态库",
            "出现 package.loadlib / ffi.cdef / require 动态库的写法".to_string(),
            rel,
            Some(line),
        ));
    }
    if let Some(line) = dynamic_line {
        findings.push(finding(
            "low",
            "lua-dynamic-code",
            "使用了动态代码加载（loadstring / load）",
            "动态拼接或解码后再执行的代码无法在静态阶段看清意图，需要结合上下文判断".to_string(),
            rel,
            Some(line),
        ));
    }
    if let Some(line) = encoded_line {
        findings.push(finding(
            "low",
            "lua-encoded-blob",
            "出现超长编码字符串",
            "单行包含大量十六进制转义或超长编码串，可能是被编码隐藏的载荷".to_string(),
            rel,
            Some(line),
        ));
    }
}

fn change_for_added(rel: &str) -> Option<SecurityChange> {
    let ext = lower_ext(rel);
    if is_executable_ext(&ext) {
        Some(SecurityChange {
            kind: "added".to_string(),
            severity: if is_python_ext(&ext) {
                "medium".to_string()
            } else {
                "high".to_string()
            },
            path: rel.to_string(),
            detail: format!("已存在的模组新增了可执行文件/脚本（.{ext}）"),
        })
    } else if is_archive_ext(&ext) {
        Some(SecurityChange {
            kind: "added".to_string(),
            severity: "medium".to_string(),
            path: rel.to_string(),
            detail: format!("已存在的模组新增了压缩包 / JAR（.{ext}）"),
        })
    } else if ext == "lua" {
        Some(SecurityChange {
            kind: "added".to_string(),
            severity: "low".to_string(),
            path: rel.to_string(),
            detail: "新增 Lua 脚本".to_string(),
        })
    } else {
        None
    }
}

fn change_for_modified(rel: &str) -> Option<SecurityChange> {
    let ext = lower_ext(rel);
    if is_executable_ext(&ext) {
        Some(SecurityChange {
            kind: "modified".to_string(),
            severity: if is_python_ext(&ext) {
                "medium".to_string()
            } else {
                "high".to_string()
            },
            path: rel.to_string(),
            detail: format!("可执行文件/脚本内容已变更（.{ext}）"),
        })
    } else if is_archive_ext(&ext) {
        Some(SecurityChange {
            kind: "modified".to_string(),
            severity: "medium".to_string(),
            path: rel.to_string(),
            detail: "JAR / 压缩包内容已更新（常见于模组更新，也可能是被替换）".to_string(),
        })
    } else {
        None
    }
}

fn change_for_removed(rel: &str) -> Option<SecurityChange> {
    let ext = lower_ext(rel);
    if is_executable_ext(&ext) || is_archive_ext(&ext) {
        Some(SecurityChange {
            kind: "removed".to_string(),
            severity: "info".to_string(),
            path: rel.to_string(),
            detail: "可执行文件/压缩包已从模组中移除".to_string(),
        })
    } else {
        None
    }
}

fn verdict_for(findings: &[SecurityFinding], changes: &[SecurityChange]) -> &'static str {
    let max = findings
        .iter()
        .map(|finding| severity_rank(&finding.severity))
        .chain(changes.iter().map(|change| severity_rank(&change.severity)))
        .max()
        .unwrap_or(0);
    match max {
        3 => "high",
        2 => "review",
        1 => "notice",
        _ => "clean",
    }
}

/// 只有“载荷/脚本/包/描述文件”值得做内容哈希；资源类大文件只记大小与修改时间。
fn needs_content_hash(rel: &str) -> bool {
    let ext = lower_ext(rel);
    is_executable_ext(&ext)
        || is_archive_ext(&ext)
        || FOREIGN_LIB_EXTENSIONS.contains(&ext.as_str())
        || matches!(ext.as_str(), "lua" | "class")
        || rel.eq_ignore_ascii_case("mod.info")
        || rel.eq_ignore_ascii_case("mod.info.disabled")
}
fn scan_mod(root: &ModRoot, previous: Option<&ModSecuritySnapshotMod>, now: u64) -> ScannedMod {
    let key = version_path_key(&root.path);
    let name = if root.name.trim().is_empty() {
        root.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        root.name.clone()
    };

    let files = collect_mod_files(&root.path);
    let mut findings: Vec<SecurityFinding> = Vec::new();
    let mut snapshot_files: BTreeMap<String, ModSecuritySnapshotFile> = BTreeMap::new();
    let mut total_bytes: u64 = 0;

    for (rel, path) in &files {
        let Ok(metadata) = fs::metadata(path) else {
            continue;
        };
        let size = metadata.len();
        let mtime = mtime_seconds(&metadata);
        total_bytes = total_bytes.saturating_add(size);
        let sha256 = if needs_content_hash(rel) {
            previous
                .and_then(|snapshot| snapshot.files.get(rel))
                .filter(|old| old.size == size && old.mtime == mtime && !old.sha256.is_empty())
                .map(|old| old.sha256.clone())
                .unwrap_or_else(|| sha256_file(path).unwrap_or_default())
        } else {
            // 资源类文件（图片/模型/音频）不做内容哈希：数量大、与安全判定无关；
            // 它们的变化由大小 + 修改时间兜底（change_for_modified 不会对资源文件升级结论）。
            String::new()
        };
        snapshot_files.insert(
            rel.clone(),
            ModSecuritySnapshotFile {
                size,
                mtime,
                sha256,
            },
        );
        scan_mod_file(rel, path, &mut findings, size);
    }

    let mut changes: Vec<SecurityChange> = Vec::new();
    let first_scan = previous.is_none();
    if let Some(previous) = previous {
        for (rel, current) in &snapshot_files {
            match previous.files.get(rel) {
                None => {
                    if let Some(change) = change_for_added(rel) {
                        changes.push(change);
                    }
                }
                Some(old) if old.sha256 != current.sha256 || old.size != current.size => {
                    if let Some(change) = change_for_modified(rel) {
                        changes.push(change);
                    }
                }
                _ => {}
            }
        }
        for rel in previous.files.keys() {
            if !snapshot_files.contains_key(rel) {
                if let Some(change) = change_for_removed(rel) {
                    changes.push(change);
                }
            }
        }
    }

    findings.sort_by(|left, right| {
        severity_rank(&right.severity)
            .cmp(&severity_rank(&left.severity))
            .then_with(|| left.code.cmp(&right.code))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.line.cmp(&right.line))
    });
    changes.sort_by(|left, right| {
        severity_rank(&right.severity)
            .cmp(&severity_rank(&left.severity))
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.path.cmp(&right.path))
    });

    let verdict = verdict_for(&findings, &changes).to_string();
    let item = ModSecurityItem {
        key: key.clone(),
        name,
        mod_id: root.mod_id.clone(),
        source: root.source.clone(),
        workshop_id: root.workshop_id.clone(),
        root_path: root.path.to_string_lossy().into_owned(),
        verdict,
        files_scanned: files.len(),
        total_bytes,
        findings,
        changes,
        first_scan,
    };
    let snapshot = ModSecuritySnapshotMod {
        updated_at: now,
        files: snapshot_files,
    };
    ScannedMod { item, snapshot }
}

// ---------------------------------------------------------------------------
// Tauri 命令
// ---------------------------------------------------------------------------

#[tauri::command]
pub(crate) fn start_mod_security_scan(app: tauri::AppHandle) -> Result<u64, String> {
    let scan_id = NEXT_MOD_SECURITY_SCAN_ID.fetch_add(1, Ordering::Relaxed);
    thread::spawn(move || {
        let roots = collect_mod_roots();
        let total = roots.len();
        let _ = app.emit(
            MOD_SECURITY_EVENT,
            ModSecurityScanUpdate {
                scan_id,
                status: "started".to_string(),
                scanned: 0,
                total,
                item: None,
                error: None,
            },
        );

        let state_path = match mod_security_state_path() {
            Ok(path) => path,
            Err(error) => {
                let _ = app.emit(
                    MOD_SECURITY_EVENT,
                    ModSecurityScanUpdate {
                        scan_id,
                        status: "error".to_string(),
                        scanned: 0,
                        total,
                        item: None,
                        error: Some(error),
                    },
                );
                return;
            }
        };
        let mut state = read_state(&state_path);
        let started = Instant::now();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let mut items: Vec<ModSecurityItem> = Vec::with_capacity(total);

        for (index, root) in roots.iter().enumerate() {
            let key = version_path_key(&root.path);
            let previous = state.mods.get(&key).cloned();
            let ScannedMod { item, snapshot } = scan_mod(root, previous.as_ref(), now);
            state.mods.insert(key, snapshot);
            items.push(item.clone());
            let _ = app.emit(
                MOD_SECURITY_EVENT,
                ModSecurityScanUpdate {
                    scan_id,
                    status: "item".to_string(),
                    scanned: index + 1,
                    total,
                    item: Some(item),
                    error: None,
                },
            );
        }

        // 基线写失败只影响“下次还能不能对比变更”，不影响本次报告展示。
        if let Err(error) = write_json_file(&state_path, &state) {
            eprintln!("模组安全扫描：写基线失败: {error}");
        }

        // 每次扫描单独存档到 mod-security-logs/scan-<本地时间>.json，并按份数上限清理旧日志。
        let mut save_error: Option<String> = None;
        match mod_security_logs_dir() {
            Ok(logs_dir) => {
                let file_name = scan_log_file_name();
                let log_path = logs_dir.join(&file_name);
                let report = ModSecurityReport {
                    version: REPORT_VERSION,
                    scanned_at: now,
                    duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    items,
                    log_path: Some(log_path.to_string_lossy().into_owned()),
                };
                match write_json_file(&log_path, &report) {
                    Ok(()) => prune_scan_logs(&logs_dir, MAX_SCAN_LOGS, &file_name),
                    Err(error) => save_error = Some(format!("保存扫描报告失败: {error}")),
                }
            }
            Err(error) => save_error = Some(error),
        }

        let _ = app.emit(
            MOD_SECURITY_EVENT,
            ModSecurityScanUpdate {
                scan_id,
                status: if save_error.is_some() { "error".to_string() } else { "completed".to_string() },
                scanned: total,
                total,
                item: None,
                error: save_error,
            },
        );
    });
    Ok(scan_id)
}

#[tauri::command]
pub(crate) fn get_mod_security_report() -> Result<Option<ModSecurityReport>, String> {
    if let Ok(logs_dir) = mod_security_logs_dir() {
        if let Some(report) = read_latest_scan_log(&logs_dir) {
            return Ok(Some(report));
        }
    }
    // 兼容旧版本：升级前只有单文件报告，日志文件夹还没有内容时回退读它。
    let legacy = mod_security_report_path()?;
    Ok(read_report(&legacy))
}

/// 在资源管理器里打开扫描日志文件夹（不存在则先创建）。
#[tauri::command]
pub(crate) fn open_mod_security_log_folder() -> Result<String, String> {
    let directory = mod_security_logs_dir()?;
    fs::create_dir_all(&directory).map_err(|error| format!("创建扫描日志文件夹失败：{error}"))?;

    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg(&directory)
            .spawn()
            .map_err(|error| format!("打开扫描日志文件夹失败：{error}"))?;
        Ok(directory.to_string_lossy().into_owned())
    }
    #[cfg(not(windows))]
    {
        Err("打开扫描日志文件夹只支持 Windows".to_string())
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_zip_entry(zip: &mut zip::ZipWriter<fs::File>, name: &str, bytes: &[u8]) {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }

    fn write_jar(path: &Path, entries: &[(&str, &[u8])]) {
        let file = fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        for (name, bytes) in entries {
            write_zip_entry(&mut zip, name, bytes);
        }
        zip.finish().unwrap();
    }

    /// 构造最小可解析 class：只带 this/super 与指定的方法引用、类引用、Utf8 字符串。
    fn build_test_class(
        method_refs: &[(&str, &str)],
        class_refs: &[&str],
        strings: &[&str],
    ) -> Vec<u8> {
        let mut pool: Vec<Vec<u8>> = Vec::new();
        fn push_utf8(pool: &mut Vec<Vec<u8>>, value: &str) -> u16 {
            let mut entry = vec![1_u8];
            entry.extend_from_slice(&(value.len() as u16).to_be_bytes());
            entry.extend_from_slice(value.as_bytes());
            pool.push(entry);
            pool.len() as u16
        }
        fn push_class(pool: &mut Vec<Vec<u8>>, name_index: u16) -> u16 {
            let mut entry = vec![7_u8];
            entry.extend_from_slice(&name_index.to_be_bytes());
            pool.push(entry);
            pool.len() as u16
        }

        let this_name = push_utf8(&mut pool, "test/Probe");
        let this_class = push_class(&mut pool, this_name);
        let super_name = push_utf8(&mut pool, "java/lang/Object");
        let super_class = push_class(&mut pool, super_name);

        for (owner, member) in method_refs {
            let owner_index = push_utf8(&mut pool, owner);
            let owner_class = push_class(&mut pool, owner_index);
            let member_index = push_utf8(&mut pool, member);
            let desc_index = push_utf8(&mut pool, "()V");
            let mut name_and_type = vec![12_u8];
            name_and_type.extend_from_slice(&member_index.to_be_bytes());
            name_and_type.extend_from_slice(&desc_index.to_be_bytes());
            pool.push(name_and_type);
            let nat_index = pool.len() as u16;
            let mut methodref = vec![10_u8];
            methodref.extend_from_slice(&owner_class.to_be_bytes());
            methodref.extend_from_slice(&nat_index.to_be_bytes());
            pool.push(methodref);
        }
        for name in class_refs {
            let name_index = push_utf8(&mut pool, name);
            push_class(&mut pool, name_index);
        }
        for value in strings {
            push_utf8(&mut pool, value);
        }

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0xcafebabe_u32.to_be_bytes());
        bytes.extend_from_slice(&0_u16.to_be_bytes());
        bytes.extend_from_slice(&52_u16.to_be_bytes());
        bytes.extend_from_slice(&((pool.len() + 1) as u16).to_be_bytes());
        for entry in &pool {
            bytes.extend_from_slice(entry);
        }
        bytes.extend_from_slice(&0x0021_u16.to_be_bytes());
        bytes.extend_from_slice(&this_class.to_be_bytes());
        bytes.extend_from_slice(&super_class.to_be_bytes());
        bytes.extend_from_slice(&0_u16.to_be_bytes()); // interfaces
        bytes.extend_from_slice(&0_u16.to_be_bytes()); // fields
        bytes.extend_from_slice(&0_u16.to_be_bytes()); // methods
        bytes.extend_from_slice(&0_u16.to_be_bytes()); // attributes
        bytes
    }

    fn mod_root(path: &Path, name: &str) -> ModRoot {
        ModRoot {
            path: path.to_path_buf(),
            source: "local".to_string(),
            workshop_id: None,
            mod_id: name.to_lowercase(),
            name: name.to_string(),
        }
    }

    #[test]
    fn zip_entry_names_are_checked_for_traversal() {
        assert!(zip_entry_name_is_unsafe("../evil.lua"));
        assert!(zip_entry_name_is_unsafe("a/../../evil.lua"));
        assert!(zip_entry_name_is_unsafe("..\\evil.lua"));
        assert!(zip_entry_name_is_unsafe("/etc/passwd"));
        assert!(zip_entry_name_is_unsafe("C:\\Windows\\evil.dll"));
        assert!(!zip_entry_name_is_unsafe("media/lua/client/ok.lua"));
        assert!(!zip_entry_name_is_unsafe("a..b/c.lua"));
    }

    #[test]
    fn detects_executables_disguised_pe_and_double_extension() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("mod.info"), "name=Demo\nid=demo\n").unwrap();
        fs::create_dir_all(root.join("media/lua/client")).unwrap();
        fs::write(root.join("media/lua/client/ok.lua"), "print('hi')\n").unwrap();
        fs::write(root.join("tool.exe"), b"MZ\x90\x00payload").unwrap();
        fs::write(root.join("poster.png"), b"MZ\x90\x00not-a-png").unwrap();
        fs::write(root.join("readme.pdf.bat"), b"@echo off\n").unwrap();

        let scanned = scan_mod(&mod_root(root, "Demo"), None, 1);
        let codes: Vec<&str> = scanned
            .item
            .findings
            .iter()
            .map(|finding| finding.code.as_str())
            .collect();
        assert!(codes.contains(&"executable-file"));
        assert!(codes.contains(&"disguised-pe"));
        assert!(codes.contains(&"double-extension"));
        assert!(codes.contains(&"script-file"));
        assert_eq!(scanned.item.verdict, "high");
        assert!(scanned.item.first_scan);
        assert!(scanned.item.changes.is_empty());
    }

    #[test]
    fn clean_lua_only_mod_stays_clean() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("mod.info"), "name=Clean\nid=clean\n").unwrap();
        fs::create_dir_all(root.join("media/lua/shared")).unwrap();
        fs::write(
            root.join("media/lua/shared/clean.lua"),
            "local function hello()\n    print('ok')\nend\nhello()\n",
        )
        .unwrap();

        let scanned = scan_mod(&mod_root(root, "Clean"), None, 1);
        assert_eq!(scanned.item.verdict, "clean");
        assert!(scanned.item.findings.is_empty());
        assert_eq!(scanned.item.files_scanned, 2);
    }

    #[test]
    fn detects_java_exec_native_and_network_calls_in_jar() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("mod.info"), "name=JarDemo\nid=jardemo\n").unwrap();
        let class_bytes = build_test_class(
            &[
                ("java/lang/Runtime", "exec"),
                ("java/lang/System", "loadLibrary"),
                ("java/net/http/HttpClient", "send"),
            ],
            &["java/lang/ProcessBuilder"],
            &["powershell -NoProfile -enc ABC"],
        );
        write_jar(
            &root.join("demo.jar"),
            &[("a/b/Evil.class", &class_bytes)],
        );

        let scanned = scan_mod(&mod_root(root, "JarDemo"), None, 1);
        let codes: Vec<&str> = scanned
            .item
            .findings
            .iter()
            .map(|finding| finding.code.as_str())
            .collect();
        assert!(codes.contains(&"java-exec"), "codes={codes:?}");
        assert!(codes.contains(&"java-native-load"), "codes={codes:?}");
        assert!(codes.contains(&"java-network"), "codes={codes:?}");
        assert!(codes.contains(&"java-suspicious-string"), "codes={codes:?}");
        let exec = scanned
            .item
            .findings
            .iter()
            .find(|finding| finding.code == "java-exec")
            .unwrap();
        assert_eq!(exec.severity, "high");
        assert_eq!(exec.path, "demo.jar");
        assert!(exec.detail.contains("java/lang/Runtime.exec"), "{}", exec.detail);
        assert_eq!(scanned.item.verdict, "high");
    }

    #[test]
    fn detects_zip_traversal_nested_scripts_and_nested_dll() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("mod.info"), "name=ZipDemo\nid=zipdemo\n").unwrap();
        write_jar(
            &root.join("bundle.zip"),
            &[
                ("safe/readme.txt", b"hello"),
                ("safe/run.bat", b"@echo off"),
                ("safe/native.dll", b"MZ\x90\x00"),
            ],
        );
        // 路径穿越条目名直接走纯函数检测（zip 写入库可能拒绝 `..` 成员名）。
        assert!(zip_entry_name_is_unsafe("../../outside.txt"));

        let scanned = scan_mod(&mod_root(root, "ZipDemo"), None, 1);
        let codes: Vec<&str> = scanned
            .item
            .findings
            .iter()
            .map(|finding| finding.code.as_str())
            .collect();
        assert!(codes.contains(&"nested-script"), "codes={codes:?}");
        assert!(codes.contains(&"nested-executable"), "codes={codes:?}");
        assert_eq!(scanned.item.verdict, "high");
    }

    #[test]
    fn detects_lua_risky_patterns() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("mod.info"), "name=LuaDemo\nid=luademo\n").unwrap();
        fs::create_dir_all(root.join("media/lua/client")).unwrap();
        fs::write(
            root.join("media/lua/client/sneaky.lua"),
            concat!(
                "local payload = loadstring(decoded)()\n",
                "os.execute('whoami')\n",
                "local f = getFileWriter('../outside.txt')\n",
                "local long = '",
            ),
        )
        .unwrap();
        // 追加一行超长十六进制转义串（16 个以上 \\xNN）。
        let hex_line = "\\x48".repeat(20);
        let mut content = fs::read_to_string(root.join("media/lua/client/sneaky.lua")).unwrap();
        content.push_str(&format!("{hex_line}'\n"));
        fs::write(root.join("media/lua/client/sneaky.lua"), content).unwrap();

        let scanned = scan_mod(&mod_root(root, "LuaDemo"), None, 1);
        let codes: Vec<&str> = scanned
            .item
            .findings
            .iter()
            .map(|finding| finding.code.as_str())
            .collect();
        assert!(codes.contains(&"lua-dynamic-code"), "codes={codes:?}");
        assert!(codes.contains(&"lua-os-io"), "codes={codes:?}");
        assert!(codes.contains(&"lua-path-traversal"), "codes={codes:?}");
        assert!(codes.contains(&"lua-encoded-blob"), "codes={codes:?}");
        let traversal = scanned
            .item
            .findings
            .iter()
            .find(|finding| finding.code == "lua-path-traversal")
            .unwrap();
        assert_eq!(traversal.line, Some(3));
        assert_eq!(scanned.item.verdict, "review");
    }

    #[test]
    fn second_scan_reports_added_executable_and_modified_jar() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("mod.info"), "name=Update\nid=update\n").unwrap();
        write_jar(&root.join("core.jar"), &[("a/b/Clean.class", b"not-a-class")]);

        let first = scan_mod(&mod_root(root, "Update"), None, 100);
        assert!(first.item.first_scan);
        assert!(first.item.changes.is_empty());
        // 一个无法解析的 class 只算 low（notice），不升级为高危。
        assert_eq!(first.item.verdict, "notice");

        // 模拟一次更新：已有的 JAR 被改写 + 新增脚本。
        write_jar(
            &root.join("core.jar"),
            &[("a/b/Clean.class", b"changed-bytes")],
        );
        fs::write(root.join("run.bat"), b"@echo off\n").unwrap();

        let second = scan_mod(&mod_root(root, "Update"), Some(&first.snapshot), 200);
        assert!(!second.item.first_scan);
        assert_eq!(second.item.verdict, "high");
        let added = second
            .item
            .changes
            .iter()
            .find(|change| change.path == "run.bat")
            .unwrap();
        assert_eq!(added.kind, "added");
        assert_eq!(added.severity, "high");
        let modified = second
            .item
            .changes
            .iter()
            .find(|change| change.path == "core.jar")
            .unwrap();
        assert_eq!(modified.kind, "modified");
        assert_eq!(modified.severity, "medium");
    }

    #[test]
    fn jar_update_alone_escalates_to_review() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("mod.info"), "name=JarOnly\nid=jaronly\n").unwrap();
        let clean_class = build_test_class(&[("java/lang/StringBuilder", "append")], &[], &[]);
        write_jar(&root.join("m.jar"), &[("a/b/Ok.class", &clean_class)]);

        let first = scan_mod(&mod_root(root, "JarOnly"), None, 1);
        assert_eq!(first.item.verdict, "clean", "{:?}", first.item.findings);

        write_jar(&root.join("m.jar"), &[("a/b/Ok.class", &build_test_class(&[], &[], &["v2"]))]);
        let second = scan_mod(&mod_root(root, "JarOnly"), Some(&first.snapshot), 2);
        assert_eq!(second.item.verdict, "review");

        // 没变化时再次扫描不应再报变更。
        let third = scan_mod(&mod_root(root, "JarOnly"), Some(&second.snapshot), 3);
        assert!(third.item.changes.is_empty());
        assert_eq!(third.item.verdict, "clean");
    }

    #[test]
    fn scan_log_names_are_timestamped_and_sortable() {
        let name = scan_log_file_name();
        assert!(name.starts_with("scan-") && name.ends_with(".json"), "{name}");
        #[cfg(windows)]
        {
            // 本地时间戳 YYYYMMDD-HHMMSS-mmm：8 位日期 + '-' + 6 位时间 + '-' + 3 位毫秒。
            let digits = &name["scan-".len()..name.len() - ".json".len()];
            assert_eq!(digits.len(), 19, "{name}");
            let bytes = digits.as_bytes();
            assert!(bytes[8] == b'-' && bytes[15] == b'-', "{name}");
            assert!(
                digits.chars().filter(|c| *c != '-').all(|c| c.is_ascii_digit()),
                "{name}"
            );
        }
    }

    #[test]
    fn latest_scan_log_is_the_newest_report_and_old_ones_are_pruned() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("mod-security-logs");
        fs::create_dir_all(&dir).unwrap();
        let report = |scanned_at: u64, log_path: &Path| ModSecurityReport {
            version: REPORT_VERSION,
            scanned_at,
            duration_ms: 10,
            items: Vec::new(),
            log_path: Some(log_path.to_string_lossy().into_owned()),
        };
        let older = dir.join("scan-20261226-100000-000.json");
        let newest = dir.join("scan-20261226-120000-500.json");
        write_json_file(&older, &report(100, &older)).unwrap();
        write_json_file(&newest, &report(200, &newest)).unwrap();
        // 非 scan- 前缀的文件不参与“最新报告”判定与清理。
        let unrelated = dir.join("notes.json");
        fs::write(&unrelated, "{}").unwrap();

        let latest = read_latest_scan_log(&dir).expect("应能读到最新报告");
        assert_eq!(latest.scanned_at, 200);
        assert_eq!(latest.log_path.as_deref(), Some(newest.to_string_lossy().as_ref()));

        prune_scan_logs(&dir, 1, "scan-20261226-120000-500.json");
        assert!(!older.exists());
        assert!(newest.exists());
        assert!(unrelated.exists());
        assert_eq!(read_latest_scan_log(&dir).unwrap().scanned_at, 200);
    }

    #[test]
    fn report_without_log_path_still_deserializes() {
        // 旧的单文件报告没有 logPath 字段，升级后仍要能读出来。
        let legacy = r#"{"version":1,"scannedAt":123,"durationMs":9,"items":[]}"#;
        let report: ModSecurityReport = serde_json::from_str(legacy).unwrap();
        assert_eq!(report.scanned_at, 123);
        assert!(report.log_path.is_none());
    }

    /// 真实环境冒烟：扫描本机全部模组根目录（本地 + 创意工坊），打印每个模组的结论与证据。
    /// 依赖本机模组目录，默认忽略；手动运行：
    /// `cargo test --lib real_world_scan_smoke -- --ignored --nocapture`
    #[test]
    #[ignore = "依赖本机模组目录"]
    fn real_world_scan_smoke() {
        let roots = crate::collect_mod_roots();
        assert!(!roots.is_empty(), "本机应至少存在一个模组根目录");
        let mut state = ModSecurityState::default();
        let started = Instant::now();
        for root in &roots {
            let key = crate::version_path_key(&root.path);
            let scanned = scan_mod(root, state.mods.get(&key), 1);
            eprintln!(
                "[{}] verdict={} files={} bytes={} findings={} changes={} name={}",
                root.source,
                scanned.item.verdict,
                scanned.item.files_scanned,
                scanned.item.total_bytes,
                scanned.item.findings.len(),
                scanned.item.changes.len(),
                scanned.item.name
            );
            for item in &scanned.item.findings {
                eprintln!(
                    "    {} {} {} | {} | {}",
                    item.severity, item.code, item.path, item.title, item.detail
                );
            }
            state.mods.insert(key, scanned.snapshot);
        }
        eprintln!("scanned {} mod roots in {:?}", roots.len(), started.elapsed());
        assert!(roots.len() > 0);
    }
}