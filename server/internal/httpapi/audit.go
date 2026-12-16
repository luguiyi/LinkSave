package httpapi

import (
	"encoding/json"
	"net/http"
	"path"
	"sort"
	"strconv"
	"strings"
)

func (s *Server) handleWebAudit(w http.ResponseWriter, r *http.Request, backend *webBackendState) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		methodNotAllowed(w, "GET, HEAD")
		return
	}
	limit := 100
	if rawLimit := strings.TrimSpace(r.URL.Query().Get("limit")); rawLimit != "" {
		parsed, err := strconv.Atoi(rawLimit)
		if err != nil || parsed <= 0 || parsed > 1000 {
			writeError(w, http.StatusBadRequest, "bad_request", "limit must be between 1 and 1000")
			return
		}
		limit = parsed
	}
	entries, listErr := backend.cfg.Backend.List(auditRoot)
	if listErr != nil {
		if listErr.Status == http.StatusNotFound {
			writeJSON(w, http.StatusOK, map[string]any{"ok": true, "backend": backend.cfg.ID, "entries": []any{}})
			return
		}
		writeStoreError(w, listErr)
		return
	}
	type auditEntry struct {
		id   string
		raw  []byte
		when string
	}
	events := make([]auditEntry, 0, len(entries))
	for _, entry := range entries {
		if entry.IsDir || !strings.HasSuffix(entry.Name, ".json") {
			continue
		}
		raw, getErr := backend.cfg.Backend.Get(path.Join(auditRoot, entry.Name))
		if getErr != nil {
			continue
		}
		var envelope struct {
			CreatedAt string `json:"created_at"`
			ID        string `json:"id"`
		}
		if json.Unmarshal(raw, &envelope) != nil {
			continue
		}
		if envelope.ID == "" {
			envelope.ID = strings.TrimSuffix(entry.Name, ".json")
		}
		events = append(events, auditEntry{id: envelope.ID, raw: raw, when: envelope.CreatedAt})
	}
	sort.Slice(events, func(i, j int) bool {
		if events[i].when != events[j].when {
			return events[i].when > events[j].when
		}
		return events[i].id > events[j].id
	})
	if len(events) > limit {
		events = events[:limit]
	}
	out := make([]map[string]any, 0, len(events))
	for _, event := range events {
		var item map[string]any
		if json.Unmarshal(event.raw, &item) == nil && item != nil {
			out = append(out, item)
		}
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok": true, "backend": backend.cfg.ID, "entries": out, "limit": limit,
	})
}
