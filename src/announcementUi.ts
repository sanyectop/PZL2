/** 启动器公告栏的纯逻辑：数据筛选、图标地址与文字样式。（组件在 components/announcement.tsx） */
import type { Announcement, AnnouncementFeed, AnnouncementSegment } from "./app/types";

/** 进入界面后等待多久再弹出公告栏（先静默拉取数据，不打断刚进界面的操作）。 */
export const ANNOUNCEMENT_APPEAR_DELAY_MS = 3000;

/** 关闭公告时退场动画的时长（与 CSS --pz-dur-base 一致）。 */
export const ANNOUNCEMENT_CLOSE_MS = 180;

/** 跑马灯横向滚动速度（像素/秒），用来按内容宽度换算一轮时长。 */
export const ANNOUNCEMENT_MARQUEE_SPEED_PX_PER_SEC = 65;
export const ANNOUNCEMENT_MARQUEE_MIN_SECONDS = 10;

/** 多条公告，或单条公告宽度超出可视区时，改用跑马灯显示。 */
export function shouldAnnouncementMarquee(
  announcementCount: number,
  contentWidth: number,
  viewportWidth: number,
): boolean {
  return announcementCount > 1 || contentWidth > viewportWidth;
}

/** 跑马灯走完一轮所需的秒数：按内容宽度 ÷ 速度，最低 10 秒避免短内容闪得很快。 */
export function announcementMarqueeDurationSeconds(contentWidth: number): number {
  return Math.max(
    ANNOUNCEMENT_MARQUEE_MIN_SECONDS,
    Math.ceil(Math.max(0, contentWidth) / ANNOUNCEMENT_MARQUEE_SPEED_PX_PER_SEC),
  );
}

/** 内联 SVG 编码成 data URI 交给 <img> 渲染：SVG 里的脚本在 img 中不会执行。 */
export function announcementSvgDataUri(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg.trim())}`;
}

/** 图标片段最终可用的图片地址；文字片段或无效图标返回 null。 */
export function announcementSegmentIconSrc(segment: AnnouncementSegment): string | null {
  if (segment.type !== "icon") {
    return null;
  }
  if (segment.svg) {
    return announcementSvgDataUri(segment.svg);
  }
  return segment.src;
}

/** 红 / 黄 / 蓝着重色的类名；其他值按普通文字。 */
export function announcementTextClass(color: string | null | undefined): string {
  if (color === "red" || color === "yellow" || color === "blue") {
    return `pz-announcement-text pz-announcement-text-${color}`;
  }
  return "pz-announcement-text";
}

/** 过滤出真正能显示的公告：enabled 关闭、空文本、没有有效图标的片段都不算。 */
export function visibleAnnouncements(feed: AnnouncementFeed | null): Announcement[] {
  if (!feed || !feed.enabled) {
    return [];
  }
  return feed.announcements.filter((announcement) =>
    announcement.segments.some((segment) =>
      segment.type === "icon"
        ? announcementSegmentIconSrc(segment) !== null
        : segment.text.trim() !== "",
    ),
  );
}

/** 公告纯文本（标题 / 无障碍用）。 */
export function announcementPlainText(announcement: Announcement): string {
  return announcement.segments
    .map((segment) => (segment.type === "icon" ? "" : segment.text))
    .join("")
    .trim();
}
