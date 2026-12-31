import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import test from "node:test";
import {
  ANNOUNCEMENT_APPEAR_DELAY_MS,
  ANNOUNCEMENT_CLOSE_MS,
  ANNOUNCEMENT_MARQUEE_MIN_SECONDS,
  ANNOUNCEMENT_MARQUEE_SPEED_PX_PER_SEC,
  announcementMarqueeDurationSeconds,
  announcementPlainText,
  announcementSegmentIconSrc,
  announcementSvgDataUri,
  announcementTextClass,
  shouldAnnouncementMarquee,
  visibleAnnouncements,
} from "../src/announcementUi.ts";
import type { AnnouncementFeed, AnnouncementSegment } from "../src/app/types.ts";
import { appSource, cssSource, rustSource } from "./sourceText.ts";

function textSegment(text: string, color: AnnouncementSegment["color"] = null): AnnouncementSegment {
  return { type: "text", text, color, src: null, svg: null, alt: null };
}

function iconSegment(overrides: Partial<AnnouncementSegment> = {}): AnnouncementSegment {
  return { type: "icon", text: "", color: null, src: null, svg: null, alt: null, ...overrides };
}

test("encodes inline SVG as an image data URI", () => {
  const svg = " <svg viewBox='0 0 24 24'><path fill='#FFD166' d='M0 0'/></svg> ";
  assert.equal(
    announcementSvgDataUri(svg),
    `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg.trim())}`,
  );
});

test("resolves icon segments and text colors", () => {
  assert.equal(announcementSegmentIconSrc(textSegment("正文")), null);
  assert.equal(
    announcementSegmentIconSrc(iconSegment({ svg: "<svg></svg>" })),
    announcementSvgDataUri("<svg></svg>"),
  );
  assert.equal(
    announcementSegmentIconSrc(iconSegment({ src: "https://pzmapi.sanyec.top/api/announce/a.png" })),
    "https://pzmapi.sanyec.top/api/announce/a.png",
  );
  assert.equal(announcementSegmentIconSrc(iconSegment()), null);

  assert.equal(announcementTextClass(null), "pz-announcement-text");
  assert.equal(announcementTextClass("green"), "pz-announcement-text");
  assert.equal(announcementTextClass("red"), "pz-announcement-text pz-announcement-text-red");
  assert.equal(announcementTextClass("yellow"), "pz-announcement-text pz-announcement-text-yellow");
  assert.equal(announcementTextClass("blue"), "pz-announcement-text pz-announcement-text-blue");
});

test("filters disabled feeds and empty announcements", () => {
  const feed: AnnouncementFeed = {
    version: 1,
    updatedAt: "2026-12-31",
    enabled: true,
    announcements: [
      { id: "ok", segments: [textSegment("公告"), iconSegment({ svg: "<svg></svg>" })] },
      { id: "empty-text", segments: [textSegment("   ")] },
      { id: "broken-icon", segments: [iconSegment()] },
    ],
  };
  const visible = visibleAnnouncements(feed);
  assert.equal(visible.length, 1);
  assert.equal(visible[0].id, "ok");
  assert.equal(announcementPlainText(visible[0]), "公告");

  assert.deepEqual(visibleAnnouncements({ ...feed, enabled: false }), []);
  assert.deepEqual(visibleAnnouncements(null), []);
});

test("frontend fetches announcements and renders the bar under the titlebar", () => {
  assert.equal(ANNOUNCEMENT_APPEAR_DELAY_MS, 3000);
  assert.equal(ANNOUNCEMENT_CLOSE_MS, 180);
  // 公告先静默获取，不随延迟计时等待。
  assert.match(appSource, /invoke<AnnouncementFeed>\("fetch_launcher_announcements"\)/);
  assert.match(
    appSource,
    /const announcements = useMemo\(\(\) => visibleAnnouncements\(announcementFeed\), \[announcementFeed\]\);/,
  );
  // 进入界面 3 秒后才显示；隐私协议弹窗未关闭时不计时。
  assert.match(
    appSource,
    /if \(announcementReady \|\| showPrivacyConsent\) \{\s*return;\s*\}\s*const timer = window\.setTimeout\(\(\) => \{\s*setAnnouncementReady\(true\);\s*\}, ANNOUNCEMENT_APPEAR_DELAY_MS\);/s,
  );
  assert.match(
    appSource,
    /const announcementBarVisible =\s*announcementReady && !announcementDismissed && announcements\.length > 0;/,
  );
  assert.match(appSource, /pz-has-announcement/);
  assert.match(
    appSource,
    /<AnnouncementBar\s+announcements=\{announcements\}\s+closing=\{announcementClosing\}\s+onClose=\{closeAnnouncement\}\s+\/>/s,
  );
  assert.match(appSource, /\.catch\(\(\) => undefined\);/);
});

test("announcement bar has a close button with exit animation", () => {
  const componentSource = readFileSync(
    fileURLToPath(new URL("../src/components/announcement.tsx", import.meta.url)),
    "utf8",
  );
  assert.match(componentSource, /aria-label="关闭公告"/);
  assert.match(componentSource, /className="pz-announcement-close"/);
  assert.match(componentSource, /closing\?: boolean;/);
  assert.match(componentSource, /\$\{closing \? " is-closing" : ""\}/);
  assert.match(cssSource, /\.pz-announcement-close\s*\{[\s\S]*?position:\s*absolute;[\s\S]*?right:\s*0\.55rem;/);
  assert.match(cssSource, /\.pz-announcement-close-icon::before/);
  assert.match(
    cssSource,
    /\.pz-announcement-bar\s*\{[\s\S]*?animation:\s*pz-announcement-enter var\(--pz-dur-slow\) var\(--pz-ease-out\) both;/,
  );
  assert.match(
    cssSource,
    /\.pz-announcement-bar\.is-closing\s*\{\s*animation:\s*pz-announcement-exit var\(--pz-dur-base\) var\(--pz-ease-out\) both;\s*pointer-events:\s*none;\s*\}/,
  );
  assert.match(cssSource, /@keyframes pz-announcement-enter\s*\{[\s\S]*?translateY\(-100%\)/);
  assert.match(cssSource, /@keyframes pz-announcement-exit\s*\{[\s\S]*?translateY\(-100%\)/);
  // 关闭先播动画，180ms 后才卸载。
  assert.match(
    appSource,
    /const closeAnnouncement = \(\) => \{[\s\S]*?setAnnouncementClosing\(true\);[\s\S]*?\};/,
  );
  assert.match(
    appSource,
    /if \(!announcementClosing\) \{\s*return;\s*\}\s*const timer = window\.setTimeout\(\(\) => \{\s*setAnnouncementDismissed\(true\);\s*setAnnouncementClosing\(false\);\s*\}, ANNOUNCEMENT_CLOSE_MS\);/s,
  );
});

test("multiple or overflowing announcements scroll as a seamless marquee", () => {
  assert.equal(shouldAnnouncementMarquee(2, 10, 1000), true);
  assert.equal(shouldAnnouncementMarquee(1, 1000, 1000), false);
  assert.equal(shouldAnnouncementMarquee(1, 1001, 1000), true);
  assert.equal(announcementMarqueeDurationSeconds(0), ANNOUNCEMENT_MARQUEE_MIN_SECONDS);
  assert.equal(
    announcementMarqueeDurationSeconds(ANNOUNCEMENT_MARQUEE_SPEED_PX_PER_SEC * 12),
    12,
  );
  assert.equal(
    announcementMarqueeDurationSeconds(ANNOUNCEMENT_MARQUEE_SPEED_PX_PER_SEC * 12 + 1),
    13,
  );

  const componentSource = readFileSync(
    fileURLToPath(new URL("../src/components/announcement.tsx", import.meta.url)),
    "utf8",
  );
  assert.match(componentSource, /const marquee = announcements\.length > 1 \|\| overflow;/);
  assert.match(componentSource, /useLayoutEffect/);
  assert.match(componentSource, /new ResizeObserver\(measure\)/);
  assert.match(componentSource, /className="pz-announcement-marquee"/);
  assert.match(componentSource, /aria-hidden="true" className="pz-announcement-marquee-group"/);
  assert.match(componentSource, /pz-announcement-separator/);
  assert.match(componentSource, /animationDuration: `\$\{loopDuration\}s`/);
  assert.match(
    cssSource,
    /\.pz-announcement-marquee\s*\{[\s\S]*?animation:\s*pz-announcement-marquee 30s linear infinite;/,
  );
  assert.match(
    cssSource,
    /@keyframes pz-announcement-marquee\s*\{[\s\S]*?translateX\(-50%\)/,
  );
  assert.match(
    cssSource,
    /\.pz-announcement-marquee-group\s*\{[\s\S]*?padding-right:\s*3rem;/,
  );
  assert.match(
    cssSource,
    /\.pz-announcement-bar-marquee:hover \.pz-announcement-marquee\s*\{[\s\S]*?animation-play-state:\s*paused;/,
  );
});

test("announcement bar sits below the titlebar and supports red/yellow/blue text", () => {
  assert.match(cssSource, /--pz-announce-height:\s*2\.5rem;/);
  assert.match(cssSource, /--pz-announce-red:\s*#ff8a8a;/);
  assert.match(cssSource, /--pz-announce-yellow:\s*#ffd166;/);
  assert.match(cssSource, /--pz-announce-blue:\s*#74b9ff;/);
  assert.match(
    cssSource,
    /\.pz-announcement-bar\s*\{[\s\S]*?position:\s*fixed;[\s\S]*?top:\s*var\(--pz-titlebar-height\);/,
  );
  assert.match(cssSource, /\.pz-announcement-text-red\s*\{[^}]*var\(--pz-announce-red\)/s);
  assert.match(cssSource, /\.pz-announcement-text-yellow\s*\{[^}]*var\(--pz-announce-yellow\)/s);
  assert.match(cssSource, /\.pz-announcement-text-blue\s*\{[^}]*var\(--pz-announce-blue\)/s);
  assert.match(
    cssSource,
    /\.pz-app-shell\.pz-has-announcement\s*\{[\s\S]*?padding-top:\s*calc\(var\(--pz-titlebar-height\) \+ var\(--pz-announce-height\)\);/,
  );
  assert.match(
    cssSource,
    /\.pz-app-shell\.pz-has-announcement\.pz-shell-launch\s*\{\s*padding-top:\s*var\(--pz-titlebar-height\);\s*\}/,
  );
  assert.match(cssSource, /\.pz-announcement-icon\s*\{/);
  assert.match(appSource, /activePage === "launch" \? " pz-shell-launch" : ""/);
});

test("backend exposes the command and uses local debug / public release sources", () => {
  assert.match(
    rustSource,
    /const ANNOUNCE_FEED_URL: &str = "http:\/\/127\.0\.0\.1:10002\/api\/announce\.json";/,
  );
  assert.match(
    rustSource,
    /const ANNOUNCE_FEED_URL: &str = "https:\/\/pzmapi\.sanyec\.top\/api\/announce\.json";/,
  );
  assert.match(rustSource, /async fn fetch_launcher_announcements\(\) -> Result<announce::AnnouncementFeed, String>/);
  assert.match(rustSource, /fetch_launcher_announcements,/);
});

test("dev server maps the local update-api announce.json and icons", () => {
  const viteSource = readFileSync(
    fileURLToPath(new URL("../vite.config.ts", import.meta.url)),
    "utf8",
  );
  assert.match(viteSource, /function announceFeedPlugin\(\): Plugin/);
  assert.match(viteSource, /pathname === "\/api\/announce\.json"/);
  assert.match(viteSource, /pathname\.startsWith\("\/api\/announce\/"\)/);
  assert.match(viteSource, /update-api\(服务端请勿上传\)\/api\//);
  assert.match(viteSource, /plugins: \[react\(\), recommendFeedPlugin\(\), announceFeedPlugin\(\)\]/);
});
