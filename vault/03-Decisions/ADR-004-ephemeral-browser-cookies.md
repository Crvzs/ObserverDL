---
type: adr
status: accepted
date: 2026-12-16
---

# ADR-004: Ephemeral In-Memory Browser Cookies for Caught Downloads

Part of [[00-Home]] | Bridge design: [[Browser-Bridge]].

## Context

When users click a direct download in their browser behind an authenticated session (e.g., an enterprise portal or private release artifact), the download URL alone can fail with `401`/`403` unless the browser's `Referer`, `User-Agent`, and session `Cookie` accompany the transfer. However, ObserverDL explicitly excludes persistent cookie vaults or saved hoster accounts in v1.

## Decision

Allow the unpacked MV3 browser extension (`downloads.onCreated`, GET requests only) to forward `Referer`, `User-Agent`, and single-URL session `Cookie` headers over the local native-messaging pipe **strictly in memory** for the lifetime of that single transfer.

## Consequences

- Ephemeral cookies are never written to SQLite, settings files, or session logs, and are wiped immediately on transfer completion or failure.
- POST-initiated downloads remain in the browser untouched.
- If the transfer still receives `401`/`403` or an HTML login page, ObserverDL sends a short-lived one-time bypass token back to the extension so the browser handles the download without an interception loop.
