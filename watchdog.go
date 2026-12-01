package main

import (
	"context"
	"log/slog"
	"os"
	"sync"
	"time"
)

// Watchdog is requirement 3: a hang must not need a person.
//
// It works in two layers, because there are two kinds of hang and they need different answers.
//
//  1. A QUIET LINE. The port is open and the indicator has stopped talking — the cable was kicked
//     out and pushed back in, the machine was power-cycled, a USB-serial adapter renumbered itself.
//     The fix is to close and reopen the port, which is what this loop does first.
//
//  2. A STUCK PROCESS. If reopening does not bring frames back, the process itself is the problem:
//     a driver that will not release the port, a deadlock, a machine that is thrashing. Nothing
//     inside a stuck process can fix that, so the honest answer is to exit with a known code and
//     let the supervisor start a clean one. That is why the README ships a systemd unit with
//     Restart=always: this process is designed to be disposable.
//
// Both are counted and reported, and neither happens while the line is healthy: a watchdog that
// restarts a working scale is worse than no watchdog at all.
type Watchdog struct {
	cfg   WatchdogConfig
	stats *Stats
	hub   *Hub
	src   func() Source
	log   *slog.Logger

	mu         sync.Mutex
	reopens    int
	lastReopen time.Time
	stopped    bool
}

func NewWatchdog(cfg WatchdogConfig, stats *Stats, hub *Hub, src func() Source, log *slog.Logger) *Watchdog {
	return &Watchdog{cfg: cfg, stats: stats, hub: hub, src: src, log: log}
}

// Run blocks until the context ends, or until it decides the process should die — in which case it
// exits rather than returning, because a supervisor's restart is the only thing that clears a stuck
// port driver.
func (w *Watchdog) Run(ctx context.Context) {
	if !w.cfg.Enabled {
		w.log.Info("watchdog disabled")
		return
	}
	interval := time.Duration(w.cfg.CheckIntervalSeconds) * time.Second
	noFrame := time.Duration(w.cfg.NoFrameSeconds) * time.Second
	w.log.Info("watchdog armed", "no_frame_seconds", w.cfg.NoFrameSeconds, "check_interval_seconds", w.cfg.CheckIntervalSeconds, "max_reopens", w.cfg.MaxReopens)

	ticker := time.NewTicker(interval)
	defer ticker.Stop()

	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			w.check(noFrame)
		}
	}
}

func (w *Watchdog) check(noFrame time.Duration) {
	w.mu.Lock()
	if w.stopped {
		w.mu.Unlock()
		return
	}
	w.mu.Unlock()

	src := w.src()
	if src == nil {
		return
	}

	last := w.stats.LastFrameAt.Load()
	age := time.Duration(0)
	if last == 0 {
		// Nothing has ever arrived. That is the same problem, measured from startup.
		age = time.Since(w.hub.StartedAt())
	} else {
		age = time.Since(time.UnixMilli(last))
	}

	if age < noFrame {
		// The line is alive; a slow patch of silence resets the counter, so a week of good running
		// is never one reopen away from a restart.
		w.mu.Lock()
		if w.reopens != 0 && time.Since(w.lastReopen) > 5*noFrame {
			w.reopens = 0
		}
		w.mu.Unlock()
		return
	}

	w.mu.Lock()
	w.reopens++
	count := w.reopens
	w.lastReopen = time.Now()
	overLimit := count > w.cfg.MaxReopens
	w.mu.Unlock()

	if overLimit {
		w.log.Error("no frames after repeated reopens; exiting so the supervisor restarts a clean process",
			"reopens", count, "silent_for", age.String(), "exit_code", w.cfg.RestartExitCode)
		_ = src.Close()
		os.Exit(w.cfg.RestartExitCode)
	}

	w.log.Warn("no frames from the indicator; reopening the source",
		"silent_for", age.String(), "attempt", count, "max", w.cfg.MaxReopens, "source", src.Describe())
	w.stats.Reconnects.Add(1)
	if err := src.Reset(); err != nil {
		w.log.Error("reopen failed", "err", err)
		w.stats.fail(err)
	}
}

// State is what /health reports about the watchdog, so a person can see whether it has been busy.
type WatchdogState struct {
	Enabled        bool       `json:"enabled"`
	NoFrameSeconds int        `json:"no_frame_seconds"`
	Reopens        int        `json:"reopens"`
	LastReopenAt   *time.Time `json:"last_reopen_at,omitempty"`
}

func (w *Watchdog) State() WatchdogState {
	w.mu.Lock()
	defer w.mu.Unlock()
	out := WatchdogState{Enabled: w.cfg.Enabled, NoFrameSeconds: w.cfg.NoFrameSeconds, Reopens: w.reopens}
	if !w.lastReopen.IsZero() {
		at := w.lastReopen
		out.LastReopenAt = &at
	}
	return out
}

func (w *Watchdog) Stop() {
	w.mu.Lock()
	w.stopped = true
	w.mu.Unlock()
}
