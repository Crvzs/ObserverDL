// ObserverDL Browser Bridge — hover video download overlay (shared, MV3-safe).
// Runs in every frame at document_idle. All UI lives inside a closed Shadow DOM
// so page styles neither break the pill nor leak into the host page.
(() => {
  "use strict";

  const OVERLAY_ATTRIBUTE = "data-observerdl-hover-overlay";
  if (
    !document.documentElement ||
    document.documentElement.hasAttribute(OVERLAY_ATTRIBUTE)
  ) {
    return;
  }
  document.documentElement.setAttribute(OVERLAY_ATTRIBUTE, "1");

  const MIN_VIDEO_WIDTH = 160;
  const MIN_VIDEO_HEIGHT = 90;
  const HIDE_DELAY_MS = 250;
  const FEEDBACK_RESET_MS = 2000;
  const ERROR_RESET_MS = 2800;
  const MEDIA_EXTENSIONS = [
    "mp4",
    "webm",
    "mkv",
    "mov",
    "m4v",
    "m3u8",
    "mp3",
    "m4a",
    "flac",
  ];
  const GENERIC_LEAVES = new Set([
    "video",
    "videos",
    "media",
    "index",
    "master",
    "playlist",
    "stream",
    "watch",
    "download",
    "file",
    "videoplayback",
    "output",
  ]);

  const hasBrowserNamespace =
    typeof browser !== "undefined" &&
    browser &&
    browser.runtime &&
    typeof browser.runtime.sendMessage === "function";
  const api = hasBrowserNamespace ? browser : chrome;

  // -------------------------------------------------------------------------
  // Runtime messaging
  // -------------------------------------------------------------------------

  async function sendRuntimeMessage(message) {
    if (hasBrowserNamespace) {
      return await api.runtime.sendMessage(message);
    }
    return await new Promise((resolve, reject) => {
      try {
        api.runtime.sendMessage(message, (response) => {
          const err = chrome.runtime.lastError;
          if (err) {
            reject(new Error(err.message || String(err)));
          } else {
            resolve(response);
          }
        });
      } catch (err) {
        reject(err);
      }
    });
  }

  // -------------------------------------------------------------------------
  // URL / media / filename helpers
  // -------------------------------------------------------------------------

  function isHttpUrl(raw) {
    if (typeof raw !== "string" || raw.length === 0) return false;
    try {
      const parsed = new URL(raw);
      return (
        (parsed.protocol === "http:" || parsed.protocol === "https:") &&
        !!parsed.hostname
      );
    } catch (_err) {
      return false;
    }
  }

  function pageHttpUrl() {
    return /^https?:$/.test(location.protocol) ? location.href : "";
  }

  function sanitizeFilename(raw) {
    if (typeof raw !== "string") return "";
    let name = raw
      .replace(/[\u0000-\u001f\u007f]/g, "")
      .replace(/[<>:"/\\|?*]+/g, " ")
      .replace(/\s+/g, " ")
      .trim()
      .replace(/[. ]+$/g, "");
    if (!name || name === "." || name === "..") return "";
    if (name.length > 140) name = name.slice(0, 140);
    return name.trim().replace(/[. ]+$/g, "");
  }

  function cleanTitle(raw) {
    return String(raw || "")
      .replace(/[\u0000-\u001f\u007f]/g, " ")
      .replace(/\s+/g, " ")
      .trim();
  }

  function extensionFromValue(raw) {
    if (typeof raw !== "string") return "";
    const lower = raw.split(/[?#]/)[0].toLowerCase();
    const match = lower.match(/\.([a-z0-9]{2,5})$/);
    return match ? match[1] : "";
  }

  function normalizeContentType(raw) {
    return String(raw || "")
      .split(";")[0]
      .trim()
      .toLowerCase();
  }

  function extensionFromMime(mimeType) {
    const ct = normalizeContentType(mimeType);
    switch (ct) {
      case "video/mp4":
        return "mp4";
      case "video/webm":
        return "webm";
      case "video/quicktime":
        return "mov";
      case "video/x-matroska":
        return "mkv";
      case "video/x-m4v":
        return "m4v";
      case "audio/mpeg":
      case "audio/mp3":
        return "mp3";
      case "audio/mp4":
      case "audio/x-m4a":
      case "audio/m4a":
        return "m4a";
      case "audio/flac":
      case "audio/x-flac":
        return "flac";
      case "application/vnd.apple.mpegurl":
      case "application/x-mpegurl":
        return "m3u8";
      default:
        return "";
    }
  }

  function mimeFromExtension(ext) {
    switch (String(ext || "").toLowerCase()) {
      case "mp4":
      case "m4v":
        return "video/mp4";
      case "webm":
        return "video/webm";
      case "mkv":
        return "video/x-matroska";
      case "mov":
        return "video/quicktime";
      case "m3u8":
        return "application/vnd.apple.mpegurl";
      case "mp3":
        return "audio/mpeg";
      case "m4a":
        return "audio/mp4";
      case "flac":
        return "audio/flac";
      default:
        return "";
    }
  }

  function hasMediaExtension(name) {
    return MEDIA_EXTENSIONS.includes(extensionFromValue(name));
  }

  function ensureExtension(name, ext) {
    if (!name) return "";
    const cleanExt = String(ext || "mp4")
      .replace(/^\./, "")
      .toLowerCase();
    const existing = extensionFromValue(name);
    if (existing && MEDIA_EXTENSIONS.includes(existing)) return name;
    return sanitizeFilename(`${name.replace(/[. ]+$/g, "")}.${cleanExt}`);
  }

  function metaContent(selectors) {
    for (const selector of selectors) {
      const el = document.querySelector(selector);
      if (!el) continue;
      const cleaned = cleanTitle(el.getAttribute("content") || el.textContent || "");
      if (cleaned) return cleaned;
    }
    return "";
  }

  function pageTitleText() {
    return (
      metaContent([
        'meta[property="og:title"]',
        'meta[name="og:title"]',
        'meta[property="twitter:title"]',
        'meta[name="twitter:title"]',
      ]) || cleanTitle(document.title || "")
    );
  }

  function buildSuggestedFilename(url, mimeType, pageTitle, videoLabel) {
    const ext = extensionFromValue(url) || extensionFromMime(mimeType) || "mp4";
    let leaf = "";
    try {
      const parsed = new URL(url);
      leaf = sanitizeFilename(decodeURIComponent(parsed.pathname.split("/").pop() || ""));
    } catch (_err) {
      leaf = "";
    }
    if (leaf && hasMediaExtension(leaf)) {
      const stem = leaf.replace(/\.[a-z0-9]{2,5}$/i, "").toLowerCase();
      if (stem && stem.length >= 3 && !GENERIC_LEAVES.has(stem)) {
        return ensureExtension(leaf, ext);
      }
    }
    const title =
      cleanTitle(videoLabel) ||
      cleanTitle(pageTitle) ||
      (leaf && !GENERIC_LEAVES.has(leaf.toLowerCase()) ? leaf : "") ||
      "observerdl-video";
    return ensureExtension(sanitizeFilename(title) || "observerdl-video", ext);
  }

  function formatBytes(bytes) {
    const value = Number(bytes);
    if (!Number.isFinite(value) || value <= 0) return "";
    if (value >= 1024 * 1024 * 1024) {
      return `${(value / (1024 * 1024 * 1024)).toFixed(2)} GB`;
    }
    if (value >= 1024 * 1024) {
      return `${(value / (1024 * 1024)).toFixed(1)} MB`;
    }
    if (value >= 1024) return `${Math.round(value / 1024)} KB`;
    return `${Math.round(value)} B`;
  }

  function qualityLabel(item) {
    const height = Number(item.height);
    if (Number.isFinite(height) && height > 0) return `${Math.round(height)}p`;
    const haystack = `${item.url || ""} ${item.filename || ""}`;
    let match = haystack.match(/(?:^|[^0-9])(\d{3,4})p(?:[^0-9a-z]|$)/i);
    if (match) return `${match[1]}p`;
    match = haystack.match(/(?:^|[^0-9])(\d{3,4})[xX](\d{3,4})(?:[^0-9]|$)/);
    if (match) return `${match[2]}p`;
    return "";
  }

  function formatLabel(item) {
    if (item.isStreamManifest) return "HLS";
    const ext = String(
      item.extension || extensionFromValue(item.url) || extensionFromMime(item.mimeType) || "",
    ).toUpperCase();
    if (ext === "M3U8") return "HLS";
    if (ext) return ext;
    const ct = normalizeContentType(item.mimeType);
    if (ct.startsWith("video/")) return ct.slice(6).toUpperCase();
    if (ct.startsWith("audio/")) return ct.slice(6).toUpperCase();
    return "MEDIA";
  }

  function formatItemLabel(item) {
    const parts = [];
    const quality = qualityLabel(item);
    if (quality) parts.push(quality);
    const format = formatLabel(item);
    if (format) parts.push(format);
    const size = formatBytes(item.sizeBytes);
    if (size) parts.push(size);
    return parts.length > 0 ? parts.join(" · ") : "Media file";
  }

  // -------------------------------------------------------------------------
  // Closed Shadow DOM UI
  // -------------------------------------------------------------------------

  const OVERLAY_CSS = `
:host { all: initial; }
*, *::before, *::after { box-sizing: border-box; }
.od-wrap {
  position: fixed;
  left: 0;
  top: 0;
  z-index: 2147483647;
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  font-family: "Archivo", "Segoe UI", system-ui, -apple-system, sans-serif;
  font-size: 12px;
  line-height: 1.2;
  color: #ECE8DE;
  opacity: 0;
  visibility: hidden;
  transform: translateY(-4px) scale(0.98);
  transition: opacity 120ms ease, transform 120ms ease, visibility 0s linear 120ms;
  pointer-events: none;
  -webkit-font-smoothing: antialiased;
  user-select: none;
}
.od-wrap.visible {
  opacity: 1;
  visibility: visible;
  transform: translateY(0) scale(1);
  transition: opacity 120ms ease, transform 120ms ease, visibility 0s linear 0s;
}
.od-row {
  display: flex;
  align-items: center;
  gap: 6px;
  pointer-events: auto;
}
.od-pill {
  display: flex;
  align-items: center;
  height: 34px;
  padding: 0;
  border-radius: 999px;
  background: #181817;
  border: 1px solid #3A3831;
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.42);
  overflow: hidden;
  transition: border-color 120ms ease, box-shadow 120ms ease;
}
.od-pill:hover {
  border-color: #E59A3C;
  box-shadow: 0 6px 20px rgba(0, 0, 0, 0.52), 0 0 0 1px rgba(229, 154, 60, 0.22);
}
.od-download {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  height: 100%;
  padding: 0 10px 0 7px;
  margin: 0;
  border: 0;
  background: transparent;
  color: #ECE8DE;
  font: inherit;
  font-size: 12.5px;
  font-weight: 600;
  letter-spacing: 0.01em;
  cursor: pointer;
  white-space: nowrap;
}
.od-download:hover:not(:disabled) { color: #E59A3C; }
.od-download:disabled { cursor: default; opacity: 0.85; }
.od-icon {
  width: 16px;
  height: 16px;
  display: block;
  flex: 0 0 auto;
  border-radius: 3px;
  image-rendering: auto;
}
.od-label { display: inline-block; min-width: 1em; }
.od-label.ok { color: #B7FF3C; }
.od-label.error { color: #D46A5E; }
.od-label.sending { color: #E59A3C; }
.od-caret {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 100%;
  padding: 0;
  margin: 0;
  border: 0;
  border-left: 1px solid #3A3831;
  background: transparent;
  color: #CFC8BC;
  font: inherit;
  font-size: 12px;
  line-height: 1;
  cursor: pointer;
}
.od-caret:hover:not(:disabled), .od-caret[aria-expanded="true"] { color: #E59A3C; }
.od-caret:disabled { cursor: default; opacity: 0.6; }
.od-close {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  padding: 0;
  margin: 0;
  border-radius: 50%;
  background: #181817;
  border: 1px solid #3A3831;
  color: #ECE8DE;
  font: inherit;
  font-size: 16px;
  line-height: 1;
  cursor: pointer;
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.42);
  transition: border-color 120ms ease, color 120ms ease;
}
.od-close:hover { border-color: #E59A3C; color: #E59A3C; }
.od-download:focus-visible, .od-caret:focus-visible, .od-close:focus-visible, .od-menu-item:focus-visible {
  outline: 2px solid #E59A3C;
  outline-offset: -2px;
}
.od-menu {
  position: absolute;
  top: calc(100% + 6px);
  right: 0;
  display: none;
  flex-direction: column;
  min-width: 204px;
  max-width: 340px;
  max-height: 260px;
  overflow-y: auto;
  padding: 4px;
  border-radius: 10px;
  background: #111110;
  border: 1px solid #3A3831;
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.55);
  pointer-events: auto;
}
.od-menu.open { display: flex; }
.od-menu-item {
  display: block;
  width: 100%;
  padding: 7px 10px;
  margin: 0;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: #ECE8DE;
  font: inherit;
  font-size: 11.5px;
  font-weight: 500;
  letter-spacing: 0.01em;
  text-align: left;
  cursor: pointer;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.od-menu-item:hover { background: rgba(229, 154, 60, 0.16); color: #E59A3C; }
.od-menu-fallback { color: #E59A3C; }
.od-menu-sep { height: 1px; margin: 4px 6px; background: #3A3831; }
.od-menu-empty { padding: 8px 10px; color: #8F897D; font-size: 11px; }
`;

const host = document.createElement("div");
host.id = "observerdl-hover-host";
for (const [prop, value] of [
  ["position", "fixed"],
  ["left", "0"],
  ["top", "0"],
  ["width", "0"],
  ["height", "0"],
  ["display", "block"],
  ["visibility", "visible"],
  ["opacity", "1"],
  ["transform", "none"],
  ["z-index", "2147483647"],
  ["pointer-events", "none"],
  ["overflow", "visible"],
  ["background", "transparent"],
  ["border", "0"],
  ["padding", "0"],
  ["margin", "0"],
]) {
  host.style.setProperty(prop, value, "important");
}
(document.documentElement || document.body).appendChild(host);
const shadow = host.attachShadow({ mode: "closed" });

function applyShadowStyles(root) {
  try {
    if (
      typeof CSSStyleSheet !== "undefined" &&
      typeof CSSStyleSheet.prototype.replaceSync === "function" &&
      "adoptedStyleSheets" in root
    ) {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(OVERLAY_CSS);
      root.adoptedStyleSheets = [sheet];
      return;
    }
  } catch (_err) {
    // Fall back to a <style> element below.
  }
  const style = document.createElement("style");
  style.textContent = OVERLAY_CSS;
  root.appendChild(style);
}
applyShadowStyles(shadow);

const wrap = document.createElement("div");
wrap.className = "od-wrap";
wrap.setAttribute("aria-hidden", "true");

const row = document.createElement("div");
row.className = "od-row";

const pill = document.createElement("div");
pill.className = "od-pill";

const downloadBtn = document.createElement("button");
downloadBtn.type = "button";
downloadBtn.className = "od-download";
downloadBtn.setAttribute("aria-label", "Download video with ObserverDL");

const icon = document.createElement("img");
icon.className = "od-icon";
icon.width = 16;
icon.height = 16;
icon.alt = "";
icon.draggable = false;
try {
  icon.src = api.runtime.getURL("icons/icon32.png");
} catch (_err) {
  // Should never happen for a live extension context.
}

const label = document.createElement("span");
label.className = "od-label";
label.setAttribute("aria-live", "polite");
label.textContent = "Download";

const caretBtn = document.createElement("button");
caretBtn.type = "button";
caretBtn.className = "od-caret";
caretBtn.setAttribute("aria-label", "Choose quality or source");
caretBtn.setAttribute("aria-haspopup", "menu");
caretBtn.setAttribute("aria-expanded", "false");
caretBtn.textContent = "▾";

const closeBtn = document.createElement("button");
closeBtn.type = "button";
closeBtn.className = "od-close";
closeBtn.setAttribute("aria-label", "Hide download button for this video");
closeBtn.textContent = "×";

const menu = document.createElement("div");
menu.className = "od-menu";
menu.setAttribute("role", "menu");
menu.setAttribute("aria-hidden", "true");

pill.appendChild(downloadBtn);
pill.appendChild(caretBtn);
downloadBtn.appendChild(icon);
downloadBtn.appendChild(label);
row.appendChild(pill);
row.appendChild(closeBtn);
wrap.appendChild(row);
wrap.appendChild(menu);
shadow.appendChild(wrap);

// -------------------------------------------------------------------------
// State
// -------------------------------------------------------------------------

let overlayEnabled = true;
let activeVideo = null;
let activeKey = "";
let overlayVisible = false;
let menuOpen = false;
let busy = false;
let currentItems = [];
let currentFilename = "";
let refreshToken = 0;
let hideTimer = 0;
let feedbackTimer = 0;
let pointerRaf = 0;
let repositionRaf = 0;
const dismissedKeys = new Set();
const lastPointer = { x: -1, y: -1, inside: false };

// -------------------------------------------------------------------------
// Video visibility + hit testing
// -------------------------------------------------------------------------

function isUsableVideo(video) {
  if (!(video instanceof HTMLVideoElement) || !video.isConnected) return false;
  const rect = video.getBoundingClientRect();
  if (rect.width < MIN_VIDEO_WIDTH || rect.height < MIN_VIDEO_HEIGHT) return false;
  if (
    rect.right <= 0 ||
    rect.bottom <= 0 ||
    rect.left >= (window.innerWidth || 0) ||
    rect.top >= (window.innerHeight || 0)
  ) {
    return false;
  }
  const style = getComputedStyle(video);
  if (
    style.display === "none" ||
    style.visibility === "hidden" ||
    style.visibility === "collapse" ||
    style.opacity === "0"
  ) {
    return false;
  }
  return true;
}

function hitTestVideo(x, y) {
  const videos = document.querySelectorAll("video");
  let best = null;
  let bestArea = Infinity;
  for (const video of videos) {
    if (!video.isConnected) continue;
    const rect = video.getBoundingClientRect();
    if (rect.width < MIN_VIDEO_WIDTH || rect.height < MIN_VIDEO_HEIGHT) continue;
    if (x < rect.left || x > rect.right || y < rect.top || y > rect.bottom) continue;
    const style = getComputedStyle(video);
    if (
      style.display === "none" ||
      style.visibility === "hidden" ||
      style.visibility === "collapse" ||
      style.opacity === "0"
    ) {
      continue;
    }
    const area = rect.width * rect.height;
    if (area < bestArea) {
      best = video;
      bestArea = area;
    }
  }
  return best;
}

function sourceKeyForVideo(video) {
  const src = video.currentSrc || video.src || "";
  return `${location.href}::${src}`;
}

// -------------------------------------------------------------------------
// DOM media inspection
// -------------------------------------------------------------------------

function collectDomCandidates(video) {
  if (!(video instanceof HTMLVideoElement)) return [];
  const pageUrl = pageHttpUrl();
  if (!pageUrl) return [];

  const width = Number(video.videoWidth) || 0;
  const height = Number(video.videoHeight) || 0;
  const rawSources = [];
  const addSource = (rawUrl, mimeHint) => {
    if (typeof rawUrl !== "string" || !rawUrl.trim()) return;
    let url = rawUrl.trim();
    try {
      if (!/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(url)) {
        url = new URL(url, location.href).href;
      }
    } catch (_err) {
      return;
    }
    if (!rawSources.some((entry) => entry.url === url)) {
      rawSources.push({ url, mimeHint: mimeHint || "" });
    }
  };

  addSource(video.currentSrc || "", "");
  addSource(video.src || "", "");
  for (const source of video.querySelectorAll("source")) {
    addSource(
      source.src || source.getAttribute("src") || "",
      source.getAttribute("type") || "",
    );
  }

  const pageTitle = pageTitleText();
  const videoLabel = cleanTitle(
    video.getAttribute("aria-label") || video.getAttribute("title") || "",
  );
  const domItems = [];
  for (const entry of rawSources) {
    if (!isHttpUrl(entry.url)) continue;
    const ext = extensionFromValue(entry.url);
    const isManifest = ext === "m3u8";
    const mimeType =
      normalizeContentType(entry.mimeHint) ||
      mimeFromExtension(ext) ||
      (isManifest ? "application/vnd.apple.mpegurl" : "video/mp4");
    domItems.push({
      url: entry.url,
      filename: buildSuggestedFilename(entry.url, mimeType, pageTitle, videoLabel),
      mimeType,
      width,
      height,
      sizeBytes: null,
      isStreamManifest: isManifest,
      isPageFallback: false,
      source: "page",
      detectedAt: Date.now(),
    });
  }

  if (domItems.length === 0) {
    // blob:, data:, or not-yet-exposed sources: route the page through the
    // Grabber (yt-dlp) fallback.
    domItems.push({
      url: pageUrl,
      filename: buildSuggestedFilename(pageUrl, "video/mp4", pageTitle, videoLabel),
      mimeType: "video/mp4",
      width,
      height,
      sizeBytes: null,
      isStreamManifest: false,
      isPageFallback: true,
      source: "page",
      detectedAt: Date.now(),
    });
  }
  return domItems.slice(0, 12);
}

// -------------------------------------------------------------------------
// Candidate refresh, menu rendering, download dispatch
// -------------------------------------------------------------------------

async function refreshCandidates() {
  const video = activeVideo;
  if (!video) return;
  const domItems = collectDomCandidates(video);
  const token = ++refreshToken;
  let items = domItems.slice();
  let enabled = overlayEnabled;
  try {
    const response = await sendRuntimeMessage({
      type: "get_tab_media",
      domItems,
    });
    if (token !== refreshToken) return;
    if (response && response.type === "tab_media") {
      if (Array.isArray(response.items)) items = response.items;
      if (typeof response.videoOverlayEnabled === "boolean") {
        enabled = response.videoOverlayEnabled;
      }
    }
  } catch (_err) {
    // Background unavailable (e.g., extension reloaded); keep local DOM items.
  }
  if (token !== refreshToken) return;
  overlayEnabled = enabled;
  if (!enabled) {
    hideOverlayNow();
    return;
  }
  currentItems = items;
  currentFilename = items.length > 0 ? items[0].filename || "" : "";
  renderMenu();
}

function pickBestItem(items, domUrls) {
  if (!Array.isArray(items) || items.length === 0) return null;
  const direct = items.filter((item) => !item.isPageFallback && !item.isStreamManifest);
  for (const url of domUrls) {
    const match = direct.find((item) => item.url === url);
    if (match) return match;
  }
  if (direct.length > 0) return direct[0];
  const domManifest = items.find(
    (item) => domUrls.includes(item.url) && !item.isPageFallback,
  );
  if (domManifest) return domManifest;
  return items[0];
}

function resetMenuState() {
  menuOpen = false;
  menu.classList.remove("open");
  menu.setAttribute("aria-hidden", "true");
  caretBtn.setAttribute("aria-expanded", "false");
}

function closeMenu() {
  if (!menuOpen) return;
  resetMenuState();
  positionOverlay();
}

function renderMenu() {
  menu.textContent = "";
  const visibleItems = (Array.isArray(currentItems) ? currentItems : []).filter(
    (item) => item && typeof item.url === "string" && !item.isPageFallback,
  );
  for (const item of visibleItems) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "od-menu-item";
    button.setAttribute("role", "menuitem");
    button.textContent = formatItemLabel(item);
    button.title = item.filename || item.url;
    button.addEventListener("click", (event) => {
      event.preventDefault();
      event.stopPropagation();
      closeMenu();
      (async () => {
        await dispatchItem(item);
      })();
    });
    menu.appendChild(button);
  }
  const pageUrl = pageHttpUrl();
  if (pageUrl) {
    if (visibleItems.length > 0) {
      const separator = document.createElement("div");
      separator.className = "od-menu-sep";
      menu.appendChild(separator);
    }
    const fallbackButton = document.createElement("button");
    fallbackButton.type = "button";
    fallbackButton.className = "od-menu-item od-menu-fallback";
    fallbackButton.setAttribute("role", "menuitem");
    fallbackButton.textContent = "Send page to Grabber (yt-dlp)";
    fallbackButton.addEventListener("click", (event) => {
      event.preventDefault();
      event.stopPropagation();
      closeMenu();
      (async () => {
        await dispatchItem({
          url: pageUrl,
          filename: currentFilename || "",
          mimeType: "video/mp4",
          isStreamManifest: false,
          isPageFallback: true,
        });
      })();
    });
    menu.appendChild(fallbackButton);
  }
  if (menu.children.length === 0) {
    const empty = document.createElement("div");
    empty.className = "od-menu-empty";
    empty.textContent = "No media detected yet";
    menu.appendChild(empty);
  }
  if (overlayVisible) positionOverlay();
}

function setFeedback(text, kind, resetMs) {
  if (feedbackTimer) {
    clearTimeout(feedbackTimer);
    feedbackTimer = 0;
  }
  label.textContent = text;
  label.className = kind ? `od-label ${kind}` : "od-label";
  if (kind !== "sending") {
    downloadBtn.disabled = false;
    caretBtn.disabled = false;
  }
  if (overlayVisible) positionOverlay();
  if (resetMs > 0) {
    feedbackTimer = window.setTimeout(() => {
      feedbackTimer = 0;
      if (busy) return;
      label.textContent = "Download";
      label.className = "od-label";
      label.removeAttribute("title");
      downloadBtn.disabled = false;
      caretBtn.disabled = false;
      if (overlayVisible) positionOverlay();
    }, resetMs);
  }
}

function resetFeedbackImmediate() {
  if (busy) return;
  if (feedbackTimer) {
    clearTimeout(feedbackTimer);
    feedbackTimer = 0;
  }
  label.textContent = "Download";
  label.className = "od-label";
  label.removeAttribute("title");
  downloadBtn.disabled = false;
  caretBtn.disabled = false;
}

async function dispatchItem(item) {
  if (busy || !item) return;
  busy = true;
  cancelHideTimer();
  downloadBtn.disabled = true;
  caretBtn.disabled = true;
  setFeedback("Sending…", "sending", 0);

  const pageUrl = pageHttpUrl();
  let result;
  try {
    result = await sendRuntimeMessage({
      type: "download_media_item",
      url: item.url,
      filename: item.filename || currentFilename || "",
      pageUrl,
      isStreamManifest: item.isStreamManifest === true,
      isPageFallback: item.isPageFallback === true,
    });
  } catch (_err) {
    result = { status: "unavailable" };
  }
  busy = false;

  const status = result && typeof result.status === "string" ? result.status : "error";
  if (status === "sent") {
    setFeedback("Sent ✓", "ok", FEEDBACK_RESET_MS);
  } else if (status === "browser") {
    setFeedback("Browser DL ✓", "ok", FEEDBACK_RESET_MS);
  } else if (status === "unavailable") {
    setFeedback("Start ObserverDL", "error", ERROR_RESET_MS);
  } else {
    setFeedback("Couldn’t send", "error", ERROR_RESET_MS);
    if (result && typeof result.message === "string" && result.message) {
      label.title = result.message;
    }
  }

  if (!isPointerOverOverlay() && !menuOpen) scheduleHide();
}

async function onDownloadClick() {
  if (busy || !activeVideo) return;
  closeMenu();
  await refreshCandidates();
  if (!overlayEnabled) return;
  const domUrls = collectDomCandidates(activeVideo).map((item) => item.url);
  const best = pickBestItem(currentItems, domUrls);
  if (!best) {
    setFeedback("No media found", "error", ERROR_RESET_MS);
    return;
  }
  await dispatchItem(best);
}

function toggleMenu() {
  if (!activeVideo || busy) return;
  if (menuOpen) {
    resetMenuState();
    positionOverlay();
    if (!isPointerOverOverlay()) scheduleHide();
    return;
  }
  menuOpen = true;
  menu.classList.add("open");
  menu.setAttribute("aria-hidden", "false");
  caretBtn.setAttribute("aria-expanded", "true");
  cancelHideTimer();
  positionOverlay();
  (async () => {
    await refreshCandidates();
  })();
}

// -------------------------------------------------------------------------
// Positioning and visibility
// -------------------------------------------------------------------------

function positionOverlay() {
  if (!overlayVisible) return;
  if (!activeVideo || !isUsableVideo(activeVideo)) {
    hideOverlayNow();
    return;
  }
  const rect = activeVideo.getBoundingClientRect();
  const wrapRect = wrap.getBoundingClientRect();
  const rowWidth = wrapRect.width || 150;
  const rowHeight = wrapRect.height || 34;
  let menuWidth = 0;
  let menuHeight = 0;
  if (menuOpen) {
    const menuRect = menu.getBoundingClientRect();
    menuWidth = menuRect.width || 0;
    menuHeight = menuRect.height || 0;
  }
  const totalHeight = rowHeight + (menuOpen && menuHeight > 0 ? 6 + menuHeight : 0);
  const extentLeft = Math.max(rowWidth, menuWidth);
  const margin = 8;
  const edgeInset = 12;
  const viewportW = window.innerWidth || document.documentElement.clientWidth || 0;
  const viewportH = window.innerHeight || document.documentElement.clientHeight || 0;

  let left = rect.right - rowWidth - edgeInset;
  const minLeft = margin + extentLeft - rowWidth;
  const maxLeft = viewportW - margin - rowWidth;
  if (left < minLeft) left = rect.left + edgeInset;
  if (left < minLeft) left = minLeft;
  if (left > maxLeft) left = maxLeft;
  if (maxLeft < minLeft) left = margin;

  let top = rect.top + edgeInset;
  if (top + totalHeight > viewportH - margin) {
    top = rect.bottom - totalHeight - edgeInset;
  }
  if (top + totalHeight > viewportH - margin) {
    top = viewportH - totalHeight - margin;
  }
  if (top < margin) top = margin;
  if (viewportH > 0 && top + totalHeight > viewportH - margin) {
    top = Math.max(margin, viewportH - totalHeight - margin);
  }

  wrap.style.left = `${Math.round(left)}px`;
  wrap.style.top = `${Math.round(top)}px`;
}

function cancelHideTimer() {
  if (hideTimer) {
    clearTimeout(hideTimer);
    hideTimer = 0;
  }
}

function hideOverlayNow() {
  cancelHideTimer();
  resetMenuState();
  overlayVisible = false;
  wrap.classList.remove("visible");
  wrap.setAttribute("aria-hidden", "true");
}

function showOverlay() {
  if (!overlayEnabled) return;
  cancelHideTimer();
  if (!overlayVisible) {
    overlayVisible = true;
    wrap.classList.add("visible");
    wrap.setAttribute("aria-hidden", "false");
  }
  positionOverlay();
}

function scheduleHide() {
  if (hideTimer || menuOpen || busy) return;
  hideTimer = window.setTimeout(() => {
    hideTimer = 0;
    if (menuOpen || busy || isPointerOverOverlay()) return;
    if (activeVideo && lastPointer.inside) {
      const rect = activeVideo.getBoundingClientRect();
      if (
        lastPointer.x >= rect.left &&
        lastPointer.x <= rect.right &&
        lastPointer.y >= rect.top &&
        lastPointer.y <= rect.bottom
      ) {
        return;
      }
    }
    hideOverlayNow();
  }, HIDE_DELAY_MS);
}

function activateVideo(video, key) {
  activeVideo = video;
  activeKey = key;
  resetMenuState();
  resetFeedbackImmediate();
  currentItems = [];
  currentFilename = "";
  refreshToken++;
  showOverlay();
  (async () => {
    await refreshCandidates();
  })();
}

// -------------------------------------------------------------------------
// Pointer / scroll / resize wiring (rAF-throttled)
// -------------------------------------------------------------------------

function processPointer() {
  if (!lastPointer.inside) return;
  if (!overlayEnabled) {
    hideOverlayNow();
    return;
  }
  const video = hitTestVideo(lastPointer.x, lastPointer.y);
  if (video) {
    const key = sourceKeyForVideo(video);
    if (dismissedKeys.has(key)) {
      if (activeVideo === video && overlayVisible) hideOverlayNow();
      return;
    }
    if (video !== activeVideo || key !== activeKey) {
      activateVideo(video, key);
    } else {
      cancelHideTimer();
      if (!overlayVisible) {
        showOverlay();
        (async () => {
          await refreshCandidates();
        })();
      }
    }
    return;
  }
  if (!isPointerOverOverlay() && !menuOpen && !busy) scheduleHide();
}

function schedulePointerProcess() {
  if (pointerRaf) return;
  pointerRaf = requestAnimationFrame(() => {
    pointerRaf = 0;
    processPointer();
  });
}

function scheduleReposition() {
  if (repositionRaf) return;
  repositionRaf = requestAnimationFrame(() => {
    repositionRaf = 0;
    if (overlayVisible) {
      if (activeVideo && isUsableVideo(activeVideo)) positionOverlay();
      else hideOverlayNow();
    }
    if (lastPointer.inside) processPointer();
  });
}

document.addEventListener(
  "pointermove",
  (event) => {
    lastPointer.x = event.clientX;
    lastPointer.y = event.clientY;
    lastPointer.inside = true;
    schedulePointerProcess();
  },
  { passive: true, capture: true },
);

function isPointInsideOverlay(x, y) {
  for (const element of [row, menu]) {
    const rect = element.getBoundingClientRect();
    if (
      rect.width > 0 &&
      rect.height > 0 &&
      x >= rect.left &&
      x <= rect.right &&
      y >= rect.top &&
      y <= rect.bottom
    ) {
      return true;
    }
  }
  return false;
}

function isPointerOverOverlay() {
  if (!overlayVisible) return false;
  if (wrap.matches(":hover")) return true;
  return lastPointer.inside && isPointInsideOverlay(lastPointer.x, lastPointer.y);
}

document.addEventListener(
  "pointerdown",
  (event) => {
    if (!overlayVisible) return;
    const path = typeof event.composedPath === "function" ? event.composedPath() : [];
    if (path.includes(host) || isPointInsideOverlay(event.clientX, event.clientY)) return;
    if (menuOpen) {
      resetMenuState();
      positionOverlay();
    }
  },
  { capture: true, passive: true },
);

function onPointerLeftDocument(event) {
  if (event && event.pointerType && event.pointerType !== "mouse") return;
  if (event && event.relatedTarget) return;
  lastPointer.inside = false;
  if (!menuOpen && !busy) scheduleHide();
}
document.addEventListener("pointerleave", onPointerLeftDocument, { passive: true });
document.documentElement.addEventListener("pointerleave", onPointerLeftDocument, {
  passive: true,
});

window.addEventListener(
  "blur",
  () => {
    lastPointer.inside = false;
    if (!menuOpen && !busy) scheduleHide();
  },
  { passive: true },
);

document.addEventListener(
  "keydown",
  (event) => {
    if (event.key !== "Escape") return;
    if (menuOpen) {
      resetMenuState();
      positionOverlay();
    } else if (overlayVisible) {
      hideOverlayNow();
    }
  },
  { capture: true },
);

window.addEventListener("scroll", scheduleReposition, {
  capture: true,
  passive: true,
});
window.addEventListener("resize", scheduleReposition, { passive: true });

function onOverlayPointerEnter() {
  cancelHideTimer();
}
function onOverlayPointerLeave() {
  if (!menuOpen && !busy) scheduleHide();
}
wrap.addEventListener("pointerenter", onOverlayPointerEnter);
wrap.addEventListener("pointerleave", onOverlayPointerLeave);
row.addEventListener("pointerenter", onOverlayPointerEnter);
row.addEventListener("pointerleave", onOverlayPointerLeave);
menu.addEventListener("pointerenter", onOverlayPointerEnter);
menu.addEventListener("pointerleave", onOverlayPointerLeave);

downloadBtn.addEventListener("click", (event) => {
  event.preventDefault();
  event.stopPropagation();
  (async () => {
    await onDownloadClick();
  })();
});
caretBtn.addEventListener("click", (event) => {
  event.preventDefault();
  event.stopPropagation();
  toggleMenu();
});
closeBtn.addEventListener("click", (event) => {
  event.preventDefault();
  event.stopPropagation();
  if (activeKey) {
    dismissedKeys.add(activeKey);
    if (dismissedKeys.size > 100) {
      const first = dismissedKeys.values().next().value;
      if (first !== undefined) dismissedKeys.delete(first);
    }
  }
  hideOverlayNow();
});

// -------------------------------------------------------------------------
// Settings sync
// -------------------------------------------------------------------------

try {
  if (api.storage && api.storage.onChanged) {
    api.storage.onChanged.addListener((changes, areaName) => {
      if (areaName !== "local" || !changes || !changes.videoOverlayEnabled) return;
      overlayEnabled = changes.videoOverlayEnabled.newValue !== false;
      if (!overlayEnabled) {
        hideOverlayNow();
      } else if (lastPointer.inside) {
        schedulePointerProcess();
      }
    });
  }
} catch (_err) {
  // storage.onChanged unavailable; the per-hover get_tab_media response still carries the setting.
}

(async () => {
  try {
    const response = await sendRuntimeMessage({ type: "get_tab_media", domItems: [] });
    if (
      response &&
      response.type === "tab_media" &&
      typeof response.videoOverlayEnabled === "boolean"
    ) {
      overlayEnabled = response.videoOverlayEnabled;
    }
  } catch (_err) {
    // Keep overlay enabled by default when the background is restarting.
  }
})();
})();
