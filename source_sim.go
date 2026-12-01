package main

import (
	"context"
	"fmt"
	"log/slog"
	"math"
	"sync"
	"time"
)

// SimSource stands in for an indicator that is not there.
//
// It emits the bytes the configured profile describes, so the framer and the parser see exactly what
// they will see in the field. That is the difference between a test mode and a demo: a demo can
// print "12450 kg" straight to the screen and prove nothing, while this proves the profile.
//
// It is also the fastest way to commission a site: build the profile against the simulator, arrive
// with a cable, and the only unknown left is the baud rate.
type SimSource struct {
	cfg   SimulatorConfig
	proto *Protocol
	stats *Stats
	log   *slog.Logger

	mu         sync.RWMutex
	target     int64
	stable     bool
	pinStable  bool // true once something explicitly asked for stable/unstable
	sweep      int64
	phase      float64
	muteUntil  time.Time
	startedAt  time.Time
	framesSent uint64
}

func NewSimSource(cfg SimulatorConfig, proto *Protocol, stats *Stats, log *slog.Logger) *SimSource {
	return &SimSource{cfg: cfg, proto: proto, stats: stats, log: log, target: cfg.StartGrams, sweep: cfg.SweepGrams, stable: true}
}

func (s *SimSource) Kind() string     { return "sim" }
func (s *SimSource) Describe() string { return fmt.Sprintf("simulator at %d ms per frame", s.cfg.TickMs) }

func (s *SimSource) Start(ctx context.Context, emit func([]byte)) {
	s.mu.Lock()
	s.startedAt = time.Now()
	s.mu.Unlock()
	s.stats.PortOpen.Store(true) // a simulator is "open" in the only sense that matters here

	ticker := time.NewTicker(time.Duration(s.cfg.TickMs) * time.Millisecond)
	go func() {
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				s.stats.PortOpen.Store(false)
				return
			case <-ticker.C:
				select {
				case <-ctx.Done():
					s.stats.PortOpen.Store(false)
					return
				default:
				}
				frame, ok := s.next()
				if !ok {
					continue
				}
				emit(frame)
			}
		}
	}()
}

// next produces one frame, advancing the sweep and settling after the configured start-up wobble.
func (s *SimSource) next() ([]byte, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()

	if time.Now().Before(s.muteUntil) {
		return nil, false
	}

	// A real bridge is not steady the instant a truck rolls on: the first seconds after start-up
	// (or after a simulated connect) are deliberately unstable, so a capture has to wait them out.
	stable := s.stable
	if !s.pinStable && s.cfg.StartUnstableMs > 0 {
		if time.Since(s.startedAt) < time.Duration(s.cfg.StartUnstableMs)*time.Millisecond {
			stable = false
		}
	}

	weight := s.target
	if s.sweep != 0 {
		s.phase += 0.08
		weight += int64(float64(s.sweep) * math.Sin(s.phase))
	}

	s.framesSent++
	return s.proto.SimFrame(weight, stable), true
}

func (s *SimSource) Reset() error {
	s.mu.Lock()
	s.startedAt = time.Now()
	s.mu.Unlock()
	s.log.Info("simulator restarted")
	return nil
}

func (s *SimSource) Close() error { return nil }

// Write accepts a command and says so in the log: the simulator has no instrument to change, but it
// must not refuse the bytes, or the control path could not be tested at all.
func (s *SimSource) Write(p []byte) error {
	s.log.Info("simulator received a command", "bytes", printable(p))
	return nil
}

// --- controls, used by /test/* ---------------------------------------------------------------

// SimState is what /test/state answers, so a person testing can see the stand-in machine's own
// settings rather than guessing.
type SimState struct {
	TargetGrams int64  `json:"target_grams"`
	Stable      bool   `json:"stable"`
	SweepGrams  int64  `json:"sweep_grams"`
	MutedForMs  int64  `json:"muted_for_ms"`
	FramesSent  uint64 `json:"frames_sent"`
	TickMs      int    `json:"tick_ms"`
	ProtocolID  string `json:"protocol_id"`
	SampleFrame string `json:"sample_frame"`
	// LastFrame is what the hub made of the simulated bytes, so a test can see both ends of the
	// pipeline at once.
	LastFrame *Frame `json:"last_frame,omitempty"`
}

func (s *SimSource) State() SimState {
	s.mu.RLock()
	defer s.mu.RUnlock()
	muted := int64(0)
	if left := time.Until(s.muteUntil); left > 0 {
		muted = left.Milliseconds()
	}
	return SimState{
		TargetGrams: s.target,
		Stable:      s.stable,
		SweepGrams:  s.sweep,
		MutedForMs:  muted,
		FramesSent:  s.framesSent,
		TickMs:      s.cfg.TickMs,
		ProtocolID:  s.proto.ID,
		SampleFrame: printable(s.proto.SimFrame(s.target, s.stable)),
	}
}

func (s *SimSource) SetWeight(grams int64)  { s.mu.Lock(); s.target = grams; s.mu.Unlock() }
func (s *SimSource) SetSweep(grams int64)   { s.mu.Lock(); s.sweep = grams; s.mu.Unlock() }
func (s *SimSource) SetStable(stable bool)  { s.mu.Lock(); s.stable = stable; s.pinStable = true; s.mu.Unlock() }

// Mute stops emitting without closing anything: it is how a pulled cable is tested, and therefore
// how the watchdog and the "no frames" alarm are tested.
func (s *SimSource) Mute(d time.Duration) {
	s.mu.Lock()
	s.muteUntil = time.Now().Add(d)
	s.mu.Unlock()
}
