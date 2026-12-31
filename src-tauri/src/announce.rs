//! 启动器公告：从官网静态 JSON 拉取标题栏下方的公告栏内容。
//!
//! 数据源是 `pzmapi.sanyec.top/api/announce.json`（手动维护，与更新源同站点）。
//! 启动器只读；所有字段都按「缺失 / 坏值安全」处理，一条坏数据只丢自己，
//! 不会让整条公告栏消失。正文用结构化 `segments` 下发，不解析 HTML，
//! 内联 SVG 只允许作为 `<img>` 的 data URI 渲染（不执行脚本）。

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// 公告数据地址：
/// - `tauri:dev`（debug 构建）走 Vite 开发服务器；`vite.config.ts` 的中间件把
///   `update-api/api/announce.json` 映射到 `/api/announce.json`，改完 JSON
///   刷新页面即可看到，不需要部署。
/// - 正式构建（release）走官网 API 公网地址。
#[cfg(debug_assertions)]
pub(crate) const ANNOUNCE_FEED_URL: &str = "http://127.0.0.1:10002/api/announce.json";
#[cfg(not(debug_assertions))]
pub(crate) const ANNOUNCE_FEED_URL: &str = "https://pzmapi.sanyec.top/api/announce.json";

const ANNOUNCE_REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_ANNOUNCEMENTS: usize = 4;
const MAX_SEGMENTS: usize = 64;
const MAX_TEXT_CHARS: usize = 300;
const MAX_ALT_CHARS: usize = 32;
const MAX_SVG_CHARS: usize = 8192;
const MAX_ICON_URL_CHARS: usize = 2048;

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnnouncementFeed {
    #[serde(default)]
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) updated_at: String,
    /// 缺省视为开启；显式 false 时整条公告栏隐藏（announcements 会清空）。
    #[serde(default = "default_enabled")]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) announcements: Vec<Announcement>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Announcement {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) segments: Vec<AnnouncementSegment>,
}

/// 公告正文片段：`type` 为 `text`（缺省）或 `icon`。
/// - text：`text` + 可选 `color`（red / yellow / blue，其他值按普通文字）。
/// - icon：`svg` 内联 SVG 源码，或 `src` 图片地址（http(s) 绝对地址 / 相对
///   announce.json 的路径，仅支持 .svg / .png）；可选 `alt`。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AnnouncementSegment {
    #[serde(default, rename = "type")]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) color: Option<String>,
    #[serde(default)]
    pub(crate) src: Option<String>,
    #[serde(default)]
    pub(crate) svg: Option<String>,
    #[serde(default)]
    pub(crate) alt: Option<String>,
}

/// 去掉首尾空白与不可见控制字符，并按字符数截断（避免手改 JSON 里的超长文本撑破公告栏）。
fn clipped(value: &str, max_chars: usize) -> String {
    value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

fn optional_clipped(value: Option<String>, max_chars: usize) -> Option<String> {
    value
        .as_deref()
        .map(|value| clipped(value, max_chars))
        .filter(|value| !value.is_empty())
}

/// 只认红 / 黄 / 蓝三种着重色，其余按普通文字处理。
fn normalize_color(value: Option<String>) -> Option<String> {
    let color = value?.trim().to_ascii_lowercase();
    matches!(color.as_str(), "red" | "yellow" | "blue").then_some(color)
}

/// 图标地址：允许 http(s) 绝对地址，或按公告 JSON 所在地址解析的相对路径；
/// 只接受 svg / png 两种扩展名，绝不允许 `javascript:` 等协议进入 webview。
fn icon_url(value: &str, base_url: Option<&str>) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_ICON_URL_CHARS {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let resolved = if lower.starts_with("https://") || lower.starts_with("http://") {
        trimmed.to_string()
    } else {
        if trimmed.starts_with("//") || trimmed.contains(':') {
            return None;
        }
        let base = reqwest::Url::parse(base_url?).ok()?;
        base.join(trimmed).ok()?.to_string()
    };
    let resolved_lower = resolved.to_ascii_lowercase();
    if !(resolved_lower.starts_with("https://") || resolved_lower.starts_with("http://")) {
        return None;
    }
    let path = resolved_lower
        .split(['?', '#'])
        .next()
        .unwrap_or(&resolved_lower);
    if !(path.ends_with(".svg") || path.ends_with(".png")) {
        return None;
    }
    Some(resolved)
}

/// 内联 SVG 的基本清洗：必须以 `<svg` 开头、`</svg>`（或自闭合）结尾，
/// 拒绝脚本 / 事件处理器 / foreignObject。最终由前端塞进 `<img>` 的 data URI，
/// 脚本在那里本来就不会执行，这里是第二道保险。
fn inline_svg(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_SVG_CHARS {
        return None;
    }
    let without_decl = if trimmed.starts_with("<?xml") {
        let rest = &trimmed[5..];
        let end = rest.find("?>")?;
        rest[end + 2..].trim()
    } else {
        trimmed
    };
    let lower = without_decl.to_ascii_lowercase();
    if !lower.starts_with("<svg") {
        return None;
    }
    if !lower.ends_with("</svg>") && !lower.ends_with("/>") {
        return None;
    }
    if lower.contains("<script")
        || lower.contains("javascript:")
        || lower.contains("<foreignobject")
        || contains_event_handler(&lower)
    {
        return None;
    }
    Some(without_decl.to_string())
}

/// 检查 ` onxxx=` 形式的内联事件处理器（大小写不敏感，传入的已是小写文本）。
fn contains_event_handler(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut cursor = 0;
    while let Some(offset) = lower[cursor..].find(" on") {
        let start = cursor + offset + 1; // 'o'
        let mut end = start + 2; // 跳过 "on"
        while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
            end += 1;
        }
        if end > start + 2 {
            let mut next = end;
            while next < bytes.len() && bytes[next] == b' ' {
                next += 1;
            }
            if next < bytes.len() && bytes[next] == b'=' {
                return true;
            }
        }
        cursor = start + 2;
    }
    false
}

fn normalize_segment(
    segment: AnnouncementSegment,
    base_url: Option<&str>,
) -> Option<AnnouncementSegment> {
    let kind = {
        let kind = clipped(&segment.kind, 16).to_ascii_lowercase();
        if kind.is_empty() {
            "text".to_string()
        } else {
            kind
        }
    };
    match kind.as_str() {
        "text" => {
            let text = clipped(&segment.text, MAX_TEXT_CHARS);
            if text.is_empty() {
                return None;
            }
            Some(AnnouncementSegment {
                kind,
                text,
                color: normalize_color(segment.color),
                src: None,
                svg: None,
                alt: None,
            })
        }
        "icon" => {
            let svg = segment.svg.as_deref().and_then(inline_svg);
            let src = if svg.is_none() {
                segment
                    .src
                    .as_deref()
                    .and_then(|value| icon_url(value, base_url))
            } else {
                None
            };
            if svg.is_none() && src.is_none() {
                return None;
            }
            Some(AnnouncementSegment {
                kind,
                text: String::new(),
                color: None,
                src,
                svg,
                alt: optional_clipped(segment.alt, MAX_ALT_CHARS),
            })
        }
        _ => None,
    }
}

/// 归一化单条公告：坏片段逐条丢弃，没有有效片段的整条公告丢弃。
fn normalize_announcement(
    announcement: Announcement,
    base_url: Option<&str>,
) -> Option<Announcement> {
    let segments: Vec<AnnouncementSegment> = announcement
        .segments
        .into_iter()
        .filter_map(|segment| normalize_segment(segment, base_url))
        .take(MAX_SEGMENTS)
        .collect();
    if segments.is_empty() {
        return None;
    }
    Some(Announcement {
        id: clipped(&announcement.id, 64),
        segments,
    })
}

/// 归一化整份公告数据：坏公告逐条丢弃，绝不因为一条坏数据让整条公告栏空白。
pub(crate) fn normalize_announcement_feed(
    feed: AnnouncementFeed,
    base_url: Option<&str>,
) -> AnnouncementFeed {
    let announcements = if feed.enabled {
        feed.announcements
            .into_iter()
            .filter_map(|announcement| normalize_announcement(announcement, base_url))
            .take(MAX_ANNOUNCEMENTS)
            .collect()
    } else {
        Vec::new()
    };
    AnnouncementFeed {
        version: feed.version,
        updated_at: clipped(&feed.updated_at, 40),
        enabled: feed.enabled,
        announcements,
    }
}

pub(crate) async fn fetch_announcements(feed_url: &str) -> Result<AnnouncementFeed, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("ProjectZomboidManager/", env!("CARGO_PKG_VERSION")))
        .timeout(ANNOUNCE_REQUEST_TIMEOUT)
        .build()
        .map_err(|error| format!("公告数据客户端初始化失败: {error}"))?;
    let feed = client
        .get(feed_url)
        .send()
        .await
        .map_err(|error| format!("公告数据访问失败: {error}"))?
        .error_for_status()
        .map_err(|error| format!("公告数据响应异常: {error}"))?
        .json::<AnnouncementFeed>()
        .await
        .map_err(|error| format!("公告数据解析失败: {error}"))?;
    Ok(normalize_announcement_feed(feed, Some(feed_url)))
}
