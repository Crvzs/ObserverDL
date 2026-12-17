---
type: milestone
milestone: M2
status: completed
plan: "2026-12-16-m2-mega-proxy-archive"
---

# M2: Native Mega Protocol, BYO Proxy Pool & Archive Extractor

See [[v1-Milestones]], [[Mega-Protocol]], and [[Mega]].

## Deliverables

- Public Mega file (`#!<id>!<key>`, `/file/<id>#<key>`) and folder (`/folder/<id>#<key>`, `#F!<id>!<key>`) metadata resolution with path traversal neutralization.
- Streaming AES-128-CTR decryption by exact byte offset (`Ctr64BE<Aes128>`) and progressive-chunk CBC-MAC (`meta_mac`) verification.
- Clean HTTP `509` pause (`PausedQuota`) with Win32 IP Helper (`NotifyIpInterfaceChange` / `NotifyRouteChange2`, 500 ms debounce) auto-resume.
- Optional authenticated HTTP/HTTPS/SOCKS5/SOCKS5h proxy pool (`ProxyPool`) with cooldown benching, credential redaction, DPAPI-encrypted persistence, and optional HTTP backend routing (`proxy_pool_apply_to_http`).
- Multi-part `.zip`, `.7z`, and `.rar` archive detector & extractor (`process_completed_package`) with zip-slip canonical path checks, symlink rejection, Windows reserved-name/`\\?\` safety, and non-destructive `PasswordNeeded` handling.
- CLI wiring (`observerdl-cli`): auto-routing for Mega file/folder links, `proxies list | add | clear`, `extract <package_id>`, and `--auto-extract` / `--delete-archives`.

## Verification

- `cargo test --workspace --all-features` (includes `mega_crypto_and_api`, `mega_engine`, `archive_extract`, `package_postprocess`, `cli_e2e`, and `vault_integrity`)
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo clippy --workspace --all-targets -- -D warnings`
