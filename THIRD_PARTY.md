# Third-party licenses

ObserverDL itself is MIT licensed (see [LICENSE](LICENSE)). It is built from the
Rust crates below, each under its own license. This list is generated from
`Cargo.lock` filtered to the 64-bit Windows build (`x86_64-pc-windows-msvc`), so
it matches the binaries published in the installer and portable zip.

To refresh it after dependency changes, run:

```powershell
cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc
```

| Crate | Version | License |
|---|---|---|
| `ab_glyph` | 0.2.33 | Apache-2.0 |
| `ab_glyph_rasterizer` | 0.1.10 | Apache-2.0 |
| `accesskit` | 0.19.0 | MIT OR Apache-2.0 |
| `accesskit_consumer` | 0.28.0 | MIT OR Apache-2.0 |
| `accesskit_windows` | 0.27.0 | MIT OR Apache-2.0 |
| `accesskit_winit` | 0.27.0 | Apache-2.0 |
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 |
| `aes` | 0.8.4 | MIT OR Apache-2.0 |
| `aes` | 0.9.4 | MIT OR Apache-2.0 |
| `ahash` | 0.8.17 | MIT OR Apache-2.0 |
| `aho-corasick` | 1.1.5 | Unlicense OR MIT |
| `anstream` | 1.0.1 | MIT OR Apache-2.0 |
| `anstyle` | 1.0.15 | MIT OR Apache-2.0 |
| `anstyle-parse` | 1.0.1 | MIT OR Apache-2.0 |
| `anstyle-query` | 1.1.6 | MIT OR Apache-2.0 |
| `anstyle-wincon` | 3.0.12 | MIT OR Apache-2.0 |
| `anyhow` | 1.0.105 | MIT OR Apache-2.0 |
| `arboard` | 3.7.0 | MIT OR Apache-2.0 |
| `arrayvec` | 0.7.9 | MIT OR Apache-2.0 |
| `ash` | 0.38.0+1.3.281 | MIT OR Apache-2.0 |
| `async-compression` | 0.4.54 | MIT OR Apache-2.0 |
| `async-trait` | 0.1.92 | MIT OR Apache-2.0 |
| `atomic-waker` | 1.1.2 | Apache-2.0 OR MIT |
| `autocfg` | 1.5.2 | Apache-2.0 OR MIT |
| `axum` | 0.8.9 | MIT |
| `axum-core` | 0.5.6 | MIT |
| `base64` | 0.22.1 | MIT OR Apache-2.0 |
| `base64` | 0.23.1 | MIT OR Apache-2.0 |
| `base64ct` | 1.8.3 | Apache-2.0 OR MIT |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 |
| `bit-set` | 0.8.0 | Apache-2.0 OR MIT |
| `bit-vec` | 0.8.0 | Apache-2.0 OR MIT |
| `block-buffer` | 0.10.4 | MIT OR Apache-2.0 |
| `block-buffer` | 0.12.2 | MIT OR Apache-2.0 |
| `block-padding` | 0.3.3 | MIT OR Apache-2.0 |
| `block-padding` | 0.4.2 | MIT OR Apache-2.0 |
| `bstr` | 1.14.0 | MIT OR Apache-2.0 |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 |
| `bytemuck` | 1.25.2 | Zlib OR Apache-2.0 OR MIT |
| `bytemuck_derive` | 1.12.1 | Zlib OR Apache-2.0 OR MIT |
| `byteorder` | 1.5.1 | Unlicense OR MIT |
| `byteorder-lite` | 0.1.0 | Unlicense OR MIT |
| `bytes` | 1.12.2 | MIT |
| `bzip2` | 0.6.1 | MIT OR Apache-2.0 |
| `cbc` | 0.1.2 | MIT OR Apache-2.0 |
| `cbc` | 0.2.1 | MIT OR Apache-2.0 |
| `cc` | 1.14.0 | MIT OR Apache-2.0 |
| `cfg_aliases` | 0.2.2 | MIT |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 |
| `chacha20` | 0.10.2 | MIT OR Apache-2.0 |
| `chrono` | 0.4.46 | MIT OR Apache-2.0 |
| `cipher` | 0.4.4 | MIT OR Apache-2.0 |
| `cipher` | 0.5.2 | MIT OR Apache-2.0 |
| `clap` | 4.6.10 | MIT OR Apache-2.0 |
| `clap_builder` | 4.6.10 | MIT OR Apache-2.0 |
| `clap_derive` | 4.6.9 | MIT OR Apache-2.0 |
| `clap_lex` | 1.1.2 | MIT OR Apache-2.0 |
| `clipboard-win` | 5.5.0 | BSL-1.0 |
| `cmov` | 0.5.4 | Apache-2.0 OR MIT |
| `codespan-reporting` | 0.12.0 | Apache-2.0 |
| `colorchoice` | 1.0.6 | MIT OR Apache-2.0 |
| `compression-codecs` | 0.4.49 | MIT OR Apache-2.0 |
| `compression-core` | 0.4.34 | MIT OR Apache-2.0 |
| `constant_time_eq` | 0.6.2 | CC0-1.0 OR MIT-0 OR Apache-2.0 |
| `const-oid` | 0.10.3 | Apache-2.0 OR MIT |
| `const-oid` | 0.9.6 | Apache-2.0 OR MIT |
| `cpubits` | 0.1.1 | MIT OR Apache-2.0 |
| `cpufeatures` | 0.2.17 | MIT OR Apache-2.0 |
| `cpufeatures` | 0.3.2 | MIT OR Apache-2.0 |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 |
| `crossbeam-channel` | 0.5.17 | MIT OR Apache-2.0 |
| `crossbeam-utils` | 0.8.23 | MIT OR Apache-2.0 |
| `crypto-common` | 0.1.7 | MIT OR Apache-2.0 |
| `crypto-common` | 0.2.2 | MIT OR Apache-2.0 |
| `ctr` | 0.9.2 | MIT OR Apache-2.0 |
| `ctutils` | 0.4.9 | Apache-2.0 OR MIT |
| `cursor-icon` | 1.2.0 | MIT OR Apache-2.0 OR Zlib |
| `curve25519-dalek` | 4.1.3 | BSD-3-Clause |
| `curve25519-dalek-derive` | 0.1.1 | MIT/Apache-2.0 |
| `cssparser` | 0.34.0 | MPL-2.0 |
| `cssparser-macros` | 0.6.1 | MPL-2.0 |
| `der` | 0.7.10 | Apache-2.0 OR MIT |
| `derive_more` | 0.99.20 | MIT |
| `digest` | 0.10.7 | MIT OR Apache-2.0 |
| `digest` | 0.11.3 | MIT OR Apache-2.0 |
| `directories` | 6.0.0 | MIT OR Apache-2.0 |
| `dirs-sys` | 0.5.0 | MIT OR Apache-2.0 |
| `displaydoc` | 0.2.7 | MIT OR Apache-2.0 |
| `document-features` | 0.2.12 | MIT OR Apache-2.0 |
| `dpi` | 0.1.2 | Apache-2.0 AND MIT |
| `dtoa` | 1.0.11 | MIT OR Apache-2.0 |
| `dtoa-short` | 0.3.5 | MPL-2.0 |
| `ecb` | 0.1.2 | MIT |
| `ecolor` | 0.32.3 | MIT OR Apache-2.0 |
| `ed25519` | 2.2.3 | Apache-2.0 OR MIT |
| `ed25519-dalek` | 2.2.0 | BSD-3-Clause |
| `eframe` | 0.32.3 | MIT OR Apache-2.0 |
| `ego-tree` | 0.10.0 | ISC |
| `egui` | 0.32.3 | MIT OR Apache-2.0 |
| `egui_glow` | 0.32.3 | MIT OR Apache-2.0 |
| `egui-wgpu` | 0.32.3 | MIT OR Apache-2.0 |
| `egui-winit` | 0.32.3 | MIT OR Apache-2.0 |
| `either` | 1.19.0 | MIT OR Apache-2.0 |
| `emath` | 0.32.3 | MIT OR Apache-2.0 |
| `env_home` | 0.1.0 | MIT OR Apache-2.0 |
| `epaint` | 0.32.3 | MIT OR Apache-2.0 |
| `epaint_default_fonts` | 0.32.3 | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT |
| `erased-serde` | 0.4.12 | MIT OR Apache-2.0 |
| `error-code` | 3.4.0 | BSL-1.0 |
| `fallible-iterator` | 0.3.0 | MIT/Apache-2.0 |
| `fallible-streaming-iterator` | 0.1.9 | MIT/Apache-2.0 |
| `fastrand` | 2.5.0 | Apache-2.0 OR MIT |
| `fax` | 0.2.7 | MIT |
| `fdeflate` | 0.3.7 | MIT OR Apache-2.0 |
| `filetime` | 0.2.30 | MIT/Apache-2.0 |
| `find-msvc-tools` | 0.1.18 | MIT OR Apache-2.0 |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 |
| `foldhash` | 0.1.5 | Zlib |
| `form_urlencoded` | 1.2.3 | MIT OR Apache-2.0 |
| `futf` | 0.1.5 | MIT / Apache-2.0 |
| `futures-channel` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-io` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-macro` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-sink` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 |
| `fxhash` | 0.2.1 | Apache-2.0/MIT |
| `generic-array` | 0.14.7 | MIT |
| `getopts` | 0.2.24 | MIT OR Apache-2.0 |
| `getrandom` | 0.2.17 | MIT OR Apache-2.0 |
| `getrandom` | 0.4.4 | MIT OR Apache-2.0 |
| `gl_generator` | 0.14.0 | Apache-2.0 |
| `glow` | 0.16.0 | MIT OR Apache-2.0 OR Zlib |
| `glutin` | 0.32.3 | Apache-2.0 |
| `glutin_egl_sys` | 0.7.1 | Apache-2.0 |
| `glutin_wgl_sys` | 0.6.1 | Apache-2.0 |
| `glutin-winit` | 0.5.0 | MIT |
| `gpu-alloc` | 0.6.2 | MIT OR Apache-2.0 |
| `gpu-allocator` | 0.27.0 | MIT OR Apache-2.0 |
| `gpu-alloc-types` | 0.3.1 | MIT OR Apache-2.0 |
| `gpu-descriptor` | 0.3.2 | MIT OR Apache-2.0 |
| `gpu-descriptor-types` | 0.2.0 | MIT OR Apache-2.0 |
| `half` | 2.7.1 | MIT OR Apache-2.0 |
| `hashbrown` | 0.14.5 | MIT OR Apache-2.0 |
| `hashbrown` | 0.15.5 | MIT OR Apache-2.0 |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 |
| `hashlink` | 0.9.1 | MIT OR Apache-2.0 |
| `heck` | 0.5.0 | MIT OR Apache-2.0 |
| `hex` | 0.4.3 | MIT OR Apache-2.0 |
| `hexf-parse` | 0.2.1 | CC0-1.0 |
| `hmac` | 0.13.0 | MIT OR Apache-2.0 |
| `html5ever` | 0.29.1 | MIT OR Apache-2.0 |
| `http` | 1.6.0 | MIT OR Apache-2.0 |
| `httparse` | 1.10.1 | MIT OR Apache-2.0 |
| `http-body` | 1.1.0 | MIT |
| `http-body-util` | 0.1.5 | MIT |
| `httpdate` | 1.0.4 | MIT OR Apache-2.0 |
| `hybrid-array` | 0.4.16 | MIT OR Apache-2.0 |
| `hyper` | 1.13.1 | MIT |
| `hyper-rustls` | 0.27.11 | Apache-2.0 OR ISC OR MIT |
| `hyper-util` | 0.1.22 | MIT |
| `icu_collections` | 2.4.0 | Unicode-3.0 |
| `icu_locale_core` | 2.4.0 | Unicode-3.0 |
| `icu_normalizer` | 2.4.0 | Unicode-3.0 |
| `icu_normalizer_data` | 2.4.0 | Unicode-3.0 |
| `icu_properties` | 2.4.0 | Unicode-3.0 |
| `icu_properties_data` | 2.4.0 | Unicode-3.0 |
| `icu_provider` | 2.4.0 | Unicode-3.0 |
| `idna` | 1.1.0 | MIT OR Apache-2.0 |
| `idna_adapter` | 1.2.2 | Apache-2.0 OR MIT |
| `image` | 0.25.10 | MIT OR Apache-2.0 |
| `indexmap` | 2.15.0 | Apache-2.0 OR MIT |
| `inout` | 0.1.4 | MIT OR Apache-2.0 |
| `inout` | 0.2.6 | MIT OR Apache-2.0 |
| `ipnet` | 2.12.3 | MIT OR Apache-2.0 |
| `is_terminal_polyfill` | 1.70.2 | MIT OR Apache-2.0 |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 |
| `jobserver` | 0.1.36 | MIT OR Apache-2.0 |
| `keyboard-types` | 0.8.3 | MIT OR Apache-2.0 |
| `khronos_api` | 3.1.0 | Apache-2.0 |
| `khronos-egl` | 6.0.0 | MIT/Apache-2.0 |
| `libbz2-rs-sys` | 0.2.8 | bzip2-1.0.6 |
| `libc` | 0.2.191 | MIT OR Apache-2.0 |
| `libloading` | 0.8.9 | ISC |
| `libm` | 0.2.16 | MIT |
| `libsqlite3-sys` | 0.30.1 | MIT |
| `litemap` | 0.8.3 | Unicode-3.0 |
| `litrs` | 1.1.0 | MIT OR Apache-2.0 |
| `lock_api` | 0.4.14 | MIT OR Apache-2.0 |
| `log` | 0.4.35 | MIT OR Apache-2.0 |
| `lru-slab` | 0.1.3 | MIT OR Apache-2.0 OR Zlib |
| `luajit-src` | 210.5.12+a4f56a4 | MIT |
| `lua-src` | 547.0.0 | MIT |
| `lzma-rust2` | 0.26.1 | Apache-2.0 |
| `mac` | 0.1.1 | MIT/Apache-2.0 |
| `markup5ever` | 0.14.1 | MIT OR Apache-2.0 |
| `match_token` | 0.1.0 | MIT OR Apache-2.0 |
| `matchit` | 0.8.4 | MIT AND BSD-3-Clause |
| `memchr` | 2.8.4 | Unlicense OR MIT |
| `memoffset` | 0.9.1 | MIT |
| `mime` | 0.3.18 | MIT OR Apache-2.0 |
| `miniz_oxide` | 0.8.9 | MIT OR Zlib OR Apache-2.0 |
| `miniz_oxide` | 0.9.1 | MIT OR Zlib OR Apache-2.0 |
| `mio` | 1.2.6 | MIT |
| `mlua` | 0.10.5 | MIT |
| `mlua-sys` | 0.6.8 | MIT |
| `moxcms` | 0.8.2 | BSD-3-Clause OR Apache-2.0 |
| `muda` | 0.22.3 | Apache-2.0 OR MIT |
| `naga` | 25.0.1 | MIT OR Apache-2.0 |
| `new_debug_unreachable` | 1.0.6 | MIT |
| `nohash-hasher` | 0.2.0 | Apache-2.0 OR MIT |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 |
| `once_cell_polyfill` | 1.70.2 | MIT OR Apache-2.0 |
| `option-ext` | 0.2.0 | MPL-2.0 |
| `ordered-float` | 2.10.1 | MIT |
| `ordered-float` | 4.6.0 | MIT |
| `owned_ttf_parser` | 0.25.3 | Apache-2.0 |
| `parking_lot` | 0.12.5 | MIT OR Apache-2.0 |
| `parking_lot_core` | 0.9.12 | MIT OR Apache-2.0 |
| `pbkdf2` | 0.13.0 | MIT OR Apache-2.0 |
| `percent-encoding` | 2.3.2 | MIT OR Apache-2.0 |
| `phf` | 0.11.3 | MIT |
| `phf_codegen` | 0.11.3 | MIT |
| `phf_generator` | 0.11.3 | MIT |
| `phf_macros` | 0.11.3 | MIT |
| `phf_shared` | 0.11.3 | MIT |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT |
| `pkcs8` | 0.10.2 | Apache-2.0 OR MIT |
| `pkg-config` | 0.3.34 | MIT OR Apache-2.0 |
| `png` | 0.18.1 | MIT OR Apache-2.0 |
| `pollster` | 0.4.0 | Apache-2.0/MIT |
| `potential_utf` | 0.1.6 | Unicode-3.0 |
| `ppmd-rust` | 1.6.0 | CC0-1.0 OR MIT-0 |
| `precomputed-hash` | 0.1.1 | MIT |
| `presser` | 0.3.1 | MIT OR Apache-2.0 |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 |
| `profiling` | 1.0.18 | MIT OR Apache-2.0 |
| `pxfm` | 0.2.2 | BSD-3-Clause OR Apache-2.0 |
| `quick-error` | 2.0.1 | MIT/Apache-2.0 |
| `quinn` | 0.11.12 | MIT OR Apache-2.0 |
| `quinn-proto` | 0.11.19 | MIT OR Apache-2.0 |
| `quinn-udp` | 0.5.16 | MIT OR Apache-2.0 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 |
| `rand` | 0.10.5 | MIT OR Apache-2.0 |
| `rand` | 0.8.8 | MIT OR Apache-2.0 |
| `rand_core` | 0.10.1 | MIT OR Apache-2.0 |
| `rand_core` | 0.6.4 | MIT OR Apache-2.0 |
| `rand_pcg` | 0.10.3 | MIT OR Apache-2.0 |
| `range-alloc` | 0.1.5 | MIT OR Apache-2.0 |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib |
| `regex` | 1.13.2 | MIT OR Apache-2.0 |
| `regex-automata` | 0.4.19 | MIT OR Apache-2.0 |
| `regex-syntax` | 0.8.12 | MIT OR Apache-2.0 |
| `renderdoc-sys` | 1.1.0 | MIT OR Apache-2.0 |
| `reqwest` | 0.12.28 | MIT OR Apache-2.0 |
| `rfd` | 0.15.4 | MIT |
| `ring` | 0.17.14 | Apache-2.0 AND ISC |
| `rusqlite` | 0.32.1 | MIT |
| `rustc_version` | 0.4.1 | MIT OR Apache-2.0 |
| `rustc-hash` | 1.1.0 | Apache-2.0/MIT |
| `rustc-hash` | 2.1.5 | Apache-2.0 OR MIT |
| `rustls` | 0.23.49 | Apache-2.0 OR ISC OR MIT |
| `rustls-pki-types` | 1.16.0 | MIT OR Apache-2.0 |
| `rustls-webpki` | 0.103.17 | ISC |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 |
| `ryu` | 1.0.23 | Apache-2.0 OR BSL-1.0 |
| `same-file` | 1.0.6 | Unlicense/MIT |
| `scopeguard` | 1.2.0 | MIT OR Apache-2.0 |
| `scraper` | 0.22.0 | ISC |
| `selectors` | 0.26.0 | MPL-2.0 |
| `semver` | 1.0.28 | MIT OR Apache-2.0 |
| `serde` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 |
| `serde_path_to_error` | 0.1.20 | MIT OR Apache-2.0 |
| `serde_urlencoded` | 0.7.1 | MIT/Apache-2.0 |
| `serde_yaml` | 0.9.34+deprecated | MIT OR Apache-2.0 |
| `serde-value` | 0.7.0 | MIT |
| `servo_arc` | 0.4.3 | MIT OR Apache-2.0 |
| `sevenz-rust2` | 0.27.0 | Apache-2.0 |
| `sha1` | 0.11.0 | MIT OR Apache-2.0 |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 |
| `sha2` | 0.11.3 | MIT OR Apache-2.0 |
| `shlex` | 2.0.1 | MIT OR Apache-2.0 |
| `signature` | 2.2.0 | Apache-2.0 OR MIT |
| `simd-adler32` | 0.3.10 | MIT |
| `siphasher` | 1.0.5 | MIT OR Apache-2.0 |
| `slab` | 0.4.12 | MIT |
| `smallvec` | 1.16.6 | MIT OR Apache-2.0 |
| `smol_str` | 0.2.2 | MIT OR Apache-2.0 |
| `socket2` | 0.6.7 | MIT OR Apache-2.0 |
| `spirv` | 0.3.0+sdk-1.3.268.0 | Apache-2.0 |
| `spki` | 0.7.3 | Apache-2.0 OR MIT |
| `stable_deref_trait` | 1.2.1 | MIT OR Apache-2.0 |
| `static_assertions` | 1.1.0 | MIT OR Apache-2.0 |
| `string_cache` | 0.8.9 | MIT OR Apache-2.0 |
| `string_cache_codegen` | 0.5.4 | MIT OR Apache-2.0 |
| `strsim` | 0.11.1 | MIT |
| `strum` | 0.26.3 | MIT |
| `strum_macros` | 0.26.4 | MIT |
| `subtle` | 2.6.1 | BSD-3-Clause |
| `syn` | 2.0.119 | MIT OR Apache-2.0 |
| `syn` | 3.0.10 | MIT OR Apache-2.0 |
| `sync_wrapper` | 1.0.3 | Apache-2.0 |
| `synstructure` | 0.14.0 | MIT |
| `tar` | 0.4.47 | MIT OR Apache-2.0 |
| `tauri-winrt-notification` | 0.8.1 | MIT OR Apache-2.0 |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 |
| `tendril` | 0.4.3 | MIT/Apache-2.0 |
| `termcolor` | 1.4.1 | Unlicense OR MIT |
| `thiserror` | 1.0.69 | MIT OR Apache-2.0 |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 |
| `thiserror-impl` | 1.0.69 | MIT OR Apache-2.0 |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 |
| `tiff` | 0.11.3 | MIT |
| `tinystr` | 0.8.5 | Unicode-3.0 |
| `tinyvec` | 1.13.3 | Zlib OR Apache-2.0 OR MIT |
| `tokio` | 1.54.2 | MIT |
| `tokio-macros` | 2.7.2 | MIT |
| `tokio-rustls` | 0.26.6 | MIT OR Apache-2.0 |
| `tokio-util` | 0.7.20 | MIT |
| `tower` | 0.5.3 | MIT |
| `tower-http` | 0.6.11 | MIT |
| `tower-layer` | 0.3.3 | MIT |
| `tower-service` | 0.3.3 | MIT |
| `tracing` | 0.1.45 | MIT |
| `tracing-attributes` | 0.1.32 | MIT |
| `tracing-core` | 0.1.37 | MIT |
| `tray-icon` | 0.28.0 | MIT OR Apache-2.0 |
| `try-lock` | 0.2.5 | MIT |
| `ttf-parser` | 0.25.1 | MIT OR Apache-2.0 |
| `typed-path` | 0.13.0 | MIT OR Apache-2.0 |
| `typeid` | 1.0.3 | MIT OR Apache-2.0 |
| `type-map` | 0.5.1 | MIT/Apache-2.0 |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `unicode-segmentation` | 1.14.0 | MIT OR Apache-2.0 |
| `unicode-width` | 0.2.3 | MIT OR Apache-2.0 |
| `unrar` | 0.5.8 | MIT OR Apache-2.0 |
| `unrar_sys` | 0.5.8 | MIT OR Apache-2.0 |
| `unsafe-libyaml` | 0.2.11 | MIT |
| `untrusted` | 0.9.0 | ISC |
| `ureq` | 2.12.1 | MIT OR Apache-2.0 |
| `url` | 2.5.9 | MIT OR Apache-2.0 |
| `utf_types` | 1.0.0 | Apache-2.0 OR MIT |
| `utf-8` | 0.7.6 | MIT OR Apache-2.0 |
| `utf8_iter` | 1.1.0 | Apache-2.0 OR MIT |
| `utf8parse` | 0.2.2 | Apache-2.0 OR MIT |
| `vcpkg` | 0.2.15 | MIT/Apache-2.0 |
| `version_check` | 0.9.5 | MIT/Apache-2.0 |
| `walkdir` | 2.5.1 | Unlicense/MIT |
| `want` | 0.3.2 | MIT |
| `webbrowser` | 1.2.8 | MIT OR Apache-2.0 |
| `webpki-roots` | 0.26.11 | CDLA-Permissive-2.0 |
| `webpki-roots` | 1.0.12 | CDLA-Permissive-2.0 |
| `web-time` | 1.1.0 | MIT OR Apache-2.0 |
| `weezl` | 0.1.12 | MIT OR Apache-2.0 |
| `wgpu` | 25.0.2 | MIT OR Apache-2.0 |
| `wgpu-core` | 25.0.2 | MIT OR Apache-2.0 |
| `wgpu-core-deps-windows-linux-android` | 25.0.0 | MIT OR Apache-2.0 |
| `wgpu-hal` | 25.0.2 | MIT OR Apache-2.0 |
| `wgpu-types` | 25.0.0 | MIT OR Apache-2.0 |
| `which` | 7.0.3 | MIT |
| `widestring` | 1.2.1 | MIT OR Apache-2.0 |
| `winapi` | 0.3.9 | MIT/Apache-2.0 |
| `winapi-util` | 0.1.11 | Unlicense OR MIT |
| `windows` | 0.58.0 | MIT OR Apache-2.0 |
| `windows` | 0.61.3 | MIT OR Apache-2.0 |
| `windows` | 0.62.2 | MIT OR Apache-2.0 |
| `windows_x86_64_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `windows-collections` | 0.2.0 | MIT OR Apache-2.0 |
| `windows-collections` | 0.3.2 | MIT OR Apache-2.0 |
| `windows-core` | 0.58.0 | MIT OR Apache-2.0 |
| `windows-core` | 0.61.2 | MIT OR Apache-2.0 |
| `windows-core` | 0.62.2 | MIT OR Apache-2.0 |
| `windows-future` | 0.2.1 | MIT OR Apache-2.0 |
| `windows-future` | 0.3.2 | MIT OR Apache-2.0 |
| `windows-implement` | 0.58.0 | MIT OR Apache-2.0 |
| `windows-implement` | 0.60.2 | MIT OR Apache-2.0 |
| `windows-interface` | 0.58.0 | MIT OR Apache-2.0 |
| `windows-interface` | 0.59.3 | MIT OR Apache-2.0 |
| `windows-link` | 0.1.3 | MIT OR Apache-2.0 |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 |
| `windows-numerics` | 0.2.0 | MIT OR Apache-2.0 |
| `windows-numerics` | 0.3.1 | MIT OR Apache-2.0 |
| `windows-result` | 0.2.0 | MIT OR Apache-2.0 |
| `windows-result` | 0.3.4 | MIT OR Apache-2.0 |
| `windows-result` | 0.4.1 | MIT OR Apache-2.0 |
| `windows-strings` | 0.1.0 | MIT OR Apache-2.0 |
| `windows-strings` | 0.4.2 | MIT OR Apache-2.0 |
| `windows-strings` | 0.5.1 | MIT OR Apache-2.0 |
| `windows-sys` | 0.52.0 | MIT OR Apache-2.0 |
| `windows-sys` | 0.59.0 | MIT OR Apache-2.0 |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 |
| `windows-targets` | 0.52.6 | MIT OR Apache-2.0 |
| `windows-threading` | 0.1.0 | MIT OR Apache-2.0 |
| `windows-threading` | 0.2.1 | MIT OR Apache-2.0 |
| `windows-version` | 0.1.7 | MIT OR Apache-2.0 |
| `winit` | 0.30.13 | Apache-2.0 |
| `winsafe` | 0.0.19 | MIT |
| `writeable` | 0.6.4 | Unicode-3.0 |
| `xml-rs` | 0.8.29 | MIT |
| `yoke` | 0.8.4 | Unicode-3.0 |
| `yoke-derive` | 0.8.4 | Unicode-3.0 |
| `zerocopy` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerocopy-derive` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerofrom` | 0.1.8 | Unicode-3.0 |
| `zerofrom-derive` | 0.1.8 | Unicode-3.0 |
| `zeroize` | 1.9.2 | Apache-2.0 OR MIT |
| `zeroize_derive` | 1.5.0 | Apache-2.0 OR MIT |
| `zerotrie` | 0.2.5 | Unicode-3.0 |
| `zerovec` | 0.11.9 | Unicode-3.0 |
| `zerovec-derive` | 0.11.7 | Unicode-3.0 |
| `zip` | 9.9.0 | MIT |
| `zlib-rs` | 0.6.10 | Zlib |
| `zmij` | 1.0.23 | MIT |
| `zopfli` | 0.8.4 | Apache-2.0 |
| `zune-core` | 0.5.5 | MIT OR Apache-2.0 OR Zlib |
| `zune-jpeg` | 0.5.17 | MIT OR Apache-2.0 OR Zlib |
| `zstd` | 0.14.5 | BSD-3-Clause |
| `zstd-safe` | 8.4.0 | BSD-3-Clause |
| `zstd-sys` | 2.2.0+zstd.1.6.0 | BSD-3-Clause AND BSD-2-Clause |

## Bundled assets

- `crates/app/assets/fonts/Fraunces-Display.ttf`, `Archivo-Regular.ttf`:
  variable/static typefaces under the SIL Open Font License 1.1
  (`OFL-Fraunces.txt`, `OFL-Archivo.txt` beside them).
- `crates/app/assets/fonts/DepartureMono-Regular.otf`: Departure Mono under the
  MIT License (`LICENSE-DepartureMono.txt` beside it).
- `extension/**/icons/*.png`: ObserverDL application mark generated for this
  project (MIT).
- `extension/shared/**` (mirrored into `extension/chromium/` and
  `extension/firefox/`): first-party vanilla JavaScript, HTML, and CSS with no
  third-party libraries bundled.

## On-demand programs (not bundled)

- **yt-dlp** — downloaded on explicit user request or resolved from `PATH`;
  licensed under the Unlicense (<https://github.com/yt-dlp/yt-dlp>). Not shipped
  in the installer or portable zip.
- **FFmpeg (LGPL build)** — downloaded on explicit user request or resolved from
  `PATH`; licensed under LGPL-2.1-or-later. ObserverDL runs it as a separate
  child process and does not link against it. GPL/non-free builds are rejected.
  See [SOURCE-OFFER.md](SOURCE-OFFER.md) for version/checksum recording and the
  written source offer.

## Observer OS lineage

Theme tokens, typography choices, the `--screenshot` harness conventions, and
the per-user Inno Setup / portable-zip release layout follow the same author's
MIT-licensed [Audio-Music-Converter](https://github.com/Crvzs/Audio-Music-Converter)
project and the Observer OS visual language at <https://crvzs.xyz>.
