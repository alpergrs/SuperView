# Third-party software shipped with SuperView

## libmpv (`libmpv-2.dll`)

Video playback uses libmpv, the library of the mpv media player, together with the FFmpeg
libraries built into it. The file comes from the Windows builds published at
<https://github.com/shinchiro/mpv-winbuild-cmake>.

- mpv: <https://mpv.io>, source code at <https://github.com/mpv-player/mpv>
- FFmpeg: <https://ffmpeg.org>, source code at <https://git.ffmpeg.org/ffmpeg.git>

These builds are licensed under the GNU General Public License, version 3 or later
(<https://www.gnu.org/licenses/gpl-3.0.html>), because of some of the libraries they include.
Their complete source code, and the scripts that built them, are available from the links
above.

SuperView's own code is under the MIT license (see `LICENSE`). SuperView loads libmpv only
when a video is played, and runs without it; videos then cannot be played.
