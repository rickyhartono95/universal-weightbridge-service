package main

import (
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"runtime"
	"strings"
	"time"

	"log/slog"
)

// Server is the HTTP half: it answers what the readings are and refuses what should not happen.
//
// The split it enforces is the one from the brief: READING is open (any screen on this machine, and
// on the LAN if the operator asked for that), while WRITING — config, tare, zero, password — is
// loopback-only by default and password-gated once a password exists.
type Server struct {
	hub        *Hub
	stats      *Stats
	sessions   *Sessions
	sim        func() *SimSource
	src        func() Source
	wd         func() WatchdogState
	apply      func(Config) error
	configPath string
	version    string
	log        *slog.Logger
	started    time.Time
}

func NewServer(hub *Hub, stats *Stats, sessions *Sessions, sim func() *SimSource, src func() Source, wd func() WatchdogState, apply func(Config) error, configPath, version string, log *slog.Logger) *Server {
	return &Server{hub: hub, stats: stats, sessions: sessions, sim: sim, src: src, wd: wd, apply: apply, configPath: configPath, version: version, log: log, started: time.Now()}
}

func (s *Server) Handler() http.Handler {
	mux := http.NewServeMux()

	mux.HandleFunc("GET /", s.handleUI)
	mux.HandleFunc("GET /health", s.handleHealth)
	mux.HandleFunc("GET /current", s.handleCurrent)
	mux.HandleFunc("GET /live", s.handleLive)
	mux.HandleFunc("GET /frames", s.handleFrames)
	mux.HandleFunc("POST /capture", s.handleCapture)

	mux.HandleFunc("POST /control", s.handleControl)

	mux.HandleFunc("GET /config", s.handleConfigRead)
	mux.HandleFunc("PUT /config", s.handleConfigWrite)

	mux.HandleFunc("POST /session", s.handleSession)
	mux.HandleFunc("POST /session/password", s.handlePassword)
	mux.HandleFunc("DELETE /session/password", s.handlePasswordDelete)

	// The simulator's own controls. They exist only while the source is the simulator, and they
	// can never reach a real indicator, which is why they are a separate surface.
	mux.HandleFunc("GET /test/state", s.handleTestState)
	mux.HandleFunc("POST /test/weight", s.handleTestWeight)
	mux.HandleFunc("POST /test/stable", s.handleTestStable)
	mux.HandleFunc("POST /test/sweep", s.handleTestSweep)
	mux.HandleFunc("POST /test/mute", s.handleTestMute)

	return s.withRecovery(s.withLogging(mux))
}

// --- middleware -------------------------------------------------------------------------------

func (s *Server) withRecovery(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		defer func() {
			if rec := recover(); rec != nil {
				s.log.Error("handler panicked", "path", r.URL.Path, "panic", rec)
				writeError(w, fail(500, "INTERNAL", "The agent hit an unexpected error; see its log."))
			}
		}()
		next.ServeHTTP(w, r)
	})
}

func (s *Server) withLogging(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// The SSE stream is long-lived; logging its completion tells nobody anything useful.
		if r.URL.Path == "/live" {
			next.ServeHTTP(w, r)
			return
		}
		start := time.Now()
		next.ServeHTTP(w, r)
		s.log.Debug("http", "method", r.Method, "path", r.URL.Path, "from", clientIP(r), "in_ms", time.Since(start).Milliseconds())
	})
}

// requireWriteAuth is the password gate, and it is a no-op until a password exists. That is the
// whole of "default tidak memiliki password".
func (s *Server) requireWriteAuth(w http.ResponseWriter, r *http.Request) bool {
	cfg := s.hub.Config()
	if cfg.Security.ConfigPasswordHash == "" {
		return true
	}
	token := bearer(r)
	if s.sessions.Valid(token) {
		return true
	}
	writeError(w, fail(401, "AUTH_REQUIRED", "This agent has a config password. Sign in with POST /session and send the token as `Authorization: Bearer <token>`."))
	return false
}

// requireLoopback is what keeps tare and zero local. Config.Validate already refuses
// allow_remote_control without a password, so this is the second half of the same rule.
func (s *Server) requireLoopback(w http.ResponseWriter, r *http.Request) bool {
	if isLoopback(clientIP(r)) {
		return true
	}
	if s.hub.Config().Listen.AllowRemoteControl {
		return true
	}
	writeError(w, fail(403, "LOOPBACK_ONLY", "Control from another machine is off. Set listen.allow_remote_control (with a password) to change that, or run the command on the station itself."))
	return false
}

// requireLocalWrite keeps the OTHER writes — capture, config — on the station until a password exists.
//
// Reading a weight may leave loopback when the operator asks for it. Writing may not: a capture turns
// a reading into a ticket, and a config write decides what the scale means. Once a password is set,
// the token is the permission and the station need not be the only machine — but with no password,
// only the machine the agent runs on may write.
func (s *Server) requireLocalWrite(w http.ResponseWriter, r *http.Request) bool {
	if s.hub.Config().Security.ConfigPasswordHash != "" || isLoopback(clientIP(r)) {
		return true
	}
	writeError(w, fail(403, "LOOPBACK_ONLY", "This agent has no config password, so writing is only allowed on the station itself. Set a password (POST /session/password) to allow writes from another machine."))
	return false
}

// checkOrigin refuses a write that a browser says came from somewhere else, which is what stops a
// stray page in the operator's browser from zeroing a scale.
func (s *Server) checkOrigin(w http.ResponseWriter, r *http.Request) bool {
	origin := r.Header.Get("Origin")
	if origin == "" {
		return true
	}
	for _, allowed := range s.hub.Config().Listen.AllowedOrigins {
		if allowed == "*" || strings.EqualFold(allowed, origin) {
			return true
		}
	}
	writeError(w, fail(403, "ORIGIN_REFUSED", fmt.Sprintf("The origin %q is not in listen.allowed_origins.", origin)))
	return false
}

func (s *Server) handleUI(w http.ResponseWriter, r *http.Request) {
	if r.URL.Path != "/" {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	_, _ = w.Write(indexHTML)
}

// --- readings ---------------------------------------------------------------------------------

type HealthResponse struct {
	Status            string            `json:"status"`
	StationCode       string            `json:"station_code"`
	StationName       string            `json:"station_name,omitempty"`
	Version           string            `json:"version"`
	GoVersion         string            `json:"go_version"`
	UptimeSeconds     int64             `json:"uptime_seconds"`
	Source            string            `json:"source"`
	SourceDescription string            `json:"source_description"`
	Simulated         bool              `json:"simulated"`
	PortOpen          bool              `json:"port_open"`
	LastFrameAgeMs    *int64            `json:"last_frame_age_ms"`
	PausedForMs       *int64            `json:"silent_for_ms,omitempty"`
	Frames            map[string]uint64 `json:"frames"`
	LastError         string            `json:"last_error,omitempty"`
	Subscribers       int               `json:"subscribers"`
	Protocol          map[string]any    `json:"protocol"`
	Watchdog          WatchdogState     `json:"watchdog"`
	ConfigPasswordSet bool              `json:"config_password_set"`
	Listen            map[string]any    `json:"listen"`
}

func (s *Server) handleHealth(w http.ResponseWriter, r *http.Request) {
	cfg := s.hub.Config()
	now := time.Now()

	var age *int64
	silent := int64(-1)
	if at := s.stats.LastFrameAt.Load(); at != 0 {
		ms := now.UnixMilli() - at
		age = &ms
		silent = ms
	} else {
		silent = now.Sub(s.hub.StartedAt()).Milliseconds()
	}

	status := "ok"
	noFrame := int64(cfg.Watchdog.NoFrameSeconds) * 1000
	switch {
	case !s.stats.PortOpen.Load():
		status = "down"
	case silent > noFrame:
		status = "degraded"
	}

	lastError := ""
	if p := s.stats.LastError.Load(); p != nil {
		lastError = *p
	}

	src := ""
	desc := ""
	if s.sim != nil {
		if sim := s.sim(); sim != nil {
			src, desc = sim.Kind(), sim.Describe()
		}
	}
	if src == "" {
		src = cfg.Source.Type
		desc = fmt.Sprintf("%s %s", cfg.Source.Type, cfg.Source.Serial.Port)
	}

	writeJSON(w, 200, HealthResponse{
		Status:            status,
		StationCode:       cfg.StationCode,
		StationName:       cfg.StationName,
		Version:           s.version,
		GoVersion:         runtime.Version(),
		UptimeSeconds:     int64(now.Sub(s.started).Seconds()),
		Source:            src,
		SourceDescription: desc,
		Simulated:         s.hub.Simulated(),
		PortOpen:          s.stats.PortOpen.Load(),
		LastFrameAgeMs:    age,
		PausedForMs:       &silent,
		Frames: map[string]uint64{
			"ok":              s.stats.FramesOK.Load(),
			"bad":             s.stats.FramesBad.Load(),
			"parse_errors":    s.stats.ParseErrors.Load(),
			"checksum_errors": s.stats.ChecksumErrors.Load(),
		},
		LastError:   lastError,
		Subscribers: s.hub.SubscriberCount(),
		Protocol: map[string]any{
			"id":              s.hub.Protocol().ID,
			"unit":            s.hub.Protocol().Unit,
			"decimals":        s.hub.Protocol().Decimals,
			"hardware_stable": s.hub.Protocol().HasHardwareStable(),
		},
		Watchdog:          s.wdState(),
		ConfigPasswordSet: cfg.Security.ConfigPasswordHash != "",
		Listen: map[string]any{
			"host":           cfg.Listen.Host,
			"port":           cfg.Listen.Port,
			"allow_lan_read": cfg.Listen.AllowLANRead,
		},
	})
}

func (s *Server) wdState() WatchdogState {
	if s.wd == nil {
		return WatchdogState{}
	}
	return s.wd()
}

func (s *Server) handleCurrent(w http.ResponseWriter, r *http.Request) {
	frame, ok := s.hub.Last()
	if !ok {
		writeJSON(w, 200, map[string]any{"frame": nil})
		return
	}
	writeJSON(w, 200, map[string]any{"frame": frame})
}

func (s *Server) handleFrames(w http.ResponseWriter, r *http.Request) {
	since := uint64(0)
	if v := r.URL.Query().Get("since"); v != "" {
		fmt.Sscanf(v, "%d", &since)
	}
	limit := 200
	if v := r.URL.Query().Get("limit"); v != "" {
		fmt.Sscanf(v, "%d", &limit)
	}
	frames := s.hub.Ring(since, limit)
	last := uint64(0)
	if len(frames) > 0 {
		last = frames[len(frames)-1].Seq
	}
	writeJSON(w, 200, map[string]any{"frames": frames, "last_seq": last, "count": len(frames)})
}

// handleLive is Server-Sent Events rather than a WebSocket.
//
// SSE is the same push in one direction, over plain HTTP, with no dependency and no handshake
// library: the readings only ever travel outwards, so a two-way channel would be machinery nobody
// uses. Any browser can read it with one EventSource, and curl can watch it.
func (s *Server) handleLive(w http.ResponseWriter, r *http.Request) {
	if !s.checkOrigin(w, r) {
		return
	}
	flusher, ok := w.(http.Flusher)
	if !ok {
		writeError(w, fail(500, "NO_STREAM", "This connection cannot stream."))
		return
	}

	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache")
	w.Header().Set("Connection", "keep-alive")
	w.Header().Set("X-Accel-Buffering", "no")

	id, ch := s.hub.Subscribe()
	defer s.hub.Unsubscribe(id)

	fmt.Fprintf(w, "retry: 2000\n\n")
	if frame, ok := s.hub.Last(); ok {
		writeSSE(w, "frame", frame)
	}
	flusher.Flush()

	heartbeat := time.NewTicker(15 * time.Second)
	defer heartbeat.Stop()

	for {
		select {
		case <-r.Context().Done():
			return
		case frame := <-ch:
			writeSSE(w, "frame", frame)
			flusher.Flush()
		case <-heartbeat.C:
			fmt.Fprint(w, ": keep-alive\n\n")
			flusher.Flush()
		}
	}
}

func writeSSE(w io.Writer, event string, payload any) {
	body, err := json.Marshal(payload)
	if err != nil {
		return
	}
	fmt.Fprintf(w, "event: %s\ndata: %s\n\n", event, body)
}

// handleCapture is the one call that turns a reading into money, so it is also the one that
// refuses the most.
func (s *Server) handleCapture(w http.ResponseWriter, r *http.Request) {
	if !s.requireWriteAuth(w, r) || !s.requireLocalWrite(w, r) || !s.checkOrigin(w, r) {
		return
	}
	var body struct {
		RequestID string `json:"request_id"`
	}
	_ = json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body)

	result, err := s.hub.Capture(r.Context(), body.RequestID)
	if err != nil {
		writeError(w, err)
		return
	}
	writeJSON(w, 200, result)
}

// handleControl sends a command the machine understands.
//
// The bytes are not invented here: the profile carries them (`protocol.commands`), because a
// Mettler Toledo and a CAS do not spell "tare" the same way, and guessing at a scale's command set
// is how a bridge gets zeroed at the wrong moment.
func (s *Server) handleControl(w http.ResponseWriter, r *http.Request) {
	if !s.requireWriteAuth(w, r) || !s.requireLoopback(w, r) || !s.checkOrigin(w, r) {
		return
	}
	var body struct {
		Command string `json:"command"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
		writeError(w, fail(400, "BAD_BODY", "Send {\"command\":\"tare\"} (or zero, clear)."))
		return
	}
	proto := s.hub.Protocol()
	raw, ok := proto.Commands[strings.ToLower(body.Command)]
	if !ok {
		writeJSON(w, 501, map[string]any{
			"error": fail(501, "COMMAND_NOT_CONFIGURED", fmt.Sprintf("This profile has no %q command. Add it to protocol.commands.", body.Command)).Message,
			"code":  "COMMAND_NOT_CONFIGURED",
			"known": commandNames(proto.Commands),
			"hint":  "protocol.commands maps a name to the bytes the machine expects, e.g. {\"tare\": \"T\\r\"}.",
		})
		return
	}

	payload := hexOrLiteral(raw)
	src := s.src()
	if src == nil {
		writeError(w, fail(503, "NO_SOURCE", "The source is not running."))
		return
	}
	if err := src.Write(payload); err != nil {
		writeError(w, fail(502, "WRITE_FAILED", "The command could not be written to the indicator: "+err.Error()))
		return
	}
	s.log.Info("command sent", "command", body.Command, "bytes", printable(payload))
	writeJSON(w, 200, map[string]any{"accepted": true, "command": strings.ToLower(body.Command), "bytes_sent": printable(payload)})
}

func commandNames(m map[string]string) []string {
	out := make([]string, 0, len(m))
	for k := range m {
		out = append(out, k)
	}
	return out
}

// --- configuration ----------------------------------------------------------------------------

func (s *Server) handleConfigRead(w http.ResponseWriter, r *http.Request) {
	cfg := s.hub.Config()
	redacted := cfg
	if redacted.Security.ConfigPasswordHash != "" {
		redacted.Security.ConfigPasswordHash = "***set***"
	}
	writeJSON(w, 200, map[string]any{
		"config":              redacted,
		"config_password_set": cfg.Security.ConfigPasswordHash != "",
		"config_path":         s.configPath,
		"presets":             PresetNames(),
	})
}

func (s *Server) handleConfigWrite(w http.ResponseWriter, r *http.Request) {
	if !s.requireWriteAuth(w, r) || !s.requireLocalWrite(w, r) || !s.checkOrigin(w, r) {
		return
	}
	var incoming Config
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&incoming); err != nil {
		writeError(w, fail(400, "BAD_CONFIG", "The JSON did not decode: "+err.Error()))
		return
	}

	// A password may be changed with a session, never removed by a plain config write: clearing it
	// is a separate, deliberate act (`DELETE /session/password` or `agent -clear-password`).
	current := s.hub.Config()
	if incoming.Security.ConfigPasswordHash == "" && current.Security.ConfigPasswordHash != "" {
		incoming.Security.ConfigPasswordHash = current.Security.ConfigPasswordHash
	}
	if incoming.Security.ConfigPasswordHash == "***set***" {
		incoming.Security.ConfigPasswordHash = current.Security.ConfigPasswordHash
	}

	if err := incoming.Normalize(); err != nil {
		writeError(w, fail(400, "INVALID_CONFIG", err.Error()))
		return
	}
	if err := s.apply(incoming); err != nil {
		writeError(w, fail(400, "INVALID_CONFIG", err.Error()))
		return
	}
	s.log.Info("configuration replaced", "path", s.configPath, "station", incoming.StationCode)
	writeJSON(w, 200, map[string]any{
		"applied":          true,
		"restart_required": incoming.Listen.Host != current.Listen.Host || incoming.Listen.Port != current.Listen.Port,
		"note":             "A changed listen host or port takes effect when the agent restarts; every other field is live already.",
	})
}

// --- password ---------------------------------------------------------------------------------

func (s *Server) handleSession(w http.ResponseWriter, r *http.Request) {
	cfg := s.hub.Config()
	if cfg.Security.ConfigPasswordHash == "" {
		writeError(w, fail(400, "NO_PASSWORD", "This agent has no config password, so there is nothing to sign in to: every endpoint is already open. Set one with POST /session/password."))
		return
	}
	var body struct {
		Password string `json:"password"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
		writeError(w, fail(400, "BAD_BODY", "Send {\"password\":\"...\"}."))
		return
	}
	if !verifyPassword(cfg.Security.ConfigPasswordHash, body.Password) {
		s.log.Warn("failed sign-in", "from", clientIP(r))
		writeError(w, fail(401, "WRONG_PASSWORD", "That is not the config password."))
		return
	}
	token, expires := s.sessions.Issue()
	writeJSON(w, 200, map[string]any{"token": token, "expires_at": expires.UTC().Format(time.RFC3339)})
}

// handlePassword sets or replaces the password.
//
// Order matters: with no password yet, only the station itself may create one (otherwise a stranger
// on the LAN would claim the agent). Once one exists, a valid session or the current password is
// required, so a passer-by cannot replace it.
func (s *Server) handlePassword(w http.ResponseWriter, r *http.Request) {
	cfg := s.hub.Config()
	var body struct {
		NewPassword     string `json:"new_password"`
		CurrentPassword string `json:"current_password"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
		writeError(w, fail(400, "BAD_BODY", "Send {\"new_password\":\"...\",\"current_password\":\"...\"}."))
		return
	}

	if cfg.Security.ConfigPasswordHash != "" {
		ok := s.sessions.Valid(bearer(r)) || verifyPassword(cfg.Security.ConfigPasswordHash, body.CurrentPassword)
		if !ok {
			writeError(w, fail(401, "AUTH_REQUIRED", "Send the current password, or sign in with POST /session first."))
			return
		}
	} else if !isLoopback(clientIP(r)) {
		writeError(w, fail(403, "LOOPBACK_ONLY", "A password can only be created from the machine the agent runs on. Do it there, or with `agent -set-password`."))
		return
	}

	hash, err := hashPassword(body.NewPassword)
	if err != nil {
		writeError(w, fail(400, "WEAK_PASSWORD", err.Error()))
		return
	}

	next := cfg
	next.Security.ConfigPasswordHash = hash
	if err := s.apply(next); err != nil {
		writeError(w, fail(500, "SAVE_FAILED", err.Error()))
		return
	}
	s.sessions.RevokeAll()
	token, expires := s.sessions.Issue()
	s.log.Warn("config password set", "from", clientIP(r))
	writeJSON(w, 200, map[string]any{
		"password_set": true,
		"token":        token,
		"expires_at":   expires.UTC().Format(time.RFC3339),
		"note":         "Keep this token: every write endpoint now needs it.",
	})
}

func (s *Server) handlePasswordDelete(w http.ResponseWriter, r *http.Request) {
	cfg := s.hub.Config()
	if cfg.Security.ConfigPasswordHash == "" {
		writeJSON(w, 200, map[string]any{"password_set": false, "note": "There was no password to clear."})
		return
	}
	if !s.requireWriteAuth(w, r) || !s.requireLoopback(w, r) {
		return
	}
	next := cfg
	next.Security.ConfigPasswordHash = ""
	if err := s.apply(next); err != nil {
		writeError(w, fail(500, "SAVE_FAILED", err.Error()))
		return
	}
	s.sessions.RevokeAll()
	s.log.Warn("config password cleared; writes are open again", "from", clientIP(r))
	writeJSON(w, 200, map[string]any{"password_set": false})
}

// --- simulator controls -----------------------------------------------------------------------

func (s *Server) simOrRefuse(w http.ResponseWriter) *SimSource {
	sim := s.sim()
	if sim == nil || s.hub.Config().Source.Type != "sim" {
		writeError(w, fail(409, "NOT_SIMULATING", "The source is not the simulator, so there is nothing to drive. Set source.type to \"sim\" to test without an indicator."))
		return nil
	}
	return sim
}

func (s *Server) handleTestState(w http.ResponseWriter, r *http.Request) {
	sim := s.simOrRefuse(w)
	if sim == nil {
		return
	}
	state := sim.State()
	if frame, ok := s.hub.Last(); ok {
		state.LastFrame = &frame
	}
	writeJSON(w, 200, state)
}

func (s *Server) handleTestWeight(w http.ResponseWriter, r *http.Request) {
	sim := s.simOrRefuse(w)
	if sim == nil {
		return
	}
	var body struct {
		Grams     int64    `json:"grams"`
		Kilograms *float64 `json:"kilograms"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
		writeError(w, fail(400, "BAD_BODY", "Send {\"grams\":12450} or {\"kilograms\":12.45}."))
		return
	}
	grams := body.Grams
	if body.Kilograms != nil {
		grams = int64(*body.Kilograms*1000 + 0.5)
	}
	sim.SetWeight(grams)
	writeJSON(w, 200, map[string]any{"target_grams": grams})
}

func (s *Server) handleTestStable(w http.ResponseWriter, r *http.Request) {
	sim := s.simOrRefuse(w)
	if sim == nil {
		return
	}
	var body struct {
		Stable bool `json:"stable"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
		writeError(w, fail(400, "BAD_BODY", "Send {\"stable\":true}."))
		return
	}
	sim.SetStable(body.Stable)
	writeJSON(w, 200, map[string]any{"stable": body.Stable})
}

func (s *Server) handleTestSweep(w http.ResponseWriter, r *http.Request) {
	sim := s.simOrRefuse(w)
	if sim == nil {
		return
	}
	var body struct {
		Grams int64 `json:"grams"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
		writeError(w, fail(400, "BAD_BODY", "Send {\"grams\":500} to sweep ±500 g, or 0 to hold still."))
		return
	}
	sim.SetSweep(body.Grams)
	writeJSON(w, 200, map[string]any{"sweep_grams": body.Grams})
}

// Mute is how a pulled cable is tested: the frames stop, and everything downstream — the health
// age, the degraded status, the watchdog's reopen — has to notice.
func (s *Server) handleTestMute(w http.ResponseWriter, r *http.Request) {
	sim := s.simOrRefuse(w)
	if sim == nil {
		return
	}
	var body struct {
		Seconds int `json:"seconds"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4096)).Decode(&body); err != nil {
		writeError(w, fail(400, "BAD_BODY", "Send {\"seconds\":30}."))
		return
	}
	if body.Seconds < 0 || body.Seconds > 3600 {
		writeError(w, fail(400, "BAD_BODY", "seconds must be between 0 and 3600."))
		return
	}
	sim.Mute(time.Duration(body.Seconds) * time.Second)
	writeJSON(w, 200, map[string]any{"muted_seconds": body.Seconds})
}

// --- helpers ----------------------------------------------------------------------------------

func writeJSON(w http.ResponseWriter, status int, payload any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	enc := json.NewEncoder(w)
	enc.SetEscapeHTML(false)
	_ = enc.Encode(payload)
}

func writeError(w http.ResponseWriter, err error) {
	var agentErr *AgentError
	if errors.As(err, &agentErr) {
		writeJSON(w, agentErr.Status, map[string]any{"error": agentErr.Message, "code": agentErr.Code})
		return
	}
	writeJSON(w, 500, map[string]any{"error": err.Error(), "code": "INTERNAL"})
}

func bearer(r *http.Request) string {
	head := r.Header.Get("Authorization")
	if after, ok := strings.CutPrefix(head, "Bearer "); ok {
		return strings.TrimSpace(after)
	}
	return strings.TrimSpace(r.Header.Get("X-Agent-Token"))
}

func clientIP(r *http.Request) string {
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		return r.RemoteAddr
	}
	return host
}

func isLoopback(ip string) bool {
	parsed := net.ParseIP(ip)
	if parsed == nil {
		return ip == "localhost"
	}
	return parsed.IsLoopback()
}

// hexOrLiteral lets a command be written either as bytes with escapes ("T\r") or as hex ("0x54").
func hexOrLiteral(s string) []byte {
	if strings.HasPrefix(s, "0x") || strings.HasPrefix(s, "0X") {
		if b, err := hex.DecodeString(s[2:]); err == nil {
			return b
		}
	}
	return []byte(unescapeTemplate(s))
}
