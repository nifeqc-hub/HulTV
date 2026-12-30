# Android FFmpeg source and license

The optional Android decoder dynamically links FFmpeg n7.1.1 under the GNU
Lesser General Public License version 2.1. See
[the full license](FFmpeg-LGPL-2.1-LICENSE.txt).

The complete unmodified corresponding FFmpeg source is included as
[FFmpeg-n7.1.1.tar.gz](source/FFmpeg-n7.1.1.tar.gz). Its SHA-256 is
`f117507dc501f2a6c11f9241d8d0c3213846cfad91764361af37befd6b6c523d`.
The same source is available at the
[upstream tag archive](https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/refs/tags/n7.1.1).

[The build script](../scripts/build-ffmpeg.sh) records all configure options
for both ABIs. It builds shared libraries with GPL and nonfree components
disabled. [The JNI bridge](jni/tve_ffmpeg_dec.c) is distributed with the
TVEngine source. Each ABI contains `libavcodec.so`, `libavutil.so`,
`libswresample.so`, `libswscale.so`, and `libtve_ffmpeg_dec.so`.

Users can modify FFmpeg, rebuild the shared libraries and replace the matching
ABI's libraries before rebuilding the app or library. This license permits
reverse engineering for debugging modifications to the LGPL components.
Redistributors of binaries should carry the license and notices and provide
access to the corresponding source and build instructions alongside downloads.
See the [FFmpeg distribution checklist](https://ffmpeg.org/legal.html).
