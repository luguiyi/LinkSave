.PHONY: build test fmt vet clean docker

BINARY := bin/linksave-server
VERSION ?= 0.1.0

build:
	go build -trimpath -ldflags "-s -w" -o $(BINARY) ./cmd/linksave-server

test:
	go test ./...

fmt:
	gofmt -w cmd internal

vet:
	go vet ./...

clean:
	rm -rf bin dist

docker:
	docker build -t linksave-server:$(VERSION) .
