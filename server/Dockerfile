# Build on the native builder platform and cross-compile to the target platform
# requested by BuildKit (linux/amd64, linux/arm64, ...).
FROM --platform=$BUILDPLATFORM golang:1.22-alpine AS build
WORKDIR /src
ARG VERSION
ARG GOPROXY=https://proxy.golang.org,direct
ARG TARGETOS
ARG TARGETARCH
RUN test -n "${VERSION}" || { echo "VERSION build-arg is required (see server/build/version.txt)" >&2; exit 1; }
COPY go.mod go.sum ./
RUN go mod download
COPY cmd ./cmd
COPY internal ./internal
RUN CGO_ENABLED=0 GOOS="${TARGETOS}" GOARCH="${TARGETARCH}" \
    go build -trimpath \
      -ldflags "-s -w -X github.com/luguiyi/linksave-server/internal/httpapi.Version=${VERSION}" \
      -o /out/linksave-server ./cmd/linksave-server

FROM alpine:3.20
ARG VERSION
RUN apk add --no-cache ca-certificates \
    && adduser -D -H -u 10001 linksave \
    && mkdir -p /data \
    && chown linksave:linksave /data
LABEL org.opencontainers.image.title="linksave-server" \
      org.opencontainers.image.description="Self-hosted HTTP backend and web console for LinkSave save sync" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.source="https://github.com/luguiyi/LinkSave" \
      org.opencontainers.image.licenses="GPL-3.0-or-later"
COPY --from=build /out/linksave-server /usr/local/bin/linksave-server
USER linksave
EXPOSE 8788
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/linksave-server", "-listen", "0.0.0.0:8788", "-root", "/data/root", "-index", "/data/linksave-server.sqlite"]

# The container listens on 0.0.0.0 so a published port works, and therefore
# refuses to start until LINKSAVE_SERVER_USERNAME/PASSWORD or
# LINKSAVE_SERVER_USERS_DB is supplied (or anonymous access is explicitly
# enabled with LINKSAVE_SERVER_ALLOW_ANONYMOUS=true). The storage root lives in
# /data/root so the server's derived libraries config (parent of -root), users
# database and SQLite index all stay inside the writable /data volume.
