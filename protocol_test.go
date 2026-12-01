package main

import (
	"context"
	"log/slog"
	"os"
	"testing"
	"time"
)

// These tests exist because the parser is the part of this agent that decides what a weighbridge
// says. A wrong weight here is a wrong invoice, so every case below is a way the number could come
// out wrong in the field rather than a way to get coverage.

func testLogger() *slog.Logger {
	return slog.New(slog.NewTextHandler(os.Stderr, &slog.HandlerOptions{Level: slog.LevelError}))
}

func normalized(t *testing.T, p Protocol) *Protocol {
	t.Helper()
	if err := p.Normalize(); err != nil {
		t.Fatalf("normalize: %v", err)
	}
	return &p
}

// TestSimulatorSpeaksTheProfile is the guarantee requirement 5 rests on: the stand-in machine's
// bytes go through the same framer and parser as the real one's.
func TestSimulatorSpeaksTheProfile(t *testing.T) {
	cases := []struct {
		preset     string
		grams      int64
		want       int64
		simStable  bool
		wantStable bool
	}{
		// The Toledo-shaped profile carries its own steady/moving marker, so the flag survives.
		{"toledo_continuous", 12400, 12400, true, true},
		{"toledo_continuous", 0, 0, true, true},
		{"toledo_continuous", -2500, -2500, false, false},
		// The plain-ASCII and offset profiles carry NO stability marker — which is exactly why
		// their configs have to set stability.mode to "software" (and why Config refuses
		// "hardware" for them rather than failing every capture at the scale).
		{"generic_ascii", 12450, 12450, true, false},
		{"generic_ascii", 0, 0, true, false},
		{"generic_offset", 12000, 12000, true, false},
	}

	for _, tc := range cases {
		proto := normalized(t, PresetProtocol(tc.preset))
		if proto.ID != tc.preset {
			t.Fatalf("preset %q built %q", tc.preset, proto.ID)
		}

		framer := NewFramer(proto)
		var frames [][]byte
		framer.Feed(proto.SimFrame(tc.grams, tc.simStable), func(f []byte) { frames = append(frames, f) })

		if len(frames) != 1 {
			t.Fatalf("%s: expected one frame, got %d (raw %q)", tc.preset, len(frames), printable(proto.SimFrame(tc.grams, tc.simStable)))
		}
		reading, err := proto.Decode(frames[0])
		if err != nil {
			t.Fatalf("%s: decode %q: %v", tc.preset, printable(frames[0]), err)
		}
		if reading.WeightGrams != tc.want {
			t.Errorf("%s: weight %d g, want %d g (frame %q)", tc.preset, reading.WeightGrams, tc.want, printable(frames[0]))
		}
		if reading.Stable != tc.wantStable {
			t.Errorf("%s: stable %v, want %v", tc.preset, reading.Stable, tc.wantStable)
		}
	}
}

// TestFramerRejoinsSplitReads covers the commonest field failure: a cable next to a truck's
// alternator hands one frame over in two reads.
func TestFramerRejoinsSplitReads(t *testing.T) {
	proto := normalized(t, PresetProtocol("toledo_continuous"))
	frame := proto.SimFrame(12400, true)

	framer := NewFramer(proto)
	var got [][]byte
	emit := func(f []byte) { got = append(got, f) }

	for _, b := range frame {
		framer.Feed([]byte{b}, emit)
	}
	if len(got) != 1 {
		t.Fatalf("expected the frame to be reassembled, got %d frames", len(got))
	}
	if string(got[0]) != string(frame) {
		t.Fatalf("reassembled %q, want %q", printable(got[0]), printable(frame))
	}
}

// TestFramerResyncsAfterNoise covers the other half: bytes that are not part of any frame must be
// dropped without corrupting the next one.
func TestFramerResyncsAfterNoise(t *testing.T) {
	proto := normalized(t, PresetProtocol("toledo_continuous"))
	good := proto.SimFrame(12400, true)

	framer := NewFramer(proto)
	var got [][]byte
	emit := func(f []byte) { got = append(got, f) }

	framer.Feed([]byte("garbage\x01\x02half a fra"), emit)
	if len(got) != 0 {
		t.Fatalf("emitted a frame from noise: %q", printable(got[0]))
	}
	framer.Reset() // what the inter-character timeout does
	framer.Feed(good, emit)

	if len(got) != 1 || string(got[0]) != string(good) {
		t.Fatalf("expected exactly the good frame, got %d: %v", len(got), got)
	}
	if framer.dropped == 0 {
		t.Error("expected the discarded bytes to be counted")
	}
}

// TestGramsFromText pins the decimal rule, which is where a six-digit Toledo field goes wrong.
func TestGramsFromText(t *testing.T) {
	cases := []struct {
		text     string
		decimals int
		want     int64
	}{
		{"012340", 1, 1234 * 1000},  // 1234.0 kg
		{"012340", 0, 12340 * 1000}, // 12340 kg, separator-free
		{"12.340", 0, 12340 * 1000}, // a thousands point, not a decimal one
		{"12.340", 3, 12340},        // a decimal point
		{" 12400", 1, 1240 * 1000},  // 1240.0 kg
		{"  0.000", 3, 0},
	}
	for _, tc := range cases {
		got, err := gramsFromText(tc.text, tc.decimals, 1)
		if err != nil {
			t.Fatalf("%q: %v", tc.text, err)
		}
		if got != tc.want {
			t.Errorf("gramsFromText(%q, decimals=%d) = %d, want %d", tc.text, tc.decimals, got, tc.want)
		}
	}

	// A multiplier converts a machine counting in grams into a site that talks in kilograms.
	if got, _ := gramsFromText("25000", 0, 0.001); got != 25000 {
		t.Errorf("multiplier: got %d g, want 25000", got)
	}
}

// TestChecksum covers the profiles that carry one: a corrupt byte must be refused, not averaged in.
func TestChecksum(t *testing.T) {
	proto := PresetProtocol("generic_ascii")
	proto.ID = "with_checksum"
	proto.Checksum = ChecksumSpec{Type: "xor", Length: 1, Skip: 0}
	proto.Frame.EndHex = ""
	proto.Sim.FrameTemplate = "{value} {unit}\r{checksum}"
	withSum := normalized(t, proto)

	frame := withSum.SimFrame(12450, true)
	if _, err := withSum.Decode(frame); err != nil {
		t.Fatalf("a frame the simulator built must pass its own checksum: %v (raw %q)", err, printable(frame))
	}

	corrupt := append([]byte(nil), frame...)
	corrupt[1] ^= 0x01
	if _, err := withSum.Decode(corrupt); err == nil {
		t.Fatal("a corrupted frame passed the checksum")
	}
}

// TestSoftwareStability is the judge used by machines that never say "stable" themselves.
func TestSoftwareStability(t *testing.T) {
	cfg := DefaultConfig()
	cfg.Stability = StabilityConfig{Mode: "software", WindowMs: 200, ToleranceGrams: 500, MinFrames: 3, MinWeightGrams: 0, MaxWeightGrams: 200_000_000}
	cfg.Source.Type = "sim"
	proto := normalized(t, PresetProtocol("generic_ascii"))
	hub := NewHub(cfg, proto, &Stats{}, testLogger())

	// Three readings of the same weight inside the window: steady.
	for i := 0; i < 3; i++ {
		hub.Ingest(proto.SimFrame(12400, false))
		time.Sleep(10 * time.Millisecond)
	}
	if frame, _ := hub.Last(); !frame.Stable {
		t.Errorf("three agreeing readings should be stable, got %+v", frame)
	}

	// A jump beyond the tolerance is motion again.
	hub.Ingest(proto.SimFrame(18000, false))
	if frame, _ := hub.Last(); frame.Stable {
		t.Error("a 5.6 kg jump inside the window must not be stable")
	}
}

// TestCaptureRefusals covers the three refusals that protect the ledger.
func TestCaptureRefusals(t *testing.T) {
	cfg := DefaultConfig()
	cfg.Source.Type = "sim"
	cfg.Capture.AllowSimulated = false
	// The Toledo-shaped profile says "steady" itself, so the hardware path is exercised here.
	proto := normalized(t, PresetProtocol("toledo_continuous"))
	hub := NewHub(cfg, proto, &Stats{}, testLogger())

	// A capture from the simulator is refused by default, even with a reading present.
	hub.Ingest(proto.SimFrame(12400, true))
	if _, err := hub.Capture(context.Background(), ""); err == nil {
		t.Fatal("a simulated capture must be refused unless capture.allow_simulated is set")
	} else if agentErr, ok := err.(*AgentError); !ok || agentErr.Code != "SIMULATED_SOURCE" {
		t.Fatalf("expected SIMULATED_SOURCE, got %v", err)
	}

	// Allowed, the same reading is captured — and the same weight twice is ONE capture.
	cfg.Capture.AllowSimulated = true
	hub.Configure(cfg, proto)
	first, err := hub.Capture(context.Background(), "req-1")
	if err != nil {
		t.Fatalf("capture: %v", err)
	}
	if first.WeightGrams != 12400 {
		t.Errorf("captured %d g, want 12400", first.WeightGrams)
	}
	second, err := hub.Capture(context.Background(), "req-1")
	if err != nil {
		t.Fatalf("replayed capture: %v", err)
	}
	if second.CaptureID != first.CaptureID || !second.Replayed {
		t.Errorf("a replayed request_id must return the same capture, got %+v / %+v", first, second)
	}

	// An implausible reading is refused outright.
	cfg.Stability.MaxWeightGrams = 1000
	hub.Configure(cfg, proto)
	hub.Ingest(proto.SimFrame(5000, true))
	if _, err := hub.Capture(context.Background(), "req-2"); err == nil {
		t.Fatal("a reading outside the plausibility rails must be refused")
	}
}

// TestConfigRefusesUnsafeCombinations covers the config rules that keep a scale from being exposed.
func TestConfigRefusesUnsafeCombinations(t *testing.T) {
	base := DefaultConfig()
	if err := base.Normalize(); err != nil {
		t.Fatalf("the defaults must be valid: %v", err)
	}

	cases := map[string]func(*Config){
		"LAN read without the switch": func(c *Config) {
			c.Listen.Host = "192.168.1.10"
			c.Listen.AllowLANRead = false
		},
		"remote control without a password": func(c *Config) {
			c.Listen.Host = "0.0.0.0"
			c.Listen.AllowLANRead = true
			c.Listen.AllowRemoteControl = true
		},
		"sim source switched off": func(c *Config) {
			c.Source.Type = "sim"
			c.Source.Sim.Enabled = false
		},
		"unknown parity": func(c *Config) { c.Source.Serial.Parity = "sometimes" },
		"regex with a missing group": func(c *Config) {
			c.Protocol.Parse.StableGroup = "nope"
		},
	}

	for name, mutate := range cases {
		cfg := DefaultConfig()
		mutate(&cfg)
		if err := cfg.Normalize(); err == nil {
			t.Errorf("%s: expected a refusal, got none", name)
		}
	}
}

// TestPasswordHashRoundTrip guards the optional lock: setting one must not lock the owner out.
func TestPasswordHashRoundTrip(t *testing.T) {
	hash, err := hashPassword("rahasia-sekali")
	if err != nil {
		t.Fatalf("hash: %v", err)
	}
	if !verifyPassword(hash, "rahasia-sekali") {
		t.Fatal("the correct password was refused")
	}
	if verifyPassword(hash, "rahasia-salah") {
		t.Fatal("a wrong password was accepted")
	}
	if _, err := hashPassword("pendek"); err == nil {
		t.Fatal("a short password must be refused")
	}
	if verifyPassword("", "apa saja") {
		t.Fatal("an empty hash must never verify")
	}
}
