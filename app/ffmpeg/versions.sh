# Pinned inputs of the FFmpeg build. Sourced by build.sh and by .github/workflows/ffmpeg.yml.
# Only the commit hashes are trusted: tags are labels, and build.sh refuses any other commit.
# Several URLs can be listed (space separated); they are tried in order.

# n9.1 resolves to this commit (git ls-remote gave tag object 9d106a4c..., peeled below).
FFMPEG_VERSION=n9.1
FFMPEG_COMMIT=74e4393595cf2b5857f0da925c4e0dd74ea306e5
FFMPEG_URLS="https://git.ffmpeg.org/ffmpeg.git https://github.com/FFmpeg/FFmpeg.git"

# Tip of the `stable` branch at the time of pinning.
X264_COMMIT=b35605ace3ddf7c1a5d67a2eb553f034aef41d55
X264_URLS="https://code.videolan.org/videolan/x264.git"

# Headers only; NVENC is loaded from the NVIDIA driver at run time. n13.0.19.1 needs about driver 570 or
# newer. Do not move to n13.1.x: those headers ask for a newer driver than many players have, and
# encoding would fail on them with "driver does not support the required nvenc API version".
NVCH_VERSION=n13.0.19.1
NVCH_COMMIT=88fee5c37318c991a8762d423530f91681e32e3a
NVCH_URLS="https://git.videolan.org/git/ffmpeg/nv-codec-headers.git https://github.com/FFmpeg/nv-codec-headers.git"
