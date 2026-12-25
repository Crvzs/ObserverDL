// ObserverDL Browser Bridge — shared MV3 background script (Chromium + Firefox).
// Ephemeral session cookies are read per-URL at catch time and kept strictly in
// memory for the single native-messaging request; they are never written to
// extension storage, console logs, or disk.
"use strict";

const NATIVE_HOST = "xyz.crvzs.observerdl";
const CONTEXT_MENU_ID = "observerdl-send-to-grabber";
const DEFAULT_BYPASS_TTL_SECS = 60;
const POST_TRACK_TTL_MS = 15_000;
const MAX_CATCH_AGE_MS = 30_000;
const MAX_URLS_PER_SELECTION = 256;
const URL_PATTERN = /https?:\/\/[^\s<>"']+/gi;

// Passive media sniffer limits.
const MAX_MEDIA_CANDIDATES_PER_TAB = 20;
const MAX_DOM_CANDIDATES = 20;
const MIN_MEDIA_BYTES = 100 * 1024;
const MEDIA_RESPONSE_TYPES = ["media", "xmlhttprequest", "other"];
const MEDIA_EXTENSIONS = ["mp4", "webm", "mkv", "mov", "m4v", "m3u8", "mp3", "m4a", "flac"];
const VIDEO_DIRECT_EXTENSIONS = new Set(["mp4", "webm", "mov", "m4v", "mkv"]);
const AUDIO_DIRECT_EXTENSIONS = new Set(["mp3", "m4a", "flac"]);
const MEDIA_KEY_PREFIX = "observerdl.media.";
const BYPASS_KEY = "observerdl.bypass";
const RECENT_POST_KEY = "observerdl.recentPost";

const hasBrowserNamespace =
  typeof browser !== "undefined" &&
  browser &&
  browser.runtime &&
  typeof browser.runtime.sendNativeMessage === "function";
const api = hasBrowserNamespace ? browser : chrome;

// ---------------------------------------------------------------------------
// Ephemeral session state (chrome.storage.session with in-memory fallback)
// ---------------------------------------------------------------------------
// Service workers can be suspended at any time, so short-lived bridge state
// (one-time bypass tokens, recent POST markers, sniffed media candidates) lives
// in browser session storage. If storage.session is unavailable (older Firefox),
// a memory-only Map fallback is used.

const memorySession = new Map();
let sessionStorageBroken = false;
let sessionLocked = false;
const sessionWaiters = [];

const canUseSessionStorage = !!(
  api.storage &&
  api.storage.session &&
  typeof api.storage.session.get === "function" &&
  typeof api.storage.session.set === "function"
);

async function withSessionLock(task) {
  while (sessionLocked) {
    await new Promise((resolve) => sessionWaiters.push(resolve));
  }
  sessionLocked = true;
  try {
    return await task();
  } finally {
    sessionLocked = false;
    const next = sessionWaiters.shift();
    if (next) next();
  }
}

async function sessionRead(key) {
  if (canUseSessionStorage && !sessionStorageBroken) {
    try {
      const result = await callApi(api.storage.session, "get", key);
      if (result && Object.prototype.hasOwnProperty.call(result, key)) {
        return result[key];
      }
      return undefined;
    } catch (_err) {
      sessionStorageBroken = true;
    }
  }
  return memorySession.get(key);
}

async function sessionWrite(key, value) {
  memorySession.set(key, value);
  if (canUseSessionStorage && !sessionStorageBroken) {
    try {
      await callApi(api.storage.session, "set", { [key]: value });
    } catch (_err) {
      sessionStorageBroken = true;
    }
  }
}

async function sessionDelete(key) {
  memorySession.delete(key);
  if (canUseSessionStorage && !sessionStorageBroken) {
    try {
      await callApi(api.storage.session, "remove", key);
    } catch (_err) {
      sessionStorageBroken = true;
    }
  }
}

function callApi(target, method, ...args) {
  const fn = target[method].bind(target);
  if (hasBrowserNamespace) {
    return fn(...args);
  }
  return new Promise((resolve, reject) => {
    fn(...args, (result) => {
      const err = chrome.runtime.lastError;
      if (err) {
        reject(new Error(err.message || String(err)));
      } else {
        resolve(result);
      }
    });
  });
}

function sendNative(message) {
  if (hasBrowserNamespace) {
    return api.runtime.sendNativeMessage(NATIVE_HOST, message);
  }
  return new Promise((resolve, reject) => {
    chrome.runtime.sendNativeMessage(NATIVE_HOST, message, (response) => {
      const err = chrome.runtime.lastError;
      if (err) {
        reject(new Error(err.message || String(err)));
      } else {
        resolve(response);
      }
    });
  });
}

// ---------------------------------------------------------------------------
// URL / filename / media helpers
// ---------------------------------------------------------------------------

function isHttpUrl(raw) {
  if (typeof raw !== "string" || raw.length === 0) return false;
  try {
    const parsed = new URL(raw);
    return (parsed.protocol === "http:" || parsed.protocol === "https:") && !!parsed.hostname;
  } catch (_err) {
    return false;
  }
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
  if (name.length > 160) {
    const dot = name.lastIndexOf(".");
    if (dot > 0 && name.length - dot <= 12) {
      name = name.slice(0, 160 - (name.length - dot)) + name.slice(dot);
    } else {
      name = name.slice(0, 160);
    }
  }
  return name.trim().replace(/[. ]+$/g, "");
}

function suggestedFilename(raw) {
  if (typeof raw !== "string") return "";
  const leaf = raw.split(/[\\/]/).pop() || "";
  return sanitizeFilename(leaf);
}

function extensionFromValue(raw) {
  if (typeof raw !== "string") return "";
  const lower = raw.split(/[?#]/)[0].toLowerCase();
  const match = lower.match(/\.([a-z0-9]{2,5})$/);
  return match ? match[1] : "";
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
  switch ((ext || "").toLowerCase()) {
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

function normalizeContentType(raw) {
  return (typeof raw === "string" ? raw : "").split(";")[0].trim().toLowerCase();
}

function filenameFromUrl(rawUrl, mimeType) {
  if (!isHttpUrl(rawUrl)) return "";
  try {
    const parsed = new URL(rawUrl);
    const leaf = decodeURIComponent(parsed.pathname.split("/").pop() || "");
    const cleaned = sanitizeFilename(leaf);
    if (!cleaned) return "";
    if (extensionFromValue(cleaned)) return cleaned;
    const ext = extensionFromMime(mimeType) || "mp4";
    return sanitizeFilename(`${cleaned}.${ext}`);
  } catch (_err) {
    return "";
  }
}

function isManifestResponse(url, contentType) {
  const ct = normalizeContentType(contentType);
  return (
    ct === "application/vnd.apple.mpegurl" ||
    ct === "application/x-mpegurl" ||
    extensionFromValue(url) === "m3u8"
  );
}

function isSegmentResponse(url, contentType) {
  const ext = extensionFromValue(url);
  if (ext === "ts" || ext === "m4s" || ext === "cmfv" || ext === "cmfa" || ext === "m4f") {
    return true;
  }
  const ct = normalizeContentType(contentType);
  if (ct === "video/mp2t" || ct === "video/iso.segment") return true;
  try {
    const parsed = new URL(url);
    const host = parsed.hostname.toLowerCase();
    // YouTube serves split video-only and audio-only DASH chunks on googlevideo.com;
    // ignore those so YouTube pages route cleanly through Grabber (yt-dlp + ffmpeg).
    if (
      (host === "googlevideo.com" || host.endsWith(".googlevideo.com")) &&
      parsed.pathname.includes("/videoplayback")
    ) {
      return true;
    }
    if (
      parsed.searchParams.has("sq") ||
      (parsed.searchParams.has("bytestart") && parsed.searchParams.has("byteend"))
    ) {
      return true;
    }
  } catch (_err) {
    // ignore malformed URLs
  }
  return false;
}

function parseContentRangeTotal(header) {
  if (typeof header !== "string" || !header) return null;
  const match = header.match(/bytes\s+\d+\s*-\s*\d+\s*\/\s*(\d+)/i);
  if (!match) return null;
  const total = Number(match[1]);
  return Number.isFinite(total) && total >= 0 ? total : null;
}

function stripUrlHash(raw) {
  if (typeof raw !== "string") return "";
  const idx = raw.indexOf("#");
  return idx >= 0 ? raw.slice(0, idx) : raw;
}

function isMediaContentType(contentType) {
  const ct = normalizeContentType(contentType);
  return (
    ct.startsWith("video/") ||
    ct.startsWith("audio/") ||
    ct === "application/vnd.apple.mpegurl" ||
    ct === "application/x-mpegurl"
  );
}

function hasMediaExtension(url) {
  return MEDIA_EXTENSIONS.includes(extensionFromValue(url));
}

function headerValue(headers, name) {
  if (!Array.isArray(headers)) return "";
  const target = name.toLowerCase();
  for (const header of headers) {
    if (!header || typeof header.name !== "string") continue;
    if (header.name.toLowerCase() === target && typeof header.value === "string") {
      return header.value;
    }
  }
  return "";
}

function mediaPriority(item) {
  if (item.isPageFallback) return 3;
  const ext =
    (typeof item.extension === "string" && item.extension) ||
    extensionFromValue(item.url) ||
    extensionFromMime(item.mimeType);
  if (item.isStreamManifest || ext === "m3u8") return 2;
  if (VIDEO_DIRECT_EXTENSIONS.has(ext)) return 0;
  const ct = normalizeContentType(item.mimeType);
  if (ct.startsWith("video/")) return 0;
  if (AUDIO_DIRECT_EXTENSIONS.has(ext) || ct.startsWith("audio/")) return 1;
  return 1;
}

function compareMediaItems(left, right) {
  const priorityDiff = mediaPriority(left) - mediaPriority(right);
  if (priorityDiff !== 0) return priorityDiff;
  const leftSize = Number.isFinite(left.sizeBytes) && left.sizeBytes >= 0 ? left.sizeBytes : -1;
  const rightSize = Number.isFinite(right.sizeBytes) && right.sizeBytes >= 0 ? right.sizeBytes : -1;
  if (leftSize !== rightSize) return rightSize - leftSize;
  return (right.detectedAt || 0) - (left.detectedAt || 0);
}

// ---------------------------------------------------------------------------
// Passive media sniffer (read-only webRequest.onResponseStarted)
// ---------------------------------------------------------------------------

function mediaStorageKey(tabId) {
  return `${MEDIA_KEY_PREFIX}${tabId}`;
}

function normalizeStoredItem(raw) {
  if (!raw || typeof raw !== "object" || !isHttpUrl(raw.url)) return null;
  const url = raw.url;
  const mimeType = typeof raw.mimeType === "string" ? raw.mimeType : "";
  const ext =
    typeof raw.extension === "string" && raw.extension
      ? raw.extension.toLowerCase()
      : extensionFromValue(url) || extensionFromMime(mimeType);
  const size = Number(raw.sizeBytes);
  const width = Number(raw.width);
  const height = Number(raw.height);
  return {
    url,
    filename: sanitizeFilename(raw.filename) || filenameFromUrl(url, mimeType),
    mimeType: mimeType || mimeFromExtension(ext),
    extension: ext,
    sizeBytes: Number.isFinite(size) && size >= 0 ? size : null,
    isStreamManifest: raw.isStreamManifest === true || isManifestResponse(url, mimeType),
    isPageFallback: raw.isPageFallback === true,
    source: raw.source === "network" ? "network" : "page",
    width: Number.isFinite(width) && width > 0 ? Math.round(width) : 0,
    height: Number.isFinite(height) && height > 0 ? Math.round(height) : 0,
    detectedAt: Number.isFinite(Number(raw.detectedAt)) ? Number(raw.detectedAt) : 0,
  };
}

function normalizeDomItem(raw) {
  if (!raw || typeof raw !== "object" || !isHttpUrl(raw.url)) return null;
  const url = raw.url;
  const mimeRaw = typeof raw.mimeType === "string" ? raw.mimeType.trim().slice(0, 120) : "";
  const contentType = normalizeContentType(mimeRaw);
  const ext = extensionFromMime(contentType) || extensionFromValue(url);
  const width = Number(raw.width);
  const height = Number(raw.height);
  return {
    url,
    filename: sanitizeFilename(raw.filename) || filenameFromUrl(url, mimeRaw),
    mimeType: contentType || mimeFromExtension(ext),
    extension: ext,
    sizeBytes: null,
    isStreamManifest:
      raw.isStreamManifest === true || isManifestResponse(url, contentType),
    isPageFallback: raw.isPageFallback === true,
    source: "page",
    width: Number.isFinite(width) && width > 0 ? Math.round(width) : 0,
    height: Number.isFinite(height) && height > 0 ? Math.round(height) : 0,
    detectedAt: Number.isFinite(Number(raw.detectedAt)) ? Number(raw.detectedAt) : Date.now(),
  };
}

function mergeMediaLists(storedItems, domItems) {
  const byUrl = new Map();
  for (const raw of storedItems) {
    const item = normalizeStoredItem(raw);
    if (item) byUrl.set(item.url, item);
  }
  for (const raw of domItems) {
    const item = normalizeDomItem(raw);
    if (!item) continue;
    const existing = byUrl.get(item.url);
    if (!existing) {
      byUrl.set(item.url, item);
      continue;
    }
    byUrl.set(item.url, {
      ...existing,
      ...item,
      mimeType: existing.mimeType || item.mimeType,
      extension: existing.extension || item.extension,
      sizeBytes:
        existing.sizeBytes !== null && existing.sizeBytes !== undefined
          ? existing.sizeBytes
          : item.sizeBytes,
      isStreamManifest: existing.isStreamManifest || item.isStreamManifest,
      width: item.width || existing.width || 0,
      height: item.height || existing.height || 0,
      filename: item.filename || existing.filename || "",
      source: existing.source,
      detectedAt: Math.max(existing.detectedAt || 0, item.detectedAt || 0),
    });
  }
  return [...byUrl.values()].sort(compareMediaItems);
}

async function readTabMedia(tabId) {
  const stored = await sessionRead(mediaStorageKey(tabId));
  if (!Array.isArray(stored)) return [];
  return stored.filter((item) => item && typeof item.url === "string");
}

async function addMediaCandidate(tabId, candidate) {
  await withSessionLock(async () => {
    const key = mediaStorageKey(tabId);
    const existing = await sessionRead(key);
    const items = Array.isArray(existing)
      ? existing.filter(
          (item) => item && typeof item.url === "string" && item.url !== candidate.url,
        )
      : [];
    items.push(candidate);
    items.sort(compareMediaItems);
    await sessionWrite(key, items.slice(0, MAX_MEDIA_CANDIDATES_PER_TAB));
  });
}

async function clearTabMedia(tabId) {
  if (typeof tabId !== "number" || tabId < 0) return;
  await withSessionLock(async () => {
    await sessionDelete(mediaStorageKey(tabId));
  });
}

async function handleMediaResponse(details) {
  if (!details || typeof details.url !== "string") return;
  const tabId = details.tabId;
  if (typeof tabId !== "number" || tabId < 0) return;
  const url = details.url;
  if (!isHttpUrl(url)) return;
  if (
    typeof details.statusCode === "number" &&
    (details.statusCode < 200 || details.statusCode >= 300)
  ) {
    return;
  }

  const contentType = normalizeContentType(
    headerValue(details.responseHeaders, "content-type"),
  );
  if (isSegmentResponse(url, contentType)) return;
  const isManifest = isManifestResponse(url, contentType);
  if (!isManifest && !isMediaContentType(contentType) && !hasMediaExtension(url)) return;

  // HTML5 <video> elements typically probe with HTTP 206 Range requests whose
  // Content-Length is only the chunk (e.g. 64 KB). Prefer the total size from
  // Content-Range so real videos are never dropped and show accurate sizes.
  const rangeTotal = parseContentRangeTotal(
    headerValue(details.responseHeaders, "content-range"),
  );
  const lengthRaw = headerValue(details.responseHeaders, "content-length");
  let sizeBytes = rangeTotal;
  if (sizeBytes === null && lengthRaw) {
    const parsed = Number(lengthRaw.trim());
    if (Number.isFinite(parsed) && parsed >= 0) sizeBytes = parsed;
  }
  if (!isManifest && sizeBytes !== null && sizeBytes < MIN_MEDIA_BYTES) return;

  const ext = extensionFromValue(url) || extensionFromMime(contentType);
  const candidate = {
    url,
    filename: filenameFromUrl(url, contentType),
    mimeType: contentType || mimeFromExtension(ext),
    extension: ext,
    sizeBytes,
    isStreamManifest: isManifest,
    isPageFallback: false,
    source: "network",
    width: 0,
    height: 0,
    detectedAt: Date.now(),
  };
  await addMediaCandidate(tabId, candidate);
}

// ---------------------------------------------------------------------------
// Short-lived expiry maps (bypass tokens + POST tracker)
// ---------------------------------------------------------------------------

async function readExpiryMap(key) {
  const raw = await sessionRead(key);
  const now = Date.now();
  const map = {};
  let changed = false;
  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    for (const [entryKey, value] of Object.entries(raw)) {
      const expiry = Number(value);
      if (Number.isFinite(expiry) && expiry > now) {
        map[entryKey] = expiry;
      } else {
        changed = true;
      }
    }
  } else if (raw !== undefined) {
    changed = true;
  }
  return { map, changed };
}

async function rememberBypass(url, ttlMs) {
  if (!isHttpUrl(url)) return;
  await withSessionLock(async () => {
    const { map } = await readExpiryMap(BYPASS_KEY);
    map[url] = Date.now() + ttlMs;
    await sessionWrite(BYPASS_KEY, map);
  });
}

async function takeBypass(url) {
  if (!isHttpUrl(url)) return false;
  return withSessionLock(async () => {
    const { map, changed } = await readExpiryMap(BYPASS_KEY);
    if (!Object.prototype.hasOwnProperty.call(map, url)) {
      if (changed) await sessionWrite(BYPASS_KEY, map);
      return false;
    }
    delete map[url];
    await sessionWrite(BYPASS_KEY, map);
    return true;
  });
}

async function forgetBypass(url) {
  await withSessionLock(async () => {
    const { map, changed } = await readExpiryMap(BYPASS_KEY);
    if (Object.prototype.hasOwnProperty.call(map, url)) {
      delete map[url];
      await sessionWrite(BYPASS_KEY, map);
    } else if (changed) {
      await sessionWrite(BYPASS_KEY, map);
    }
  });
}

async function recordRecentPost(url) {
  if (!isHttpUrl(url)) return;
  await withSessionLock(async () => {
    const { map } = await readExpiryMap(RECENT_POST_KEY);
    map[url] = Date.now() + POST_TRACK_TTL_MS;
    const entries = Object.entries(map);
    if (entries.length > 128) {
      entries.sort((left, right) => left[1] - right[1]);
      const trimmed = {};
      for (const [key, value] of entries.slice(entries.length - 128)) {
        trimmed[key] = value;
      }
      await sessionWrite(RECENT_POST_KEY, trimmed);
    } else {
      await sessionWrite(RECENT_POST_KEY, map);
    }
  });
}

async function isRecentPost(url) {
  if (!isHttpUrl(url)) return false;
  return withSessionLock(async () => {
    const { map, changed } = await readExpiryMap(RECENT_POST_KEY);
    if (!Object.prototype.hasOwnProperty.call(map, url)) {
      if (changed) await sessionWrite(RECENT_POST_KEY, map);
      return false;
    }
    delete map[url];
    await sessionWrite(RECENT_POST_KEY, map);
    return true;
  });
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

async function isCatchEnabled() {
  try {
    const result = await callApi(api.storage.local, "get", { catchEnabled: true });
    return !result || result.catchEnabled !== false;
  } catch (_err) {
    return true;
  }
}

async function isOverlayEnabled() {
  try {
    const result = await callApi(api.storage.local, "get", { videoOverlayEnabled: true });
    return !result || result.videoOverlayEnabled !== false;
  } catch (_err) {
    return true;
  }
}

// ---------------------------------------------------------------------------
// Browser download catching
// ---------------------------------------------------------------------------

function isFreshActiveDownload(item, nowMs = Date.now()) {
  if (!item || typeof item !== "object") return false;
  if (item.state !== "in_progress") return false;
  if (item.endTime) return false;
  if (item.paused === true) return false;
  if (typeof item.startTime !== "string" || item.startTime.length === 0) return false;
  const startMs = Date.parse(item.startTime);
  if (!Number.isFinite(startMs)) return false;
  if (nowMs - startMs > MAX_CATCH_AGE_MS) return false;
  return true;
}

const pendingCatchHolds = new Map();
const FILENAME_HOLD_TIMEOUT_MS = 5_000;

function beginCatchHold(itemId) {
  if (typeof itemId !== "number") return;
  if (!pendingCatchHolds.has(itemId)) {
    pendingCatchHolds.set(itemId, { suggest: null, timer: null, resolved: false });
  }
}

function releaseCatchHold(itemId, invokeSuggest) {
  const entry = pendingCatchHolds.get(itemId);
  if (!entry) return;
  entry.resolved = true;
  if (entry.timer !== null) {
    clearTimeout(entry.timer);
    entry.timer = null;
  }
  const suggest = entry.suggest;
  entry.suggest = null;
  pendingCatchHolds.delete(itemId);
  if (invokeSuggest && typeof suggest === "function") {
    try {
      suggest();
    } catch (_err) {
      // ignore if download was already cancelled or finalized
    }
  }
}

async function resumeBrowserDownload(itemId) {
  releaseCatchHold(itemId, true);
  try {
    await callApi(api.downloads, "resume", itemId);
    return true;
  } catch (_err) {
    return false;
  }
}

async function cancelAndCleanupBrowserDownload(itemId) {
  let completedBeforeCancel = false;
  try {
    await callApi(api.downloads, "cancel", itemId);
  } catch (_err) {
    try {
      const items = await callApi(api.downloads, "search", { id: itemId });
      const current = Array.isArray(items) ? items[0] : null;
      if (current && current.state === "complete") {
        completedBeforeCancel = true;
      }
    } catch (_searchErr) {
      // ignore
    }
  }
  releaseCatchHold(itemId, true);
  if (completedBeforeCancel) {
    try {
      await callApi(api.downloads, "removeFile", itemId);
    } catch (_err) {
      // File may already be deleted or unavailable.
    }
  }
  try {
    await callApi(api.downloads, "erase", { id: itemId });
  } catch (_err) {
    // ignore
  }
}

async function handleCreated(item) {
  if (!item || typeof item !== "object") return;
  if (!isFreshActiveDownload(item)) return;
  const url = isHttpUrl(item.url)
    ? item.url
    : isHttpUrl(item.finalUrl)
      ? item.finalUrl
      : "";
  // Leave non-HTTP(S), blob:, data:, file:, POST-initiated, and extension-initiated downloads untouched.
  if (!url) return;
  if (item.byExtensionId) return;
  if (typeof item.method === "string" && item.method.toUpperCase() !== "GET") return;

  // Register a synchronous hold BEFORE the first await so onDeterminingFilename
  // suspends Save As dialogs and final file writes while we inspect and hand off,
  // and pause immediately so fast files don't finish before ObserverDL replies.
  beginCatchHold(item.id);
  let pausedByUs = false;
  const releaseAndResume = async () => {
    releaseCatchHold(item.id, true);
    if (pausedByUs) {
      await resumeBrowserDownload(item.id);
    }
  };
  try {
    await callApi(api.downloads, "pause", item.id);
    pausedByUs = true;
  } catch (_err) {
    // Download may have already completed or cannot be paused; continue cleanly.
  }

  try {
    if (
      (await isRecentPost(url)) ||
      (typeof item.finalUrl === "string" && (await isRecentPost(item.finalUrl)))
    ) {
      await releaseAndResume();
      return;
    }

    // Consume a one-time bypass token issued after a 401/403/login-page catch.
    if (
      (await takeBypass(url)) ||
      (typeof item.finalUrl === "string" &&
        item.finalUrl !== url &&
        (await takeBypass(item.finalUrl)))
    ) {
      await releaseAndResume();
      return;
    }

    if (!(await isCatchEnabled())) {
      await releaseAndResume();
      return;
    }
    if (await takeBypass(url)) {
      await releaseAndResume();
      return;
    }

    let cookies = [];
    try {
      cookies = await callApi(api.cookies, "getAll", { url });
    } catch (_err) {
      cookies = [];
    }
    const cookieHeader = Array.isArray(cookies)
      ? cookies.map((cookie) => `${cookie.name}=${cookie.value}`).join("; ")
      : "";
    cookies = [];

    const referer =
      typeof item.referrer === "string" && isHttpUrl(item.referrer) ? item.referrer : "";
    const userAgent =
      typeof navigator !== "undefined" && typeof navigator.userAgent === "string"
        ? navigator.userAgent
        : "";
    const filename = suggestedFilename(item.filename);

    const request = { type: "catch_download", url };
    if (filename) request.filename = filename;
    if (referer) request.referer = referer;
    if (userAgent) request.user_agent = userAgent;
    if (cookieHeader) request.cookie = cookieHeader;

    let response;
    try {
      response = await sendNative(request);
    } catch (_err) {
      // Native host unavailable or crashed: resume the paused browser download.
      await releaseAndResume();
      return;
    }
    if (!response || typeof response.type !== "string") {
      await releaseAndResume();
      return;
    }

    if (response.type === "accepted" && response.mode === "catch") {
      // Cancel, remove any raced duplicate file, and erase from the browser shelf.
      await cancelAndCleanupBrowserDownload(item.id);
      return;
    }

    if (response.type === "bypass_required") {
      const targetUrl = isHttpUrl(response.url) ? response.url : url;
      const ttlSecs =
        Number.isFinite(Number(response.ttl_secs)) && Number(response.ttl_secs) > 0
          ? Number(response.ttl_secs)
          : DEFAULT_BYPASS_TTL_SECS;
      await rememberBypass(targetUrl, ttlSecs * 1000);
      // Avoid creating a duplicate download if the original browser item can resume
      // or already completed for the same URL.
      let originalStillHandling = false;
      if (targetUrl === url) {
        releaseCatchHold(item.id, true);
        if (pausedByUs && (await resumeBrowserDownload(item.id))) {
          originalStillHandling = true;
        } else {
          try {
            const items = await callApi(api.downloads, "search", { id: item.id });
            const current = Array.isArray(items) ? items[0] : null;
            if (
              current &&
              ((current.state === "in_progress" && current.paused !== true) ||
                current.state === "complete")
            ) {
              originalStillHandling = true;
            }
          } catch (_err) {
            // Fall through and re-trigger once.
          }
        }
      }
      if (!originalStillHandling) {
        await cancelAndCleanupBrowserDownload(item.id);
        try {
          await callApi(api.downloads, "download", {
            url: targetUrl,
            conflictAction: "uniquify",
          });
        } catch (_err) {
          await forgetBypass(targetUrl);
        }
      }
      return;
    }

    // rejected: resume the original browser download undisturbed.
    await releaseAndResume();
  } catch (_err) {
    await releaseAndResume();
  }
}

// ---------------------------------------------------------------------------
// Context menu link grabber
// ---------------------------------------------------------------------------

function extractSelectionUrls(selectionText) {
  if (typeof selectionText !== "string") return [];
  const matches = selectionText.match(URL_PATTERN) || [];
  const urls = [];
  for (const raw of matches) {
    const trimmed = raw.replace(/[.,;:!?)\]}]+$/g, "");
    if (isHttpUrl(trimmed) && !urls.includes(trimmed)) {
      urls.push(trimmed);
      if (urls.length >= MAX_URLS_PER_SELECTION) break;
    }
  }
  return urls;
}

async function handleContextClicked(info, tab) {
  if (!info || info.menuItemId !== CONTEXT_MENU_ID) return;
  let urls = [];
  if (isHttpUrl(info.linkUrl)) {
    urls = [info.linkUrl];
  } else {
    urls = extractSelectionUrls(info.selectionText);
  }
  if (urls.length === 0) return;

  const message = { type: "grab_links", urls };
  if (tab && isHttpUrl(tab.url)) message.page_url = tab.url;
  try {
    await sendNative(message);
  } catch (_err) {
    // Nothing to clean up; the user can try again from the popup.
  }
}

async function ensureContextMenu() {
  const properties = {
    id: CONTEXT_MENU_ID,
    title: "Send to ObserverDL",
    contexts: ["link", "selection"],
  };
  try {
    await callApi(api.contextMenus, "removeAll");
  } catch (_err) {
    // ignore
  }
  try {
    await callApi(api.contextMenus, "create", properties);
  } catch (_err) {
    // ignore duplicate / unavailable context menu errors
  }
}

async function ensureDefaultSettings() {
  try {
    const stored = await callApi(api.storage.local, "get", [
      "catchEnabled",
      "videoOverlayEnabled",
    ]);
    const updates = {};
    if (!stored || stored.catchEnabled === undefined) updates.catchEnabled = true;
    if (!stored || stored.videoOverlayEnabled === undefined) {
      updates.videoOverlayEnabled = true;
    }
    if (Object.keys(updates).length > 0) {
      await callApi(api.storage.local, "set", updates);
    }
  } catch (_err) {
    // Defaults are applied at read time anyway.
  }
}

// ---------------------------------------------------------------------------
// Hover video overlay messaging (content.js <-> background)
// ---------------------------------------------------------------------------

async function handleGetTabMedia(message, sender) {
  const videoOverlayEnabled = await isOverlayEnabled();
  const tabId =
    sender && sender.tab && typeof sender.tab.id === "number" ? sender.tab.id : -1;
  if (tabId < 0) {
    return { type: "tab_media", items: [], videoOverlayEnabled };
  }
  const stored = await readTabMedia(tabId);
  const domItems = [];
  if (message && Array.isArray(message.domItems)) {
    for (const raw of message.domItems.slice(0, MAX_DOM_CANDIDATES)) {
      const normalized = normalizeDomItem(raw);
      if (normalized) domItems.push(normalized);
    }
  }
  const merged = mergeMediaLists(stored, domItems).slice(0, MAX_MEDIA_CANDIDATES_PER_TAB);
  return { type: "tab_media", items: merged, videoOverlayEnabled };
}

function interpretGrabResponse(response) {
  if (!response || typeof response.type !== "string") {
    return { status: "error", message: "ObserverDL did not accept the link." };
  }
  if (response.type === "accepted") {
    return { status: "sent" };
  }
  if (response.type === "rejected") {
    return {
      status: "rejected",
      message: typeof response.reason === "string" ? response.reason : "",
    };
  }
  return { status: "error", message: "ObserverDL did not accept the link." };
}

async function handleDownloadMediaItem(message) {
  if (!message || typeof message !== "object") {
    return { status: "error", message: "Invalid media request." };
  }
  const pageUrl = isHttpUrl(message.pageUrl) ? message.pageUrl : "";
  const rawUrl = typeof message.url === "string" ? message.url : "";
  const filename = sanitizeFilename(message.filename || "");
  const isStreamManifest =
    message.isStreamManifest === true || isManifestResponse(rawUrl, "");
  const isPageFallback = message.isPageFallback === true;

  // Playlist manifests (.m3u8) and page-level fallbacks (e.g. blob: players)
  // route to ObserverDL's Grabber, which uses yt-dlp for them.
  if (isStreamManifest || isPageFallback) {
    const target = isPageFallback ? (isHttpUrl(rawUrl) ? rawUrl : pageUrl) : rawUrl;
    if (!isHttpUrl(target)) {
      return { status: "rejected", message: "No downloadable page URL found." };
    }
    const grabMessage = { type: "grab_links", urls: [target] };
    if (pageUrl) grabMessage.page_url = pageUrl;
    let response;
    try {
      response = await sendNative(grabMessage);
    } catch (_err) {
      return { status: "unavailable" };
    }
    return interpretGrabResponse(response);
  }

  if (!isHttpUrl(rawUrl)) {
    return { status: "rejected", message: "Unsupported media URL." };
  }

  // Read ephemeral session cookies for this URL only. They stay strictly in
  // memory for this single native-messaging request and are never logged or stored.
  let cookies = [];
  try {
    cookies = await callApi(api.cookies, "getAll", { url: rawUrl });
  } catch (_err) {
    cookies = [];
  }
  const cookieHeader = Array.isArray(cookies)
    ? cookies.map((cookie) => `${cookie.name}=${cookie.value}`).join("; ")
    : "";
  cookies = [];

  const userAgent =
    typeof navigator !== "undefined" && typeof navigator.userAgent === "string"
      ? navigator.userAgent
      : "";
  const request = { type: "catch_download", url: rawUrl };
  if (filename) request.filename = filename;
  if (pageUrl) request.referer = pageUrl;
  if (userAgent) request.user_agent = userAgent;
  if (cookieHeader) request.cookie = cookieHeader;

  let response;
  try {
    response = await sendNative(request);
  } catch (_err) {
    return { status: "unavailable" };
  }

  if (response && response.type === "accepted") {
    return { status: "sent" };
  }

  if (response && response.type === "bypass_required") {
    const targetUrl = isHttpUrl(response.url) ? response.url : rawUrl;
    const ttlSecs =
      Number.isFinite(Number(response.ttl_secs)) && Number(response.ttl_secs) > 0
        ? Number(response.ttl_secs)
        : DEFAULT_BYPASS_TTL_SECS;
    await rememberBypass(targetUrl, ttlSecs * 1000);
    try {
      const options = { url: targetUrl, conflictAction: "uniquify" };
      if (filename) options.filename = filename;
      await callApi(api.downloads, "download", options);
      return { status: "browser" };
    } catch (_err) {
      await forgetBypass(targetUrl);
      return { status: "error", message: "Browser download could not start." };
    }
  }

  if (response && response.type === "rejected") {
    return {
      status: "rejected",
      message: typeof response.reason === "string" ? response.reason : "",
    };
  }

  return { status: "error", message: "ObserverDL did not accept the media file." };
}

// ---------------------------------------------------------------------------
// Event listeners
// ---------------------------------------------------------------------------

if (api.runtime.onMessage) {
  api.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (!message || typeof message.type !== "string") return undefined;
    if (message.type === "get_tab_media") {
      (async () => {
        try {
          sendResponse(await handleGetTabMedia(message, sender));
        } catch (_err) {
          sendResponse({ type: "tab_media", items: [], videoOverlayEnabled: true });
        }
      })();
      return true;
    }
    if (message.type === "download_media_item") {
      (async () => {
        try {
          sendResponse(await handleDownloadMediaItem(message, sender));
        } catch (_err) {
          sendResponse({ status: "error", message: "Unexpected error while sending." });
        }
      })();
      return true;
    }
    return undefined;
  });
}

if (api.runtime.onInstalled) {
  api.runtime.onInstalled.addListener(() => {
    (async () => {
      try {
        await ensureDefaultSettings();
        await ensureContextMenu();
      } catch (_err) {
        // ignore
      }
    })();
  });
}

if (api.runtime.onStartup) {
  api.runtime.onStartup.addListener(() => {
    (async () => {
      try {
        await ensureContextMenu();
      } catch (_err) {
        // ignore
      }
    })();
  });
}

if (api.webRequest && api.webRequest.onBeforeRequest) {
  api.webRequest.onBeforeRequest.addListener(
    (details) => {
      if (details && details.method && details.method.toUpperCase() === "POST") {
        (async () => {
          try {
            await recordRecentPost(details.url);
          } catch (_err) {
            // ignore
          }
        })();
      }
    },
    { urls: ["http://*/*", "https://*/*"] },
  );
}

if (api.webRequest && api.webRequest.onResponseStarted) {
  api.webRequest.onResponseStarted.addListener(
    (details) => {
      (async () => {
        try {
          await handleMediaResponse(details);
        } catch (_err) {
          // ignore malformed or unexpected responses
        }
      })();
    },
    { urls: ["http://*/*", "https://*/*"], types: MEDIA_RESPONSE_TYPES },
    ["responseHeaders"],
  );
}

if (api.downloads && api.downloads.onDeterminingFilename) {
  api.downloads.onDeterminingFilename.addListener((item, suggest) => {
    if (!item || typeof item.id !== "number") return undefined;
    const hold = pendingCatchHolds.get(item.id);
    if (!hold || hold.resolved) return undefined;
    hold.suggest = suggest;
    if (hold.timer === null) {
      hold.timer = setTimeout(() => {
        releaseCatchHold(item.id, true);
      }, FILENAME_HOLD_TIMEOUT_MS);
    }
    return true;
  });
}

if (api.downloads && api.downloads.onCreated) {
  api.downloads.onCreated.addListener((item) => {
    (async () => {
      try {
        await handleCreated(item);
      } catch (_err) {
        // ignore
      }
    })();
  });
}

if (api.contextMenus && api.contextMenus.onClicked) {
  api.contextMenus.onClicked.addListener((info, tab) => {
    (async () => {
      try {
        await handleContextClicked(info, tab);
      } catch (_err) {
        // ignore
      }
    })();
  });
}

const lastTabBaseUrl = new Map();

if (api.tabs && api.tabs.onRemoved) {
  api.tabs.onRemoved.addListener((tabId) => {
    lastTabBaseUrl.delete(tabId);
    (async () => {
      try {
        await clearTabMedia(tabId);
      } catch (_err) {
        // ignore
      }
    })();
  });
}

if (api.tabs && api.tabs.onUpdated) {
  api.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
    if (!changeInfo || typeof changeInfo !== "object") return;
    const nextUrl =
      typeof changeInfo.url === "string"
        ? changeInfo.url
        : tab && typeof tab.url === "string"
          ? tab.url
          : "";
    if (typeof changeInfo.url === "string") {
      const nextBase = stripUrlHash(changeInfo.url);
      const prevBase = lastTabBaseUrl.get(tabId);
      lastTabBaseUrl.set(tabId, nextBase);
      // Ignore pure #hash changes on the same document so active media stays listed.
      if (prevBase !== undefined && prevBase === nextBase) return;
    } else if (changeInfo.status === "loading") {
      if (nextUrl) lastTabBaseUrl.set(tabId, stripUrlHash(nextUrl));
    } else {
      return;
    }
    (async () => {
      try {
        await clearTabMedia(tabId);
      } catch (_err) {
        // ignore
      }
    })();
  });
}
