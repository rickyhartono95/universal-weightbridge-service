package main

import (
	"context"
	"embed"
	"encoding/json"
	"flag"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"sync"
	"syscall"
	"time"
)

// Version is stamped at build time: `-ldflags "-X main.Version=$(git describe)"`.
var Version = "dev"

// Exit codes are part of the contract with whatever supervises this process.
//
//	0  stopped when asked
//	2  the line stayed silent through every reopen, so a supervisor should start a clean process
//	3  the HTTP listener could not bind (another copy is already running, or the port is taken)
//
// A person reading `systemctl status` after an incident should not have to guess which of the three
// happened; each has a different fix.
const (
	exitWatchdogGaveUp = 2
	exitListenerFailed = 3
)

//go:embed web/index.html
var webFS embed.FS

var indexHTML []byte

func main() {
	var (
		configPath  = flag.String("config", "config.json", "path to the agent's config file")
		showVersion = flag.Bool("version", false, "print the version and exit")
		setPassword = flag.String("set-password", "", "set (or replace) the config password and exit; empty means no password")
		clearPw     = flag.Bool("clear-password", false, "remove the config password and exit, leaving every endpoint open")
		printCfg    = flag.Bool("print-default-config", false, "print a default config to stdout and exit")
		printPreset = flag.String("print-protocol", "", "print a built-in protocol preset and exit (see -list-protocols)")
		listPresets = flag.Bool("list-protocols", false, "list the built-in protocol presets and exit")
		listenAddr  = flag.String("listen", "", "override listen host:port (e.g. 127.0.0.1:9000) — handy for a test run")
	)
	flag.Parse()

	if data, err := webFS.ReadFile("web/index.html"); err == nil {
		indexHTML = data
	}

	switch {
	case *showVersion:
		fmt.Printf("weighbridge-agent %s\n", Version)
		return
	case *listPresets:
		for _, name := range PresetNames() {
			fmt.Println(name)
		}
		return
	case *printPreset != "":
		p := PresetProtocol(*printPreset)
		if err := p.Normalize(); err != nil {
			fmt.Fprintf(os.Stderr, "preset %q: %v\n", *printPreset, err)
			os.Exit(1)
		}
		out, _ := json.MarshalIndent(p, "", "  ")
		fmt.Println(string(out))
		return
	case *printCfg:
		cfg := DefaultConfig()
		if err := cfg.Normalize(); err != nil {
			fmt.Fprintf(os.Stderr, "defaults are invalid: %v\n", err)
			os.Exit(1)
		}
		out, _ := json.MarshalIndent(cfg, "", "  ")
		fmt.Println(string(out))
		return
	}

	cfg, created, err := LoadConfig(*configPath)
	if err != nil {
		fmt.Fprintf(os.Stderr, "config: %v\n", err)
		os.Exit(1)
	}
	if *listenAddr != "" {
		host, port, ok := splitHostPort(*listenAddr)
		if !ok {
			fmt.Fprintf(os.Stderr, "-listen needs host:port\n")
			os.Exit(1)
		}
		cfg.Listen.Host, cfg.Listen.Port = host, port
		if !isLoopbackHost(host) {
			cfg.Listen.AllowLANRead = true
		}
	}

	if *clearPw || *setPassword != "" {
		os.Exit(changePassword(*configPath, cfg, *clearPw, *setPassword))
	}

	log := newLogger(cfg.Log)
	if created {
		log.Warn("no config file was found, so a default one was written", "path", *configPath)
		if cfg.Source.Type == "sim" {
			log.Warn("the source is the SIMULATOR: no indicator is being read. Set source.type to \"serial\" and name the port when the cable is in.")
		}
	}

	rt, err := newRuntime(cfg, log, *configPath)
	if err != nil {
		log.Error("cannot start", "err", err)
		os.Exit(1)
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	rt.start(ctx)

	addr := fmt.Sprintf("%s:%d", cfg.Listen.Host, cfg.Listen.Port)
	srv := &http.Server{
		Addr:              addr,
		Handler:           rt.server.Handler(),
		ReadHeaderTimeout: 10 * time.Second,
		// No general write timeout: /live is a stream that is meant to stay open.
		IdleTimeout: 120 * time.Second,
	}

	go func() {
		log.Info("weighbridge agent listening",
			"version", Version, "station", cfg.StationCode, "addr", "http://"+addr,
			"source", rt.describeSource(), "protocol", rt.hub.Protocol().ID,
			"password_set", cfg.Security.ConfigPasswordHash != "")
		if rt.hub.Simulated() {
			log.Warn("SIMULATOR MODE: every reading is invented. Captures are refused unless capture.allow_simulated is true.")
		}
		if err := srv.ListenAndServe(); err != nil && err != http.ErrServerClosed {
			// A listener that cannot bind is not a shutdown. It exits with its own code so a
			// supervisor and a person can tell "the port was taken" from "the line went quiet" and
			// from an ordinary stop — the three have different fixes.
			log.Error("cannot serve HTTP", "err", err, "hint", listenHint(addr, err))
			os.Exit(exitListenerFailed)
		}
	}()

	<-ctx.Done()
	log.Info("shutting down")
	shutdownCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	_ = srv.Shutdown(shutdownCtx)
	rt.stop()
}

// agentRuntime owns everything that can be replaced by a config change.
type agentRuntime struct {
	mu         sync.Mutex
	cfg        Config
	proto      *Protocol
	log        *slog.Logger
	configPath string
	stats      *Stats
	hub        *Hub
	server     *Server
	watchdog   *Watchdog
	sessions   *Sessions
	src        Source
	srcCancel  context.CancelFunc
	rebuildKey string
}

func newRuntime(cfg Config, log *slog.Logger, configPath string) (*agentRuntime, error) {
	proto := cfg.Protocol
	if err := proto.Normalize(); err != nil {
		return nil, err
	}
	stats := &Stats{}
	hub := NewHub(cfg, &proto, stats, log)
	sessions := NewSessions(time.Duration(cfg.Security.SessionTTLSeconds) * time.Second)

	rt := &agentRuntime{
		cfg:        cfg,
		proto:      &proto,
		log:        log,
		configPath: configPath,
		stats:      stats,
		hub:        hub,
		sessions:   sessions,
	}

	rt.server = NewServer(hub, stats, sessions, rt.simSource, rt.currentSource, rt.watchdogState, rt.apply, configPath, Version, log)
	rt.watchdog = NewWatchdog(cfg.Watchdog, stats, hub, rt.currentSource, log)
	return rt, nil
}

func (rt *agentRuntime) start(ctx context.Context) {
	rt.mu.Lock()
	defer rt.mu.Unlock()
	rt.startSourceLocked(ctx)
	go rt.watchdog.Run(ctx)
}

func (rt *agentRuntime) startSourceLocked(ctx context.Context) {
	src, err := rt.buildSource(rt.cfg, rt.proto)
	if err != nil {
		rt.log.Error("cannot build the source", "err", err)
		return
	}
	srcCtx, cancel := context.WithCancel(ctx)
	rt.src = src
	rt.srcCancel = cancel
	rt.rebuildKey = rt.sourceKey(rt.cfg, rt.proto)
	src.Start(srcCtx, rt.hub.Ingest)
}

func (rt *agentRuntime) stop() {
	rt.mu.Lock()
	defer rt.mu.Unlock()
	rt.watchdog.Stop()
	if rt.srcCancel != nil {
		rt.srcCancel()
	}
	if rt.src != nil {
		_ = rt.src.Close()
	}
}

func (rt *agentRuntime) buildSource(cfg Config, proto *Protocol) (Source, error) {
	switch cfg.Source.Type {
	case "sim":
		return NewSimSource(cfg.Source.Sim, proto, rt.stats, rt.log), nil
	case "serial":
		return NewSerialSource(cfg.Source.Serial, proto, rt.stats, rt.log), nil
	default:
		return nil, fmt.Errorf("source.type %q is not a source", cfg.Source.Type)
	}
}

// sourceKey is what decides whether a config change needs the port reopened. Saving a password must
// not disturb a running scale, so the key covers only what the reader depends on.
func (rt *agentRuntime) sourceKey(cfg Config, proto *Protocol) string {
	body, _ := json.Marshal(struct {
		Source   SourceConfig
		Protocol Protocol
	}{cfg.Source, *proto})
	return string(body)
}

// apply persists a new config and hot-swaps what it can.
func (rt *agentRuntime) apply(incoming Config) error {
	if err := incoming.Normalize(); err != nil {
		return err
	}
	proto := incoming.Protocol
	if err := proto.Normalize(); err != nil {
		return err
	}

	rt.mu.Lock()
	defer rt.mu.Unlock()

	if !isLoopbackHost(incoming.Listen.Host) && !incoming.Listen.AllowLANRead {
		return fmt.Errorf("listen.host %q is reachable from the network; set listen.allow_lan_read", incoming.Listen.Host)
	}
	if err := SaveConfig(rt.configPath, incoming); err != nil {
		return err
	}

	needsRebuild := rt.sourceKey(incoming, &proto) != rt.rebuildKey
	rt.cfg = incoming
	rt.proto = &proto
	rt.hub.Configure(incoming, &proto)

	if needsRebuild && rt.src != nil {
		rt.log.Info("source settings changed; reopening", "type", incoming.Source.Type)
		if rt.srcCancel != nil {
			rt.srcCancel()
		}
		_ = rt.src.Close()
		// A fresh context so the new reader outlives the old one.
		rt.startSourceLocked(context.Background())
	}
	return nil
}

func (rt *agentRuntime) currentSource() Source {
	rt.mu.Lock()
	defer rt.mu.Unlock()
	return rt.src
}

func (rt *agentRuntime) simSource() *SimSource {
	if src, ok := rt.currentSource().(*SimSource); ok {
		return src
	}
	return nil
}

func (rt *agentRuntime) watchdogState() WatchdogState {
	if rt.watchdog == nil {
		return WatchdogState{}
	}
	return rt.watchdog.State()
}

func (rt *agentRuntime) describeSource() string {
	if src := rt.currentSource(); src != nil {
		return src.Describe()
	}
	return rt.cfg.Source.Type
}

// changePassword edits the hash on disk without starting the agent, so it can be run over SSH or in
// a maintenance window while the service is stopped.
func changePassword(path string, cfg Config, clear bool, plain string) int {
	if clear {
		cfg.Security.ConfigPasswordHash = ""
		if err := SaveConfig(path, cfg); err != nil {
			fmt.Fprintf(os.Stderr, "cannot save %s: %v\n", path, err)
			return 1
		}
		fmt.Println("config password cleared: every endpoint is open again")
		return 0
	}
	hash, err := hashPassword(plain)
	if err != nil {
		fmt.Fprintf(os.Stderr, "%v\n", err)
		return 1
	}
	cfg.Security.ConfigPasswordHash = hash
	if err := SaveConfig(path, cfg); err != nil {
		fmt.Fprintf(os.Stderr, "cannot save %s: %v\n", path, err)
		return 1
	}
	fmt.Println("config password set. Restart the agent (or it is already live if it was running when you set it via the API),")
	fmt.Println("then send `Authorization: Bearer <token>` from POST /session on every write endpoint.")
	return 0
}

func newLogger(cfg LogConfig) *slog.Logger {
	level := slog.LevelInfo
	switch strings.ToLower(cfg.Level) {
	case "debug":
		level = slog.LevelDebug
	case "warn":
		level = slog.LevelWarn
	case "error":
		level = slog.LevelError
	}
	opts := &slog.HandlerOptions{Level: level}
	if cfg.File != "" {
		if f, err := os.OpenFile(cfg.File, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644); err == nil {
			return slog.New(slog.NewTextHandler(f, opts))
		}
	}
	return slog.New(slog.NewTextHandler(os.Stdout, opts))
}

func splitHostPort(addr string) (string, int, bool) {
	idx := strings.LastIndex(addr, ":")
	if idx <= 0 {
		return "", 0, false
	}
	host := addr[:idx]
	var port int
	if _, err := fmt.Sscanf(addr[idx+1:], "%d", &port); err != nil {
		return "", 0, false
	}
	return host, port, true
}

func isLoopbackHost(host string) bool {
	return host == "127.0.0.1" || host == "::1" || host == "localhost"
}

// listenHint says what to do about a failed bind, in the words of the person who has to do it.
func listenHint(addr string, err error) string {
	said := strings.ToLower(err.Error())
	if strings.Contains(said, "address already in use") || strings.Contains(said, "only one usage of each socket address") {
		return "another process already holds " + addr + " — most likely a second copy of this agent. Stop it, or set listen.port to something else. Only one agent may own a station."
	}
	if strings.Contains(said, "permission denied") {
		return "the port " + addr + " needs a privilege this process does not have; ports below 1024 do, and a normal station should use 8765."
	}
	return "the agent could not listen on " + addr + "; check listen.host in the config and that the address exists on this machine."
}
