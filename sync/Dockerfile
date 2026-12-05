# SPDX-FileCopyrightText: 2026 Cubeyond
# SPDX-License-Identifier: AGPL-3.0-or-later

# Keep the source revision from rclone v1.77.0-beta.10826, including Mainland China support.
FROM golang:1.27-bookworm AS rclone
WORKDIR /src
RUN curl --fail --silent --show-error --location --retry 3 \
      https://codeload.github.com/rclone/rclone/tar.gz/c0cef5e872f937727c89bfab71d6be11480f4d40 -o /tmp/rclone.tar.gz \
    && printf '%s  %s\n' e9e9899508a7ed62cf29367a3b934170bf0691a8f6c34af848d5a57025982234 /tmp/rclone.tar.gz | sha256sum --check \
    && tar -xzf /tmp/rclone.tar.gz --strip-components=1
COPY sync/rclone-user-album-pagination.patch /tmp/rclone.patch
COPY sync/rclone-asset-identity.patch /tmp/asset-identity.patch
COPY sync/rclone-main.go /tmp/rclone-main.go
RUN git apply --unidiff-zero /tmp/rclone.patch \
    && git apply --unidiff-zero /tmp/asset-identity.patch \
    && go test ./backend/iclouddrive/api -run TestMoriUserAlbumPagination \
    && CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /usr/local/bin/rclone /tmp/rclone-main.go

FROM debian:bookworm-slim
# The Bookworm decoder rejects newer iPhone HEIC auxiliary-image references.
RUN printf '%s\n' 'deb http://deb.debian.org/debian bookworm-backports main' > /etc/apt/sources.list.d/heif-backports.list \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates ffmpeg libheif1/bookworm-backports libvips-tools python3 tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 700 -o 10001 -g 10001 /icloud \
    && install -m 600 -o 10001 -g 10001 /dev/null /icloud/.worker-volume
COPY --from=rclone /usr/local/bin/rclone /usr/local/bin/rclone
COPY --from=rclone /src/COPYING /usr/share/licenses/mori/rclone.txt
COPY sync/icloud.py /usr/local/lib/mori/icloud.py
COPY LICENSE NOTICE /usr/share/licenses/mori/
USER 10001:10001
ENTRYPOINT ["python3", "-u", "/usr/local/lib/mori/icloud.py"]
