package main

import (
	"context"
	"fmt"
	"log/slog"
	"sync"
	"sync/atomic"
	"time"

	"go.bug.st/serial"
)

// Source is where raw bytes come from: a serial port, or the simulator.
//
// Both hand over BYTES, never readings. That is the whole point of the interface: the real machine
// and the stand-in machine go through the same framer and the same parser, so a profile proven
// against the simulator is proven all the way to the number a person reads on screen.
type Source interface {
	// Kind is "serial" or "sim", and is reported by /health so nobody mistakes a simulation for a
	// scale.
	Kind() string
	// Describe says which port and settings, in words, for the log and /health.
	Describe() string
	// Start begins emitting; it returns immediately and runs until the context ends.
	Start(ctx context.Context, emit func([]byte))
	// Reset forces a reopen, which is what the watchdog asks for when the line goes quiet.
	Reset() error
	// Write sends bytes to the machine: the only direction a tape/zero/clear command travels.
	Write(p []byte) error
	Close() error
}

// Stats is what /health reports. Counters are atomic because the reader, the parser and the HTTP
// handlers all touch them.
type Stats struct {
	FramesOK       atomic.Uint64
	FramesBad      atomic.Uint64
	ParseErrors    atomic.Uint64
	ChecksumErrors atomic.Uint64
	BytesDropped   atomic.Uint64
	Opens          atomic.Uint64
	OpenErrors     atomic.Uint64
	Reconnects     atomic.Uint64
	PortOpen       atomic.Bool
	LastFrameAt    atomic.Int64 // unix ms
	LastError      atomic.Pointer[string]
}

func (s *Stats) fail(err error) {
	if err == nil {
		return
	}
	msg := err.Error()
	s.LastError.Store(&msg)
}

// SerialSource owns the port.
//
// A COM port can be held by one process at a time, which is the reason this agent exists at all:
// without it, every program that wants a weight has to be the one that opens the cable. Here one
// owner reads, and everybody else asks it.
type SerialSource struct {
	cfg    SerialConfig
	stats  *Stats
	log    *slog.Logger
	framer *Framer
	// interChar comes from the protocol profile, not from a constant: how long a frame may stall
	// before it is abandoned is a property of the machine that sends it.
	interChar time.Duration

	mu   sync.Mutex
	port serial.Port
}

func NewSerialSource(cfg SerialConfig, proto *Protocol, stats *Stats, log *slog.Logger) *SerialSource {
	return &SerialSource{
		cfg:       cfg,
		stats:     stats,
		log:       log,
		framer:    NewFramer(proto),
		interChar: time.Duration(proto.Frame.InterCharTimeoutMs) * time.Millisecond,
	}
}

func (s *SerialSource) Kind() string { return "serial" }

func (s *SerialSource) Describe() string {
	return fmt.Sprintf("serial %s %d %d%s%s", s.cfg.Port, s.cfg.BaudRate, s.cfg.DataBits, s.cfg.Parity, s.cfg.StopBits)
}

func (s *SerialSource) Start(ctx context.Context, emit func([]byte)) {
	go s.loop(ctx, emit)
}

func (s *SerialSource) loop(ctx context.Context, emit func([]byte)) {
	for ctx.Err() == nil {
		port, err := s.open()
		if err != nil {
			s.stats.OpenErrors.Add(1)
			s.stats.fail(err)
			s.log.Warn("cannot open port", "port", s.cfg.Port, "err", err, "retry_in_ms", s.cfg.ReconnectMs)
			if !sleepCtx(ctx, time.Duration(s.cfg.ReconnectMs)*time.Millisecond) {
				return
			}
			continue
		}

		s.stats.Opens.Add(1)
		s.stats.PortOpen.Store(true)
		s.log.Info("port open", "port", s.cfg.Port, "settings", s.Describe())

		s.readLoop(ctx, port, emit)

		s.stats.PortOpen.Store(false)
		_ = port.Close()
		s.mu.Lock()
		s.port = nil
		s.mu.Unlock()
		if ctx.Err() != nil {
			return
		}
		s.stats.Reconnects.Add(1)
		s.log.Warn("port closed; reopening", "port", s.cfg.Port, "in_ms", s.cfg.ReconnectMs)
		if !sleepCtx(ctx, time.Duration(s.cfg.ReconnectMs)*time.Millisecond) {
			return
		}
	}
}

func (s *SerialSource) open() (serial.Port, error) {
	mode := &serial.Mode{
		BaudRate: s.cfg.BaudRate,
		DataBits: s.cfg.DataBits,
		Parity:   parityOf(s.cfg.Parity),
		StopBits: stopBitsOf(s.cfg.StopBits),
	}
	port, err := serial.Open(s.cfg.Port, mode)
	if err != nil {
		return nil, err
	}
	if err := port.SetReadTimeout(time.Duration(s.cfg.ReadTimeoutMs) * time.Millisecond); err != nil {
		s.log.Warn("cannot set read timeout", "err", err)
	}
	s.mu.Lock()
	s.port = port
	s.mu.Unlock()
	s.framer.Reset()
	return port, nil
}

// readLoop reads until the port fails.
//
// The inter-character timeout is the part that matters in a weighbridge: a cable next to a truck's
// alternator delivers a frame in pieces, and a partial frame left in the buffer would be glued to
// the next one and parse as a wrong number. When the bytes stop, the partial frame is dropped and
// counted.
func (s *SerialSource) readLoop(ctx context.Context, port serial.Port, emit func([]byte)) {
	buf := make([]byte, 512)
	interChar := s.interChar
	if interChar <= 0 {
		interChar = 250 * time.Millisecond
	}
	lastByteAt := time.Now()

	for ctx.Err() == nil {
		n, err := port.Read(buf)
		if n > 0 {
			lastByteAt = time.Now()
			s.framer.Feed(buf[:n], emit)
		}
		if err != nil {
			s.stats.fail(err)
			return
		}
		// A read that returned nothing is the machine's silence, not a failure: only a gap longer
		// than the profile's inter-character timeout means a frame was cut in half.
		if n == 0 && time.Since(lastByteAt) >= interChar {
			s.framer.Reset()
			lastByteAt = time.Now()
		}
	}
}

// Reset closes the port so the loop reopens it — the watchdog's lever.
func (s *SerialSource) Reset() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.port != nil {
		return s.port.Close()
	}
	return nil
}

func (s *SerialSource) Close() error { return s.Reset() }

// Write sends a command to the indicator.
func (s *SerialSource) Write(p []byte) error {
	s.mu.Lock()
	port := s.port
	s.mu.Unlock()
	if port == nil {
		return fmt.Errorf("the port is not open")
	}
	_, err := port.Write(p)
	return err
}

func parityOf(name string) serial.Parity {
	switch name {
	case "even":
		return serial.EvenParity
	case "odd":
		return serial.OddParity
	case "mark":
		return serial.MarkParity
	case "space":
		return serial.SpaceParity
	default:
		return serial.NoParity
	}
}

func stopBitsOf(name string) serial.StopBits {
	switch name {
	case "1.5":
		return serial.OnePointFiveStopBits
	case "2":
		return serial.TwoStopBits
	default:
		return serial.OneStopBit
	}
}

func sleepCtx(ctx context.Context, d time.Duration) bool {
	if d <= 0 {
		return ctx.Err() == nil
	}
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return false
	case <-timer.C:
		return true
	}
}
