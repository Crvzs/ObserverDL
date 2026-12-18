// ObserverDL Browser Bridge — minimal Observer OS popup.
"use strict";

const NATIVE_HOST = "xyz.crvzs.observerdl";

const hasBrowserNamespace =
  typeof browser !== "undefined" &&
  browser &&
  browser.runtime &&
  typeof browser.runtime.sendNativeMessage === "function";
const api = hasBrowserNamespace ? browser : chrome;

const statusDot = document.getElementById("status-dot");
const statusText = document.getElementById("status-text");
const catchToggle = document.getElementById("catch-toggle");
const overlayToggle = document.getElementById("overlay-toggle");
const sendTabButton = document.getElementById("send-tab");
const feedback = document.getElementById("action-feedback");
const extIdLabel = document.getElementById("ext-id");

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

function setStatus(kind, text) {
  statusDot.className = `dot ${kind}`;
  statusText.textContent = text;
}

async function refreshStatus() {
  try {
    const response = await sendNative({ type: "ping" });
    if (response && response.type === "pong") {
      setStatus("ok", `Connected · ${response.app_name} v${response.version}`);
    } else {
      setStatus("bad", "ObserverDL host is not running");
    }
  } catch (_err) {
    setStatus("bad", "ObserverDL host is not running");
  }
}

async function loadToggles() {
  try {
    const stored = await callApi(api.storage.local, "get", {
      catchEnabled: true,
      videoOverlayEnabled: true,
    });
    const values = stored || {};
    catchToggle.checked = values.catchEnabled !== false;
    overlayToggle.checked = values.videoOverlayEnabled !== false;
  } catch (_err) {
    catchToggle.checked = true;
    overlayToggle.checked = true;
  }
}

async function saveToggle(key, value, enabledMessage, pausedMessage) {
  try {
    await callApi(api.storage.local, "set", { [key]: value });
    feedback.textContent = value ? enabledMessage : pausedMessage;
  } catch (_err) {
    feedback.textContent = "Could not save preference.";
  }
}

async function sendActiveTab() {
  feedback.textContent = "";
  sendTabButton.disabled = true;
  try {
    const tabs = await callApi(api.tabs, "query", { active: true, currentWindow: true });
    const tab = Array.isArray(tabs) ? tabs[0] : null;
    const url = tab && isHttpUrl(tab.url) ? tab.url : "";
    if (!url) {
      feedback.textContent = "This tab has no http:// or https:// URL.";
      return;
    }
    const response = await sendNative({
      type: "grab_links",
      urls: [url],
      page_url: url,
    });
    if (response && response.type === "accepted") {
      feedback.textContent = "Staged in ObserverDL Grabber.";
      await refreshStatus();
    } else if (response && response.type === "rejected") {
      feedback.textContent = `Not staged: ${response.reason}`;
    } else {
      feedback.textContent = "ObserverDL did not accept the link.";
    }
  } catch (_err) {
    feedback.textContent = "ObserverDL is not reachable.";
    setStatus("bad", "ObserverDL host is not running");
  } finally {
    sendTabButton.disabled = false;
  }
}

function showExtensionId() {
  try {
    const id = api.runtime.id;
    if (id) {
      extIdLabel.textContent = `EXT ${id}`;
      extIdLabel.title = id;
    }
  } catch (_err) {
    // ignore
  }
}

document.addEventListener("DOMContentLoaded", () => {
  showExtensionId();
  loadToggles();
  refreshStatus();
  catchToggle.addEventListener("change", () => {
    saveToggle(
      "catchEnabled",
      catchToggle.checked,
      "Automatic catching enabled.",
      "Automatic catching paused.",
    );
  });
  overlayToggle.addEventListener("change", () => {
    saveToggle(
      "videoOverlayEnabled",
      overlayToggle.checked,
      "Video hover button enabled.",
      "Video hover button hidden.",
    );
  });
  sendTabButton.addEventListener("click", () => {
    sendActiveTab();
  });
});
