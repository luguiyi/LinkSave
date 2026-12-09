// Package webui embeds the linksave-server management page.
//
// The HTML, CSS, JavaScript and favicon are compiled into the Go binary with
// //go:embed, so a deployment is still a single executable with no runtime
// asset directory. This is the Go equivalent of linkSlot's include_str!.
package webui

import (
	"embed"
	"io/fs"
	"strings"
)

//go:embed assets
var embedded embed.FS

var assets fs.FS

func init() {
	sub, err := fs.Sub(embedded, "assets")
	if err != nil {
		panic(err)
	}
	assets = sub
}

var contentTypes = map[string]string{
	".html": "text/html; charset=utf-8",
	".css":  "text/css; charset=utf-8",
	".js":   "text/javascript; charset=utf-8",
	".svg":  "image/svg+xml",
	".json": "application/json; charset=utf-8",
	".png":  "image/png",
	".ico":  "image/x-icon",
}

// Index returns the embedded single-page application entry point.
func Index() []byte {
	data, err := fs.ReadFile(assets, "index.html")
	if err != nil {
		panic(err)
	}
	return data
}

// Asset returns one embedded asset by file name (for example "app.js").
func Asset(name string) ([]byte, string, bool) {
	name = strings.TrimSpace(strings.TrimPrefix(name, "/"))
	if name == "" || strings.Contains(name, "..") || strings.ContainsAny(name, `\`) {
		return nil, "", false
	}
	data, err := fs.ReadFile(assets, name)
	if err != nil {
		return nil, "", false
	}
	contentType := "application/octet-stream"
	if ext := pathExt(name); ext != "" {
		if value, ok := contentTypes[ext]; ok {
			contentType = value
		}
	}
	return data, contentType, true
}

func pathExt(name string) string {
	index := strings.LastIndex(name, ".")
	if index < 0 {
		return ""
	}
	return strings.ToLower(name[index:])
}
