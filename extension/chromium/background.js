// ObserverDL Browser Bridge — shared MV3 background script (Chromium + Firefox).
// Ephemeral session cookies are read per-URL at catch time and kept strictly in
// memory for the single native-messaging request; they are never written to
// extension storage, console logs, or disk.
"use strict";

const NATIVE_HOST = "xyz.crvzs.observerdl";
const CONTEXT_MENU_ID = "observerdl-send-to-grabber";
const DEFAULT_BYPASS_TTL_SECS = 60;
const POST_TRACK_TTL_MS = 15_000;
const MAX_URLS_PER_SELECTION = 256;
const URL_PATTERN = /https?:\/\/[^\s<>"']+/gi;

const hasBrowserNamespace =
  typeof browser !== "undefined" &&
  browser &&
  browser.runtime &&
  typeof browser.runtime.sendNativeMessage === "function";
const api = hasBrowserNamespace ? browser : chrome;

// Short-lived one-time bypass entries: url -> expiry epoch milliseconds.
// Memory only: never persisted to storage.
const bypassUntil = new Map();

// Short-lived POST URL tracker: url -> expiry epoch milliseconds so POST-initiated
// downloads are left untouched in the browser (ADR-004).
const recentPostUntil = new Map();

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

function isHttpUrl(raw) {
  if (typeof raw !== "string" || raw.length === 0) return false;
  try {
    const parsed = new URL(raw);
    return (parsed.protocol === "http:" || parsed.protocol === "https:") && !!parsed.hostname;
  } catch (_err) {
    return false;
  }
}

function suggestedFilename(raw) {
  if (typeof raw !== "string") return "";
  const leaf = raw.split(/[\\/]/).pop() || "";
  const cleaned = leaf.replace(/[\u0000-\u001f\u007f]/g, "").trim();
  if (!cleaned || cleaned.length > 240) return "";
  return cleaned;
}

function takeBypass(url) {
  const expiry = bypassUntil.get(url);
  if (expiry === undefined) return false;
  bypassUntil.delete(url);
  // Drop expired entries while we are here.
  const now = Date.now();
  for (const [key, until] of bypassUntil) {
    if (until <= now) bypassUntil.delete(key);
  }
  return now <= expiry;
}

async function isCatchEnabled() {
  try {
    const result = await callApi(api.storage.local, "get", { catchEnabled: true });
    return !result || result.catchEnabled !== false;
  } catch (_err) {
    return true;
  }
}

function recordRecentPost(url) {
  if (!isHttpUrl(url)) return;
  const now = Date.now();
  recentPostUntil.set(url, now + POST_TRACK_TTL_MS);
  if (recentPostUntil.size > 128) {
    for (const [key, until] of recentPostUntil) {
      if (until <= now) recentPostUntil.delete(key);
    }
  }
}

function isRecentPost(url) {
  const expiry = recentPostUntil.get(url);
  if (expiry === undefined) return false;
  recentPostUntil.delete(url);
  return Date.now() <= expiry;
}

async function handleCreated(item) {
  if (!item || typeof item.url !== "string") return;
  const url = item.url;
  // Leave non-HTTP(S), blob:, data:, file:, POST-initiated, and extension-initiated downloads untouched.
  if (!isHttpUrl(url)) return;
  if (item.byExtensionId) return;
  if (typeof item.method === "string" && item.method.toUpperCase() !== "GET") return;
  if (isRecentPost(url) || (typeof item.finalUrl === "string" && isRecentPost(item.finalUrl))) {
    return;
  }

  // Consume a one-time bypass token issued after a 401/403/login-page catch.
  if (takeBypass(url)) return;

  if (!(await isCatchEnabled())) return;
  if (takeBypass(url)) return;

  let cookies = [];
  try {
    cookies = await callApi(api.cookies, "getAll", { url });
  } catch (_err) {
    cookies = [];
  }
  const cookieHeader = Array.isArray(cookies)
    ? cookies.map((cookie) => `${cookie.name}=${cookie.value}`).join("; ")
    : "";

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
    // Native host unavailable or crashed: leave the browser download untouched.
    return;
  }
  if (!response || typeof response.type !== "string") return;

  if (response.type === "accepted" && response.mode === "catch") {
    // Only cancel and erase the browser item after ObserverDL acknowledged the catch.
    try {
      await callApi(api.downloads, "cancel", item.id);
      await callApi(api.downloads, "erase", { id: item.id });
    } catch (_err) {
      // The browser download may already have completed; nothing else to do.
    }
    return;
  }

  if (response.type === "bypass_required") {
    const targetUrl = isHttpUrl(response.url) ? response.url : url;
    const ttlSecs =
      Number.isFinite(Number(response.ttl_secs)) && Number(response.ttl_secs) > 0
        ? Number(response.ttl_secs)
        : DEFAULT_BYPASS_TTL_SECS;
    bypassUntil.set(targetUrl, Date.now() + ttlSecs * 1000);
    // Avoid creating a duplicate download if the original browser item is still active
    // or already completed for the same URL.
    let originalStillHandling = false;
    if (targetUrl === url) {
      try {
        const items = await callApi(api.downloads, "search", { id: item.id });
        const current = Array.isArray(items) ? items[0] : null;
        if (current && (current.state === "in_progress" || current.state === "complete")) {
          originalStillHandling = true;
        }
      } catch (_err) {
        // Fall through and re-trigger once.
      }
    }
    if (!originalStillHandling) {
      try {
        await callApi(api.downloads, "download", {
          url: targetUrl,
          conflictAction: "uniquify",
        });
      } catch (_err) {
        bypassUntil.delete(targetUrl);
      }
    }
    return;
  }

  // rejected: leave the original browser download undisturbed.
}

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

if (api.runtime.onInstalled) {
  api.runtime.onInstalled.addListener(() => {
    callApi(api.storage.local, "get", { catchEnabled: true })
      .then((result) => {
        if (!result || result.catchEnabled === undefined) {
          return callApi(api.storage.local, "set", { catchEnabled: true });
        }
        return undefined;
      })
      .catch(() => {});
    ensureContextMenu();
  });
}

if (api.runtime.onStartup) {
  api.runtime.onStartup.addListener(() => {
    ensureContextMenu();
  });
}

if (api.webRequest && api.webRequest.onBeforeRequest) {
  api.webRequest.onBeforeRequest.addListener(
    (details) => {
      if (details && details.method && details.method.toUpperCase() === "POST") {
        recordRecentPost(details.url);
      }
    },
    { urls: ["http://*/*", "https://*/*"] }
  );
}

api.downloads.onCreated.addListener((item) => {
  handleCreated(item).catch(() => {});
});

api.contextMenus.onClicked.addListener((info, tab) => {
  handleContextClicked(info, tab).catch(() => {});
});
