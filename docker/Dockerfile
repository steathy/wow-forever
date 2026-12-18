# syntax=docker/dockerfile:1.7
# ForeverCore (WoW Forever server) in one image: worldserver, bnetserver, the map extractors and our entrypoint.
# Built by scripts/build-local.sh and .github/workflows/release.yml with the arguments of scripts/resolve-upstream.sh.
ARG UBUNTU_VERSION=24.04

############################ build ############################
FROM ubuntu:${UBUNTU_VERSION} AS build
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates git cmake make gcc g++ clang ccache \
      libmysqlclient-dev libssl-dev libbz2-dev libreadline-dev libncurses-dev libboost-all-dev \
    && rm -rf /var/lib/apt/lists/*
ARG FOREVER_REF
RUN test -n "${FOREVER_REF}" \
    && git clone --depth 1 --branch "${FOREVER_REF}" https://github.com/Karrz1/ForeverCore.git /src/TrinityCore
WORKDIR /src/TrinityCore
# CascLib opens CASC files O_RDWR on Linux, which fails on the read-only client mount; fall back to O_RDONLY (blairham).
RUN sed -i 's|handle = open(szFileName, oflag \| O_LARGEFILE);|handle = open(szFileName, oflag \| O_LARGEFILE);\n        if(handle == -1 \&\& oflag == O_RDWR \&\& (errno == EROFS \|\| errno == EACCES))\n            handle = open(szFileName, O_RDONLY \| O_LARGEFILE);|' \
      dep/CascLib/src/common/FileStream.cpp \
    && grep -q "errno == EROFS" dep/CascLib/src/common/FileStream.cpp
ARG BUILD_JOBS=4
ENV CCACHE_DIR=/root/.ccache CCACHE_MAXSIZE=5G
RUN --mount=type=cache,id=ccache,target=/root/.ccache \
    cmake -S . -B build \
      -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/opt/trinitycore \
      -DTOOLS=1 -DWITH_WARNINGS=0 -DWITHOUT_GIT=1 -DBUILD_PLAYERBOT_V2=1 \
      -DCMAKE_C_COMPILER_LAUNCHER=ccache -DCMAKE_CXX_COMPILER_LAUNCHER=ccache \
    && cmake --build build -j"${BUILD_JOBS}" \
    && cmake --install build \
    && ccache -s
# The bot module's required migration and the columns it adds (worldserver health, design §7.4).
RUN set -eu; \
    n=$(sed -n -E 's/.*kRequiredCharactersMigration *= *([0-9]+);.*/\1/p' src/modules/PlayerbotV2/PlayerbotV2.cpp); \
    test -n "$n"; \
    f=$(ls sql/playerbot_v2/"$(printf '%04d' "$n")"_*.sql); \
    cols=$(grep -oiE 'ADD COLUMN +`?[A-Za-z0-9_]+' "$f" | sed -E 's/.* +`?//' | sort -u); \
    test -n "$cols"; \
    { echo "# migration $n ($(basename "$f"))"; echo "$cols"; } > /opt/trinitycore/bot-required.txt; \
    cat /opt/trinitycore/bot-required.txt
# Upstream installs a default bnetserver certificate and private key; the stack uses its own (/certs), so the image
# ships neither (removed here, before the runtime stage copies /opt/trinitycore, so no published layer has them).
RUN rm -f /opt/trinitycore/bin/bnetserver.cert.pem /opt/trinitycore/bin/bnetserver.key.pem

############################ database release ############################
FROM ubuntu:${UBUNTU_VERSION} AS tdb
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl p7zip-full \
    && rm -rf /var/lib/apt/lists/*
ARG TDB_URL
ARG TDB_SHA256
ARG TDB_WORLD_FILE
ARG TDB_HOTFIXES_FILE
WORKDIR /tdb
RUN set -eu; \
    test -n "${TDB_URL}"; test -n "${TDB_SHA256}"; test -n "${TDB_WORLD_FILE}"; test -n "${TDB_HOTFIXES_FILE}"; \
    curl -fL --retry 3 -o tdb.7z "${TDB_URL}"; \
    echo "${TDB_SHA256}  tdb.7z" | sha256sum -c -; \
    7z e -y tdb.7z '*.sql' -r >/dev/null; \
    rm tdb.7z; \
    sed -i -E 's#/\*!50013 DEFINER=`[^`]*`@`[^`]*` SQL SECURITY DEFINER \*/##' ./*.sql; \
    if grep -l 'DEFINER=' ./*.sql; then echo "DEFINER clauses left in the TDB" >&2; exit 1; fi; \
    test -f "${TDB_WORLD_FILE}"; \
    test -f "${TDB_HOTFIXES_FILE}"; \
    ls -la

############################ runtime ############################
FROM ubuntu:${UBUNTU_VERSION}
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates tzdata gzip mysql-client \
      libmysqlclient21 libssl3t64 libbz2-1.0 libreadline8t64 libncurses6 \
      libboost-filesystem1.83.0 libboost-program-options1.83.0 libboost-regex1.83.0 \
      libboost-locale1.83.0 libboost-thread1.83.0 libboost-iostreams1.83.0 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 99 --gid 100 --no-create-home --home-dir /opt/trinitycore --shell /usr/sbin/nologin forever
ENV LD_LIBRARY_PATH=/opt/trinitycore/lib PATH=/opt/trinitycore/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
COPY --from=build /opt/trinitycore /opt/trinitycore
COPY --from=build /src/TrinityCore/sql /src/TrinityCore/sql
COPY --from=build /src/TrinityCore/src/modules/PlayerbotV2/Addon /opt/trinitycore/addons
COPY --from=tdb /tdb/ /opt/trinitycore/bin/
COPY docker/entrypoint.sh docker/extract.sh /opt/forever/
COPY docker/lib/ /opt/forever/lib/
COPY LICENSE NOTICE /opt/forever/
ARG CLIENT_BUILDS
RUN set -eu; \
    test -n "${CLIENT_BUILDS}"; \
    echo "${CLIENT_BUILDS}" | tr ',' '\n' > /opt/trinitycore/client-builds.txt; \
    mkdir -p /run/forever /shared/ready /backups /certs /overrides /data /opt/trinitycore/logs /opt/trinitycore/data; \
    chown 99:100 /run/forever /shared/ready /backups /opt/trinitycore/logs /src/TrinityCore/sql/custom/auth; \
    chmod 0755 /shared /shared/ready; \
    chmod 0755 /opt/forever/entrypoint.sh /opt/forever/extract.sh /opt/forever/lib/*.sh; \
    worldserver --version
ARG FOREVER_REF
ARG FOREVER_VERSION
ARG OUR_SHA
ENV FOREVER_REF=${FOREVER_REF} FOREVER_VERSION=${FOREVER_VERSION}
LABEL org.opencontainers.image.source="https://github.com/steathy/wow-forever" \
      org.opencontainers.image.revision="${OUR_SHA}" \
      org.opencontainers.image.version="${FOREVER_VERSION}" \
      org.opencontainers.image.licenses="GPL-2.0-or-later" \
      org.opencontainers.image.title="forevercore" \
      io.github.steathy.forevercore.upstream="https://github.com/Karrz1/ForeverCore/tree/${FOREVER_REF}"
USER 99:100
WORKDIR /opt/trinitycore/bin
ENTRYPOINT ["/opt/forever/entrypoint.sh"]
CMD ["worldserver"]
