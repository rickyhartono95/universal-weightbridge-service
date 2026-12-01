package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

// A LAN client may READ a weight. Writing is a different permission: a capture turns a reading into a
// ticket, and a config write decides what the scale means. With no password set, only the machine the
// agent runs on may write — otherwise turning on `allow_lan_read` would hand every laptop in the
// office the ability to invent tickets.
func TestWritesAreLocalUntilAPasswordExists(t *testing.T) {
	cfg := DefaultConfig()
	cfg.Source.Type = "sim"
	cfg.Capture.AllowSimulated = true // so a refusal here is about permission, not about the simulator

	proto := normalized(t, PresetProtocol("toledo_continuous"))
	stats := &Stats{}
	hub := NewHub(cfg, proto, stats, testLogger())
	sessions := NewSessions(time.Hour)

	applied := 0
	srv := NewServer(hub, stats, sessions, nil, nil, nil, func(Config) error { applied++; return nil }, "test.json", "test", testLogger())
	handler := srv.Handler()

	hub.Ingest(proto.SimFrame(12400, true)) // a stable reading is available

	capture := func(from string, token string) *httptest.ResponseRecorder {
		body := strings.NewReader(`{"request_id":"r1"}`)
		req := httptest.NewRequest(http.MethodPost, "/capture", body)
		req.Header.Set("Content-Type", "application/json")
		if token != "" {
			req.Header.Set("Authorization", "Bearer "+token)
		}
		req.RemoteAddr = from
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, req)
		return rec
	}

	putConfig := func(from string) *httptest.ResponseRecorder {
		payload, err := json.Marshal(cfg)
		if err != nil {
			t.Fatalf("marshal config: %v", err)
		}
		req := httptest.NewRequest(http.MethodPut, "/config", strings.NewReader(string(payload)))
		req.Header.Set("Content-Type", "application/json")
		req.RemoteAddr = from
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, req)
		return rec
	}

	// No password: the station may write, the LAN may not.
	if rec := capture("10.1.2.3:5555", ""); rec.Code != http.StatusForbidden {
		t.Errorf("capture from the LAN without a password: got %d, want 403 (body %s)", rec.Code, rec.Body)
	}
	if rec := putConfig("10.1.2.3:5555"); rec.Code != http.StatusForbidden {
		t.Errorf("config write from the LAN without a password: got %d, want 403", rec.Code)
	}
	if rec := capture("127.0.0.1:5555", ""); rec.Code != http.StatusOK {
		t.Errorf("capture from the station: got %d, want 200 (body %s)", rec.Code, rec.Body)
	}
	if rec := putConfig("127.0.0.1:5555"); rec.Code != http.StatusOK {
		t.Errorf("config write from the station: got %d, want 200 (body %s)", rec.Code, rec.Body)
	}
	if applied == 0 {
		t.Error("the accepted config write never reached apply()")
	}

	// With a password, the token is the permission: the LAN may write once it signs in, and may not
	// before.
	hash, err := hashPassword("timbangan-2026")
	if err != nil {
		t.Fatalf("hash: %v", err)
	}
	withPassword := cfg
	withPassword.Security.ConfigPasswordHash = hash
	hub.Configure(withPassword, proto)

	if rec := capture("10.1.2.3:5555", ""); rec.Code != http.StatusUnauthorized {
		t.Errorf("capture from the LAN with a password but no token: got %d, want 401", rec.Code)
	}
	token, _ := sessions.Issue()
	if rec := capture("10.1.2.3:5555", token); rec.Code != http.StatusOK {
		t.Errorf("capture from the LAN with a valid token: got %d, want 200 (body %s)", rec.Code, rec.Body)
	}
}

// Reads must stay open whatever the write rules say: that is the whole point of serving the number.
func TestReadsStayOpenWithAPassword(t *testing.T) {
	cfg := DefaultConfig()
	cfg.Source.Type = "sim"
	hash, err := hashPassword("timbangan-2026")
	if err != nil {
		t.Fatalf("hash: %v", err)
	}
	cfg.Security.ConfigPasswordHash = hash

	proto := normalized(t, PresetProtocol("toledo_continuous"))
	stats := &Stats{}
	hub := NewHub(cfg, proto, stats, testLogger())
	hub.Ingest(proto.SimFrame(12400, true))
	srv := NewServer(hub, stats, NewSessions(time.Hour), nil, nil, nil, func(Config) error { return nil }, "test.json", "test", testLogger())

	for _, path := range []string{"/health", "/current", "/frames?limit=1"} {
		req := httptest.NewRequest(http.MethodGet, path, nil)
		req.RemoteAddr = "10.1.2.3:5555"
		rec := httptest.NewRecorder()
		srv.Handler().ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Errorf("%s from the LAN with a password: got %d, want 200", path, rec.Code)
		}
	}
}
