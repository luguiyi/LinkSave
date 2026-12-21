.PHONY: build test fmt vet clean docker fnos

BINARY := bin/linksave-server
VERSION ?= $(shell cat build/version.txt)
LDFLAGS := -s -w -X github.com/luguiyi/linksave-server/internal/httpapi.Version=$(VERSION)

build:
	go build -trimpath -ldflags "$(LDFLAGS)" -o $(BINARY) ./cmd/linksave-server

test:
	go test ./...

fmt:
	gofmt -w cmd internal

vet:
	go vet ./...

clean:
	rm -rf bin dist

docker:
	docker build --build-arg VERSION=$(VERSION) -t linksave-server:$(VERSION) .

fnos:
	sh build/fnos/build-fnos.sh
