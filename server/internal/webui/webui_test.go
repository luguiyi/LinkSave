package webui

import (
	"strings"
	"testing"
)

func TestIndexIsEmbedded(t *testing.T) {
	html := string(Index())
	if !strings.Contains(html, "LinkSave") {
		t.Fatal("index.html does not mention LinkSave")
	}
	if !strings.Contains(html, "/assets/app.css") || !strings.Contains(html, "/assets/app.js") {
		t.Fatal("index.html does not reference the embedded assets")
	}
}

func TestAssetsHaveContentTypesAndRejectTraversal(t *testing.T) {
	cases := map[string]string{
		"app.css":     "text/css",
		"app.js":      "text/javascript",
		"favicon.svg": "image/svg+xml",
	}
	for name, want := range cases {
		data, contentType, ok := Asset(name)
		if !ok || len(data) == 0 {
			t.Fatalf("%s missing", name)
		}
		if !strings.Contains(contentType, want) {
			t.Fatalf("%s content type = %q, want %q", name, contentType, want)
		}
	}

	for _, name := range []string{"", "..", "../index.html", `..\index.html`, "missing.js"} {
		if _, _, ok := Asset(name); ok {
			t.Fatalf("Asset(%q) should be rejected", name)
		}
	}
}
