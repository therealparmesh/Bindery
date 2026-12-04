FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl fonts-dejavu-core libdbus-1-3 libfontconfig1 libgl1 libgl1-mesa-dri \
    libwayland-client0 libwayland-cursor0 libxcb-render0 libxcb-shm0 libxcb1 libxkbcommon-x11-0 \
    libxkbcommon0 libvulkan1 libllvm15 libdrm2 libxcb-dri3-0 libx11-xcb1 libxcb-present0 \
    libxcb-xfixes0 libxcb-sync1 libxcb-randr0 libxshmfence1 libxcursor1 libxi6 xvfb xauth xdotool \
    && cd /tmp && apt-get download mesa-vulkan-drivers && dpkg-deb -x mesa-vulkan-drivers*.deb mesa \
    && mkdir -p /opt/software-vulkan \
    && cp mesa/usr/lib/*/libvulkan_lvp.so /opt/software-vulkan/ \
    && sed 's|"library_path": "[^"]*"|"library_path": "/opt/software-vulkan/libvulkan_lvp.so"|' \
       mesa/usr/share/vulkan/icd.d/lvp_icd*.json >/opt/software-vulkan/lvp.json \
    && rm -rf /tmp/mesa /tmp/mesa-vulkan-drivers*.deb /var/lib/apt/lists/*
ENV VK_DRIVER_FILES=/opt/software-vulkan/lvp.json VK_ICD_FILENAMES=/opt/software-vulkan/lvp.json
