//go:build ignore

// stamp-manifest.go — write build/version.txt into an assembled fnOS manifest.
//
// The manifest contains UTF-8 Chinese text; cmd.exe would mangle it if a .bat
// script edited the file with a console code page. This helper only replaces
// the version line and leaves every other byte untouched.
//
// Usage (from server/):
//
//	go run build/fnos/stamp-manifest.go dist/fnos/linksave/manifest
package main

import (
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

const versionFileRel = "build/version.txt"

var versionRe = regexp.MustCompile(`^[0-9][0-9A-Za-z.\-+]*$`)

var versionLineRe = regexp.MustCompile(`^\s*version\s*=`)

func fail(format string, args ...any) {
	fmt.Fprintf(os.Stderr, format+"\n", args...)
	os.Exit(1)
}

func readVersion() string {
	raw, err := os.ReadFile(versionFileRel)
	if err != nil {
		fail("读不到 %s：%v", versionFileRel, err)
	}
	version := strings.TrimPrefix(strings.TrimSpace(string(raw)), "v")
	if version == "" {
		fail("%s 是空的", versionFileRel)
	}
	if !versionRe.MatchString(version) {
		fail("%s 里的版本号 %q 不合法：要以数字开头，只能含数字、字母和 . - +", versionFileRel, version)
	}
	return version
}

func stamp(content, version string) (string, bool) {
	lines := strings.Split(content, "\n")
	for i, line := range lines {
		if !versionLineRe.MatchString(line) {
			continue
		}
		eq := strings.Index(line, "=")
		if eq < 0 {
			continue
		}
		cr := ""
		if strings.HasSuffix(line, "\r") {
			cr = "\r"
		}
		lines[i] = line[:eq+1] + " " + version + cr
		return strings.Join(lines, "\n"), true
	}
	return content, false
}

func main() {
	if len(os.Args) < 2 {
		fail("用法: go run build/fnos/stamp-manifest.go <manifest 路径>")
	}
	path := os.Args[1]
	version := readVersion()
	raw, err := os.ReadFile(path)
	if err != nil {
		fail("读不到 %s：%v", path, err)
	}
	out, ok := stamp(string(raw), version)
	if !ok {
		fail("%s 里没有 version = ... 这一行", path)
	}
	info, err := os.Stat(path)
	if err != nil {
		fail("stat %s：%v", path, err)
	}
	if err := os.WriteFile(path, []byte(out), info.Mode()); err != nil {
		fail("写回 %s：%v", path, err)
	}
	fmt.Printf("已把 %s 的版本号写成 %s（来自 %s）\n", filepath.ToSlash(path), version, versionFileRel)
}
