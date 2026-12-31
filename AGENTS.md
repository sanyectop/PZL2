# Project Workspace Rules

## Sandbox and temporary-user policy

**Do not create any sandbox-related directory, user, profile, cache, temporary runtime, or test workspace inside the project folder.**

This includes, without limitation:

- `.tmp-*`, `.sandbox-*`, `.codex-sandbox*`, `sandbox-*`, `webview-test-*`
- local sandbox users or Windows accounts
- WebView2, browser, crashpad, or runtime data directories
- temporary build/runtime directories whose only purpose is sandbox testing

If isolation or temporary runtime storage is required, use an explicitly approved
location outside `F:\pzm` and clean it up afterward.

The project directory must contain only source, tests, documentation, build
configuration, and intentional project outputs.

## Product name: PZL2

The product is **PZL2** (full name **Plain Zomboid Launcher 2**), renamed from PZManager on
2026-12-26. **Only user-visible names were renamed.** Technical identifiers deliberately keep the
old spelling so existing users keep their data and in-place behaviour — do not "fix" the mismatch
and never run a blanket find-and-replace over the repo:

- Renamed: UI text, window titles, `productName` / `mainBinaryName` in `src-tauri/tauri.conf.json`
  (`PZL2`, so builds produce `PZL2_<version>_x64-setup.exe` and `PZL2.exe`), the top-nav logo
  text, the website, the docs, GitHub links (`sanyectop/PZL2`), and the launcher's console records
  (`[PZL2] …`).
- Kept: bundle identifier `com.sanyesama.pzmanager`; crate / lib / npm package names
  (`pzmanager`, `pzmanager_lib`); the data directory `%USERPROFILE%\Zomboid\.pzmanager` and the
  other on-disk names `.pzmanager-backups`, `pzmanager-ws-`, `pzmanager-pzopt-`; the named events
  `Local\PZManagerOverlayStop_<pid>` / `…Started_<pid>`; localStorage keys such as
  `pzmanager.launchMusic`; the `PZM_*` environment variables and Lua constants; `pzm_*` file names
  (`pzm-logo.png`, `pzm_autojoin.lua`); the domains `pzm.sanyec.top` / `pzmapi.sanyec.top` /
  `pzmlan.sanyec.top`; the recommend data id `pzmanager-main`; already-published download URLs
  whose file names contain `PZManager_<version>_…`.
- Logo: `pzm-logo.png` (512 px; master `docs/promo/pzm-logo-1024.png`) is a flat `#3182CE` rounded
  square with white Segoe UI Bold "PZL2". After changing it, copy it to `public/icons/` and
  `docs/promo/release-page/`, rebuild the demo (`npx vite build --config vite.demo.config.ts`,
  then mirror the output to `docs/demo/demo/`), and regenerate the app icons with
  `npx tauri icon docs/promo/pzm-logo-1024.png`.

## Official website (官网)

The public website (https://pzm.sanyec.top) lives in this repo at `docs/promo/release-page/`:

- `index.html` — landing page: top nav, hero with download buttons (GitHub Releases / 123 云盘), feature grid, footer. Shows the current release version in `.dl-note` — bump it together with `package.json` / `tauri.conf.json` on every release.
- `docs.html` — user documentation page.
- `recommend/index.html` — UP 推荐 / 广告页（`/recommend/`，`/recommend` 308 到目录）：顶部推广位，下方按分组展示 GitHub 工具、B 站视频与常用链接。**不要**再建根目录 `recommend.html` 或用 200 重写，否则会和 Pages 的 clean URL 规范化互相触发、重定向过多。
- `recommend.json` — `recommend/index.html` 与启动器「资源中心 › UP 推荐」共用的数据源（`https://pzm.sanyec.top/recommend.json`）。**手动更新**，改完重新上传站点即可（`_headers` 设了 60 秒缓存 + CORS）。启动器侧地址在 `src-tauri/src/recommend.rs`：debug / `tauri:dev` 用 `http://127.0.0.1:10002/recommend.json`（Vite 中间件直接映射本文件，改完刷新即可），release 构建用上面的公网地址。
  - `ads[]` 推广位：桌面端最多并排两张 16:9 卡片（每张最宽 373px，对应品牌规范 373×210），窄屏单列；封面图放 `docs/promo/release-page/ads/`，`image` 为默认/浅色模式图，`imageDark` 为深色模式专用图（缺省或加载失败自动回退到 `image`，两张都失败退回渐变文案卡）；推广要随主题换图就必须两张都配，例如 CoopRank 的 `cooprank-pz-promo-16x9-light-zh.png`（浅色主题自制版）与 `cooprank-pz-promo-16x9-zh.png`（附件原版深色图）。页面按 `html[data-theme]` 原地换图，无需刷新。`badge` 角标（如「广告 / 合作」）、可选 `tags[]` 标签（接在角标右侧同一行，最多 6 个）也会一并展示。可选 `configSelector`（`title/subtitle/region/confirm/note/options[]`，选项字段 `id/name/players/spec/note/badge/default`）：带它的广告点击卡片先弹出配置选择弹窗，确认后在新标签页打开 `url`，普通中键/修饰键点击仍直达链接。启动器侧 `UpRecommendAd` 目前只读 `image`/`badge`/`url`，会忽略 `imageDark`、`tags` 与 `configSelector`（即启动器内点击直接打开 `url`，不弹窗、不改客户端文件）。
- `pzm-logo.png` — site logo; `shots/` — launcher screenshots used by the hero.
- `developer.png` — the author avatar (叁葉), same file as the launcher's `public/avatars/developer.png`; keep both in sync when the avatar changes.
- Author support link: 爱发电 https://ifdian.net/a/sanyee (username 叁葉). Present in the top nav, as a `.support-strip` banner under the hero downloads, and in the footer — keep it prominent but out of the body content.
- The Steam API relay (`steam-relay(服务端请勿上传)/server.js`, deployed separately) links back to this site and mimics its aurora style; the relay is NOT part of the website.
- `?wall=true` query parameter (all site pages): embedded/chrome-less view — hides the top nav, TOC and footer, renders the content single-column. Used when the launcher displays site pages in its own webview. The flag is read in a head script before first paint (`<html data-wall="true">`) so nothing flashes.
- Deployment is manual (static files). Local preview: open `index.html` directly in a browser（`recommend/index.html` 读 JSON，纯 `file://` 打开会被浏览器拦截，改用任意静态服务器预览）。
- `policy.html` — privacy policy (隐私协议): effective date at the top, linked from the footers of index/docs. Update it together with the release notes when data behavior changes (update check, Steam relay, feedback upload, UP 推荐数据请求).
- 不要上传任何带有请勿上传字样的文件夹和文件

## Overlay DLL (pz_overlay) — rebuild after every source change

The loading overlay injected into the game is a separate crate: `overlay-dll/`
(produces `pz_overlay.dll`). **Its build product is only refreshed by an explicit
build — Rust/Tauri builds of `src-tauri` never rebuild it.** A stale copy is the
#1 cause of "改了 DLL 代码但行为没变"（2026-10-31 ~ 11-06 的排查浪费即此因：注入的一直是 11-01 的旧副本）。

Rules:

- After touching anything in `overlay-dll/src/**`, rebuild it:
  `npm run build:overlay`（= `cargo build --release --target x86_64-pc-windows-msvc --manifest-path overlay-dll/Cargo.toml`）。
  `npm run tauri:dev` / `npm run tauri:build` already run it as a prerequisite — do NOT bypass them
  by invoking `cargo build` / `tauri dev` directly.
- Build product (dev 注入取它，workspace 优先): `overlay-dll/target/x86_64-pc-windows-msvc/release/pz_overlay.dll`.
  `src-tauri/target/debug/` 里那份是 dev 启动时的资源复制，**只在 dev 启动时刷新一次**，不随重新编译更新。
- Verification: launcher.log 会话详情行（`覆盖层会话详情：… 渲染≈…`）——`渲染≈无采样` 通常意味着注入的是旧 DLL
  （新 DLL 每 500ms 回写渲染速率），但非充要：UI 线程 panic、渲染文件写失败或采样过期（>2 秒）时，
  新 DLL 也会显示无采样。DLL 自报版本看 `%TEMP%\overlay.log` 各会话块开头的
  `pz_overlay vX.Y.Z 已加载` 行（log 为 append 模式、跨会话不清空，需按 pid 检索）。
- 相应地：改完 DLL 源码后，"改动没生效"的排查第一步永远是确认注入的 DLL 时间戳 / 版本行，再谈代码。
