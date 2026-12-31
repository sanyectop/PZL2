/** 启动器公告栏：固定在标题栏下方、覆盖在背景之上。
 *  数据来自 pzmapi.sanyec.top/api/announce.json（Rust 命令 fetch_launcher_announcements），
 *  支持内联 SVG / PNG 图标与红黄蓝三色着重彩字；多条或超长公告以跑马灯横向滚动。 */
import { Box } from "@chakra-ui/react";
import { Fragment, useLayoutEffect, useRef, useState } from "react";
import {
  announcementMarqueeDurationSeconds,
  announcementPlainText,
  announcementSegmentIconSrc,
  announcementTextClass,
  shouldAnnouncementMarquee,
} from "../announcementUi";
import type { Announcement, AnnouncementSegment } from "../app/types";

function AnnouncementSegmentView({ segment }: { segment: AnnouncementSegment }) {
  if (segment.type === "icon") {
    const src = announcementSegmentIconSrc(segment);
    if (!src) {
      return null;
    }
    return (
      <img
        alt={segment.alt ?? ""}
        className="pz-announcement-icon"
        draggable={false}
        onError={(event) => {
          // 远程图标加载失败就隐藏，避免留一个破图占位。
          event.currentTarget.style.visibility = "hidden";
        }}
        src={src}
      />
    );
  }
  if (!segment.text) {
    return null;
  }
  return <span className={announcementTextClass(segment.color)}>{segment.text}</span>;
}

export function AnnouncementBar({
  announcements,
  closing = false,
  onClose,
}: {
  announcements: Announcement[];
  /** 正在播放关闭退场动画：此时仍渲染，由外层动画结束后再卸载。 */
  closing?: boolean;
  onClose?: () => void;
}) {
  const [overflow, setOverflow] = useState(false);
  const [loopWidth, setLoopWidth] = useState(0);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const measureRef = useRef<HTMLDivElement | null>(null);
  const marquee = announcements.length > 1 || overflow;

  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    const measureNode = measureRef.current;
    if (!viewport || !measureNode || announcements.length === 0) {
      return;
    }
    const measure = () => {
      const contentWidth = measureNode.scrollWidth;
      setLoopWidth(contentWidth);
      // 多条公告固定走跑马灯；只有单条时才需要按实际宽度判断是否超长。
      setOverflow(
        announcements.length === 1 &&
          shouldAnnouncementMarquee(1, contentWidth, viewport.clientWidth),
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(viewport);
    observer.observe(measureNode);
    // 字体加载完成后文字宽度会变化，补测一次。
    void document.fonts?.ready.then(measure).catch(() => undefined);
    return () => observer.disconnect();
  }, [announcements, marquee]);

  if (announcements.length === 0) {
    return null;
  }

  const loopDuration = announcementMarqueeDurationSeconds(loopWidth);
  const renderItems = () => (
    <>
      {announcements.map((announcement, itemIndex) => (
        <Fragment key={`${announcement.id || "announcement"}-${itemIndex}`}>
          {itemIndex > 0 ? (
            <span aria-hidden="true" className="pz-announcement-separator">
              ·
            </span>
          ) : null}
          <span className="pz-announcement-item" title={announcementPlainText(announcement)}>
            {announcement.segments.map((segment, segmentIndex) => (
              <AnnouncementSegmentView key={segmentIndex} segment={segment} />
            ))}
          </span>
        </Fragment>
      ))}
    </>
  );

  return (
    <Box
      aria-label="公告"
      className={`pz-announcement-bar${marquee ? " pz-announcement-bar-marquee" : ""}${closing ? " is-closing" : ""}`}
      role="region"
    >
      <Box className="pz-announcement-viewport" ref={viewportRef}>
        {marquee ? (
          <Box
            className="pz-announcement-marquee"
            style={{ animationDuration: `${loopDuration}s` }}
          >
            <Box className="pz-announcement-marquee-group">
              <Box className="pz-announcement-marquee-content" ref={measureRef}>
                {renderItems()}
              </Box>
            </Box>
            <Box aria-hidden="true" className="pz-announcement-marquee-group">
              <Box className="pz-announcement-marquee-content">{renderItems()}</Box>
            </Box>
          </Box>
        ) : (
          <Box className="pz-announcement-content" ref={measureRef}>
            {renderItems()}
          </Box>
        )}
      </Box>
      <button
        aria-label="关闭公告"
        className="pz-announcement-close"
        disabled={closing}
        onClick={onClose}
        title="关闭公告"
        type="button"
      >
        <span aria-hidden="true" className="pz-announcement-close-icon" />
      </button>
    </Box>
  );
}
