# LGPL FFmpeg source offer

ObserverDL itself is MIT licensed (see [LICENSE](LICENSE)). ObserverDL **does
not bundle** `ffmpeg.exe` in its repository, installer, or portable zip.
Instead, the application can download an unmodified official **LGPL** FFmpeg
Windows build on explicit user request (Settings -> Install Media Tools) after
verifying its SHA-256 checksum against the signed release manifest, and runs it
as a separate child process it does not link against.

FFmpeg is licensed under the **GNU Lesser General Public License, version 2.1 or
later** (LGPL-2.1-or-later). The full license text is available at
<https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html>.

## Which build is used

Every signed release manifest published on
[ObserverDL GitHub Releases](https://github.com/Crvzs/ObserverDL/releases)
records the exact on-demand media-tool artifacts:

- the FFmpeg version string and pinned release URL,
- the SHA-256 checksum of the archive/binary,
- the license field (required to be `LGPL-2.1-or-later`).

ObserverDL rejects any FFmpeg artifact whose manifest license is not LGPL and
refuses GPL or non-free builds.

## Where the corresponding source is

The FFmpeg binary is built from the FFmpeg project's own source tree at the
revision named in its version string. The Windows build recipes are published
at [FFmpeg-Builds](https://github.com/FFmpeg-Builds/FFmpeg-Builds), and upstream
source releases are published at
[ffmpeg.org/download.html#get-sources](https://ffmpeg.org/download.html#get-sources).

At the time a release manifest pins a specific FFmpeg build, the same release
page records the exact archive URL and SHA-256 so the binary can be reproduced
from the upstream source and build recipes.

## Written offer

For three years from the release date of a version, the distributor of
ObserverDL will provide the complete corresponding source code for any
on-demand LGPL FFmpeg binary referenced by that version's signed release
manifest, on request, for no more than the cost of physically performing the
source distribution.

Open an issue at
[github.com/Crvzs/ObserverDL/issues](https://github.com/Crvzs/ObserverDL/issues)
and name the ObserverDL release version and FFmpeg version.

No warranty is given for FFmpeg beyond what its own license states.
