FROM golang:1.22-alpine AS build
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY cmd ./cmd
COPY internal ./internal
RUN CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" -o /out/linksave-server ./cmd/linksave-server

FROM alpine:3.20
RUN adduser -D -H -u 10001 linksave && mkdir -p /data && chown linksave:linksave /data
COPY --from=build /out/linksave-server /usr/local/bin/linksave-server
USER linksave
EXPOSE 8788
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/linksave-server", "-listen", "0.0.0.0:8788", "-root", "/data", "-index", "/data/linksave-server.sqlite"]

# The container listens on 0.0.0.0 so a published port works, and therefore
# refuses to start until LINKSAVE_SERVER_USERNAME/PASSWORD or
# LINKSAVE_SERVER_USERS_DB is supplied (or anonymous access is explicitly
# enabled with LINKSAVE_SERVER_ALLOW_ANONYMOUS=true).
