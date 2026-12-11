# Third-party notices

K-tune itself is licensed under the GNU General Public License v3.0 (see `LICENSE`).
The release packages also contain the following separately licensed components,
which are loaded / executed at runtime as separate programs or libraries.

| Component | Files in release | License | Source |
|---|---|---|---|
| mpv (libmpv), Windows build by shinchiro | `lib/libmpv-2.dll` | GPL (mpv is GPLv2+ / LGPLv2.1+; this build includes GPL components) | https://github.com/mpv-player/mpv , https://github.com/shinchiro/mpv-winbuild-cmake |
| mpv (libmpv) and its libraries (FFmpeg etc.), macOS build: libmpv compiled by the K-tune workflow against conda-forge packages | `K-tune.app/Contents/Frameworks/` | GPL (mpv GPLv2+ / LGPLv2.1+, FFmpeg and other libraries under their own licenses) | https://github.com/mpv-player/mpv , https://conda-forge.org |
| Deno (macOS only) | `K-tune.app/Contents/Resources/deno/` | MIT (see `LICENSE.md` there) | https://github.com/denoland/deno |
| yt-dlp (onedir build, bundles a Python runtime and libraries) | `lib/yt-dlp/` (Windows / Linux), `K-tune.app/Contents/Resources/yt-dlp/` (macOS) | The Unlicense (bundled components under their own licenses, see `lib/yt-dlp/_internal`) | https://github.com/yt-dlp/yt-dlp |
| Slint | statically linked | GPL-3.0 (Slint is also available under the Slint Royalty-free and commercial licenses) | https://github.com/slint-ui/slint |

Rust crate dependencies (statically linked) are listed in `Cargo.lock`; they are
under permissive licenses (MIT / Apache-2.0 / BSD / Zlib etc.).

The source code corresponding to the bundled mpv build is available from the links above
(the exact build is identified by the version string inside `libmpv-2.dll`).

K-tune is an unofficial client and is not affiliated with, endorsed by, or sponsored by
YouTube or Google.
