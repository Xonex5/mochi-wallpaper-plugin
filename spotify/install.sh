#!/usr/bin/env bash
# Builds skwd-wall-vk from liixini/skwd-paper with skwd-paper.patch, installs
# it in ~/.local/lib/skwd-paper-local, and sets up the album art helper and
# the systemd units. Run it again after each skwd-paper-bin update.
#
#   SKWD_PAPER_TAG       the skwd-paper tag to build (default v1.0.0-beta.29)
#   SKWD_MEDIA_PLAYERS   MPRIS players media scenes show first
#                        (default spotifast,spotify)
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
tag=${SKWD_PAPER_TAG:-v1.0.0-beta.29}
players=${SKWD_MEDIA_PLAYERS:-spotifast,spotify}
src=${XDG_CACHE_HOME:-$HOME/.cache}/skwd-paper-src
lib=$HOME/.local/lib/skwd-paper-local
units=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user

case $players in
'' | *[!A-Za-z0-9._,-]*)
    echo "install.sh: SKWD_MEDIA_PLAYERS=$players isn't a comma-separated list of player names" >&2
    exit 1
    ;;
esac

for cmd in git cargo nasm curl playerctl sha256sum; do
    command -v "$cmd" >/dev/null || { echo "install.sh: $cmd is missing" >&2; exit 1; }
done
# skwd-wall-vk's build reads the Vulkan headers (vulkan-headers on Arch).
headers=no
for include in ${VULKAN_SDK:+"$VULKAN_SDK/include"} /usr/include /usr/local/include; do
    [ -f "$include/vulkan/vulkan_core.h" ] && headers=yes
done
if [ "$headers" = no ]; then
    echo "install.sh: the Vulkan headers are missing (vulkan/vulkan_core.h); install vulkan-headers" >&2
    exit 1
fi

# pacman's 1.0.0_beta.29-1 is the tag v1.0.0-beta.29.
installed=$(pacman -Q skwd-paper-bin 2>/dev/null | awk '{print $2}' || true)
upstream="v${installed%-*}"
if [ -n "$installed" ] && [ "${upstream/_/-}" != "$tag" ]; then
    echo "install.sh: skwd-paper-bin is $installed but this builds $tag." >&2
    echo "Set SKWD_PAPER_TAG to the matching tag if the patch applies to it." >&2
fi

if [ -d "$src/.git" ]; then
    git -C "$src" fetch -q --depth 1 origin tag "$tag"
    git -C "$src" checkout -q --force "$tag"
else
    git clone -q --depth 1 --branch "$tag" https://github.com/liixini/skwd-paper "$src"
fi
git -C "$src" apply "$here/skwd-paper.patch"

echo "Building skwd-wall-vk $tag (needs vulkan-headers and nasm)"
(cd "$src" && cargo build --release --locked -p skwd-wall-vk)

install -Dm755 "$src/target/release/skwd-wall-vk" "$lib/skwd-wall-vk"
install -Dm644 "$here/skwd-paper.patch" "$lib/patches.diff"
install -Dm755 "$here/skwd-media-art" "$HOME/.local/bin/skwd-media-art"
# The helper downloads covers for the same players the renderer puts first.
mkdir -p "$units"
sed "s/^Environment=SKWD_MEDIA_PLAYERS=.*/Environment=SKWD_MEDIA_PLAYERS=$players/" \
    "$here/skwd-media-art.service" >"$units/skwd-media-art.service"
mkdir -p "$units/skwd-walld.service.d"
cat > "$units/skwd-walld.service.d/local-renderer.conf" <<EOF
# Patched skwd-wall-vk ($tag, shader fixes, album art cache, player priority).
# Delete this file to go back to /usr/bin/skwd-wall-vk.
[Service]
Environment=SKWD_WALL_PAPER_VK=%h/.local/lib/skwd-paper-local/skwd-wall-vk
# Media scenes show these players first, playing or paused, before any other.
Environment=SKWD_MEDIA_PLAYERS=$players
EOF

systemctl --user daemon-reload
systemctl --user enable skwd-media-art.service
# Restarted, not only started, so a running helper takes the new list.
systemctl --user restart skwd-media-art.service
systemctl --user restart skwd-walld.service
echo "Done: skwd-walld now runs $lib/skwd-wall-vk"
