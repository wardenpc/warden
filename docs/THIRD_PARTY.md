# Third-party notices

## Lucide icons

Warden's sidebar icons are drawn in code (`src/ui/icons.rs`) from the
geometry of these [Lucide](https://lucide.dev) icons: layout-dashboard, gauge,
chart-line, monitor, network, gamepad, cpu, history, settings-2. No icon files
are bundled; the shapes are re-drawn with egui strokes at 16 pt.

Source: https://github.com/lucide-icons/lucide (LICENSE retrieved 2026-12-12).

```
ISC License

Copyright (c) 2026 Lucide Icons and Contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

Of the icons above, `monitor` is listed by Lucide as derived from the Feather
project, which is covered by the following licence:

```
The MIT License (MIT)

Copyright (c) 2013-present Cole Bemis

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Rust libraries compiled into Warden and its setup window

Warden (`warden.exe`) and the setup window (`Warden-Setup-<version>.exe`) are
built from these crates.io libraries. Their licence texts are in each crate's
source (`LICENSE-MIT`, `LICENSE-APACHE`, etc.) at the versions below. All of
them are compatible with Warden's own licence, GPL-3.0-or-later.

| Crate | Version | Licence | Used by |
|---|---|---|---|
| eframe / egui | 0.31.1 | MIT OR Apache-2.0 | Warden, setup |
| egui_plot | 0.31.0 | MIT OR Apache-2.0 | Warden |
| csv | 1.4.0 | Unlicense OR MIT | Warden |
| serde | 1.0.230 | MIT OR Apache-2.0 | Warden (setup only indirectly, through other crates) |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | Warden |
| winreg | 0.52.0 | MIT | Warden, setup |
| windows | 0.58.0 | MIT OR Apache-2.0 | Warden |
| windows-sys | 0.59.0 | MIT OR Apache-2.0 | Warden, setup |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib | Warden, setup |
| image | 0.25.10 | MIT OR Apache-2.0 | setup (build step and runtime) |

These are the direct dependencies only. Together they pull in about 370
crates (see `Cargo.lock` and `setup/Cargo.lock`; about 145 of Warden's are
built for Windows, the rest are only used on other platforms). Most are under MIT and/or
Apache-2.0, but not all of them. Notable licences in the dependency tree:

- **Apache-2.0 only**: `winit`, the `glutin` family (`glutin`,
  `glutin_egl_sys`, `glutin_wgl_sys`; `glutin-winit` itself is MIT), the
  `ab_glyph` family (`ab_glyph`, `ab_glyph_rasterizer`), `owned_ttf_parser`,
  `gl_generator`, `khronos_api` and `accesskit_winit` (screen reader
  support, through eframe's `accesskit` feature; the other `accesskit` crates
  are MIT OR Apache-2.0).
- **Zlib**: `foldhash`.
- **Unicode-3.0**: the ICU4X crates (`icu_collections`, `icu_locale_core`,
  `icu_normalizer`, `icu_properties`, `icu_provider` and their `_data`
  crates) and their helpers (`zerovec`, `zerofrom`, `yoke`, `tinystr`,
  `litemap`, `writeable`, `zerotrie`, `potential_utf`).
- **BSL-1.0** (Boost Software License): `clipboard-win`, `error-code`.
- **ISC**: `libloading`.

To do: generate the complete licence notice for every crate in those lock
files (for example with `cargo about`) and ship it with releases.

## Fonts embedded in Warden and its setup window

egui's default fonts (crate `epaint_default_fonts` 0.31.1, licence
`(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`) are compiled into both
executables. Their licence texts are copied into [`licenses/`](../licenses/):

| Font | Licence | Text |
|---|---|---|
| Hack Regular | MIT (Hack), public domain (DejaVu changes), Bitstream Vera License | [licenses/Hack-Regular.txt](../licenses/Hack-Regular.txt) |
| Ubuntu Light | Ubuntu Font Licence 1.0 | [licenses/UFL.txt](../licenses/UFL.txt) |
| Noto Emoji Regular | SIL Open Font License 1.1 | [licenses/OFL.txt](../licenses/OFL.txt) |
| emoji-icon-font | MIT | [licenses/emoji-icon-font-mit-license.txt](../licenses/emoji-icon-font-mit-license.txt) |

## Build toolchain and installer

The executables are built with the MinGW-w64 GCC toolchain; its runtime
support code is linked statically under the GCC Runtime Library Exception,
which allows combining it with code under any licence, GPL-3.0 included.

The installer inside the setup window is made with
[Inno Setup](https://jrsoftware.org/isinfo.php), a separate program under its
own licence. It is a build tool and the installer engine it produces; it is
not part of Warden's code.

## Name and logo

The GPL covers Warden's code. It does not cover the Warden name, logo or icon
(`assets/*.png`, `installer/warden.ico`): they are not licensed for use by
forks. If you distribute a modified version, give it your own name and logo.
