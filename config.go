// Package main is a weighbridge agent: it owns the indicator's serial port and serves the
// readings to whatever needs them, on this machine only by default.
//
// The shape of the thing is deliberate:
//
//   - One process owns the port. A COM port can be held by one process only, so every other
//     program asks this one instead of fighting over the device.
//   - Nothing about a particular indicator is compiled in. A reading is described by a protocol
//     profile in the config file (framing, how to find the weight inside a frame, what "stable"
//     looks like), so a Mettler Toledo, a CAS, an Excell or a machine nobody has heard of are the
//     same program with a different file.
//   - When there is no indicator, the simulator stands in for one — and it does so by emitting the
//     SAME BYTES the real machine would, so the parser is exercised too, not just the web layer.
//   - Configuration is open by default, because a person standing at a weighbridge with a dead
//     scale should not be locked out of their own agent. A password can be added later, and once
//     it is set every write — config, tare, zero — asks for it.
package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// ConfigVersion is bumped when a field changes meaning, never when one is added.
const ConfigVersion = 1

// Config is the whole file. Everything a machine can make different is here and nothing is
// hard-coded, which is what "universal" has to mean: the same binary ships to every site.
type Config struct {
	Version     int             `json:"version"`
	StationCode string          `json:"station_code"`
	StationName string          `json:"station_name"`
	Remarks     string          `json:"remarks"`
	Listen      ListenConfig    `json:"listen"`
	Source      SourceConfig    `json:"source"`
	Protocol    Protocol        `json:"protocol"`
	Stability   StabilityConfig `json:"stability"`
	Capture     CaptureConfig   `json:"capture"`
	Security    SecurityConfig  `json:"security"`
	Watchdog    WatchdogConfig  `json:"watchdog"`
	Log         LogConfig       `json:"log"`
}

// ListenConfig decides who can reach the agent at all.
//
// The default is loopback, and the LAN switch is separate from the control switch on purpose:
// reading a weight is harmless, zeroing a scale is not.
type ListenConfig struct {
	Host string `json:"host"`
	Port int    `json:"port"`
	// AllowLANRead lets other machines on the network subscribe to readings. It never opens the
	// control endpoints; those stay on loopback unless AllowRemoteControl is also set.
	AllowLANRead bool `json:"allow_lan_read"`
	// AllowRemoteControl is refused unless AllowLANRead is set too, and says so in Validate.
	AllowRemoteControl bool     `json:"allow_remote_control"`
	AllowedOrigins     []string `json:"allowed_origins"`
}

// SourceConfig is where the bytes come from: a serial port, or the simulator.
type SourceConfig struct {
	Type   string          `json:"type"` // "serial" | "sim"
	Serial SerialConfig    `json:"serial"`
	Sim    SimulatorConfig `json:"sim"`
}

type SerialConfig struct {
	Port     string `json:"port"` // COM3, /dev/ttyUSB0
	BaudRate int    `json:"baud_rate"`
	DataBits int    `json:"data_bits"`
	Parity   string `json:"parity"`    // none | even | odd | mark | space
	StopBits string `json:"stop_bits"` // 1 | 1.5 | 2
	// ReadTimeoutMs is how long one read waits before returning nothing.
	ReadTimeoutMs int `json:"read_timeout_ms"`
	// ReconnectMs is the pause between attempts to reopen a port that went away.
	ReconnectMs int `json:"reconnect_ms"`
}

// SimulatorConfig makes the agent pretend an indicator is connected.
//
// It is a first-class source rather than a debug flag because a weighbridge is commissioned
// before the indicator arrives, and because every protocol profile in this file should be
// provable on a laptop. Capture refuses to write a ticket from it unless AllowSimulated is set,
// so a simulated reading can never become real money by accident.
type SimulatorConfig struct {
	Enabled bool `json:"enabled"`
	// TickMs is how often a frame is emitted. A real indicator streams at 5-20 Hz.
	TickMs int `json:"tick_ms"`
	// StartGrams is the weight the simulator begins at.
	StartGrams int64 `json:"start_grams"`
	// SweepGrams is how far a sweep moves; 0 makes the weight hold still.
	SweepGrams int64 `json:"sweep_grams"`
	// StartUnstable makes the first seconds look like a truck still rolling on.
	StartUnstableMs int `json:"start_unstable_ms"`
}

type StabilityConfig struct {
	// Mode is "hardware" when the indicator itself reports motion/stable, "software" when the
	// frame carries no such bit and the agent has to judge.
	Mode string `json:"mode"`
	// WindowMs, ToleranceGrams and MinFrames describe the software judgement.
	WindowMs       int   `json:"window_ms"`
	ToleranceGrams int64 `json:"tolerance_grams"`
	MinFrames      int   `json:"min_frames"`
	// MinWeightGrams and MaxWeightGrams are plausibility rails: a frame outside them is treated as
	// noise from a bad cable, not as a weight.
	MinWeightGrams int64 `json:"min_weight_grams"`
	MaxWeightGrams int64 `json:"max_weight_grams"`
}

type CaptureConfig struct {
	TimeoutMs int `json:"timeout_ms"`
	// LockSeconds returns the SAME capture for the same weight inside this window, so a double
	// click, a retried request or two tabs cannot write two tickets for one truck.
	LockSeconds   int  `json:"lock_seconds"`
	RequireStable bool `json:"require_stable"`
	// AllowSimulated permits a capture while the simulator is the source. Off by default: a
	// simulator that can post tickets is a load test that reaches the ledger.
	AllowSimulated bool  `json:"allow_simulated"`
	MaxWeightGrams int64 `json:"max_weight_grams"`
}

// SecurityConfig is the "no password until you add one" half of the brief.
type SecurityConfig struct {
	// ConfigPasswordHash is empty by default, which means every endpoint is open. `agent
	// -set-password` fills it; `-clear-password` empties it again.
	ConfigPasswordHash string `json:"config_password_hash"`
	SessionTTLSeconds  int    `json:"session_ttl_seconds"`
}

type WatchdogConfig struct {
	Enabled bool `json:"enabled"`
	// NoFrameSeconds is how long the port may be silent before it is closed and reopened.
	NoFrameSeconds int `json:"no_frame_seconds"`
	// CheckIntervalSeconds is how often that is asked.
	CheckIntervalSeconds int `json:"check_interval_seconds"`
	// MaxReopens is how many reopen attempts in a row are tolerated before the process gives up
	// and exits, so a supervisor (systemd, nssm, Task Scheduler) restarts it clean.
	MaxReopens int `json:"max_reopens"`
	// RestartExitCode is what it exits with, so the supervisor can tell a hang from a crash.
	RestartExitCode int `json:"restart_exit_code"`
}

type LogConfig struct {
	Level string `json:"level"` // debug | info | warn | error
	// File is empty for stdout, which is what a service manager wants.
	File string `json:"file"`
	// RingFrames is how many recent readings /frames can serve for diagnosis.
	RingFrames int `json:"ring_frames"`
}

// DefaultConfig is the file written on first run.
//
// It simulates, and it says so loudly at startup, because a first run with no config and no
// indicator should still produce a running agent somebody can look at.
func DefaultConfig() Config {
	return Config{
		Version:     ConfigVersion,
		StationCode: "WB-01",
		StationName: "",
		Remarks:     "",
		Listen: ListenConfig{
			Host:           "127.0.0.1",
			Port:           8765,
			AllowLANRead:   false,
			AllowedOrigins: []string{"*"},
		},
		Source: SourceConfig{
			Type: "sim",
			Serial: SerialConfig{
				Port:          "COM3",
				BaudRate:      9600,
				DataBits:      8,
				Parity:        "none",
				StopBits:      "1",
				ReadTimeoutMs: 200,
				ReconnectMs:   3000,
			},
			Sim: SimulatorConfig{
				Enabled:         true,
				TickMs:          100,
				StartGrams:      0,
				SweepGrams:      0,
				StartUnstableMs: 2000,
			},
		},
		Protocol:  PresetProtocol("toledo_continuous"),
		Stability: StabilityConfig{Mode: "hardware", WindowMs: 2000, ToleranceGrams: 500, MinFrames: 5, MinWeightGrams: 0, MaxWeightGrams: 200_000_000},
		Capture:   CaptureConfig{TimeoutMs: 5000, LockSeconds: 3, RequireStable: true, AllowSimulated: false, MaxWeightGrams: 200_000_000},
		Security:  SecurityConfig{SessionTTLSeconds: 3600},
		Watchdog:  WatchdogConfig{Enabled: true, NoFrameSeconds: 45, CheckIntervalSeconds: 5, MaxReopens: 3, RestartExitCode: exitWatchdogGaveUp},
		Log:       LogConfig{Level: "info", RingFrames: 10000},
	}
}

// LoadConfig reads the file, creating it from the defaults when it is not there yet.
func LoadConfig(path string) (Config, bool, error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		cfg := DefaultConfig()
		if err := SaveConfig(path, cfg); err != nil {
			return cfg, true, err
		}
		return cfg, true, nil
	}
	if err != nil {
		return Config{}, false, err
	}

	// Unknown fields are refused rather than ignored: a typo in a serial setting is otherwise a
	// silent fallback to a default, which is the worst way for a weighbridge to be wrong.
	cfg := DefaultConfig()
	dec := json.NewDecoder(strings.NewReader(string(raw)))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&cfg); err != nil {
		return Config{}, false, fmt.Errorf("config %s: %w", path, err)
	}
	if err := cfg.Normalize(); err != nil {
		return Config{}, false, err
	}
	return cfg, false, nil
}

// SaveConfig writes the file atomically, so a crash mid-write cannot leave a truncated config
// where a working one used to be.
func SaveConfig(path string, cfg Config) error {
	if dir := filepath.Dir(path); dir != "" {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			return err
		}
	}
	body, err := json.MarshalIndent(cfg, "", "  ")
	if err != nil {
		return err
	}
	body = append(body, '\n')
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, body, 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}

// Normalize fills what a hand-written file may leave out, then validates.
func (c *Config) Normalize() error {
	if c.Version == 0 {
		c.Version = ConfigVersion
	}
	if c.StationCode == "" {
		c.StationCode = "WB-01"
	}
	if c.Listen.Host == "" {
		c.Listen.Host = "127.0.0.1"
	}
	if c.Listen.Port == 0 {
		c.Listen.Port = 8765
	}
	if len(c.Listen.AllowedOrigins) == 0 {
		c.Listen.AllowedOrigins = []string{"*"}
	}

	if c.Source.Type == "" {
		c.Source.Type = "serial"
	}
	s := &c.Source.Serial
	if s.Port == "" {
		s.Port = "COM3"
	}
	if s.BaudRate == 0 {
		s.BaudRate = 9600
	}
	if s.DataBits == 0 {
		s.DataBits = 8
	}
	if s.Parity == "" {
		s.Parity = "none"
	}
	if s.StopBits == "" {
		s.StopBits = "1"
	}
	if s.ReadTimeoutMs <= 0 {
		s.ReadTimeoutMs = 200
	}
	if s.ReconnectMs <= 0 {
		s.ReconnectMs = 3000
	}
	sim := &c.Source.Sim
	if sim.TickMs <= 0 {
		sim.TickMs = 100
	}

	if c.Protocol.ID == "" {
		c.Protocol = PresetProtocol("toledo_continuous")
	}
	if err := c.Protocol.Normalize(); err != nil {
		return err
	}

	if c.Stability.Mode == "" {
		c.Stability.Mode = "hardware"
	}
	if c.Stability.WindowMs <= 0 {
		c.Stability.WindowMs = 2000
	}
	if c.Stability.ToleranceGrams <= 0 {
		c.Stability.ToleranceGrams = 500
	}
	if c.Stability.MinFrames <= 0 {
		c.Stability.MinFrames = 5
	}
	if c.Stability.MaxWeightGrams == 0 {
		c.Stability.MaxWeightGrams = 200_000_000
	}
	if c.Capture.TimeoutMs <= 0 {
		c.Capture.TimeoutMs = 5000
	}
	if c.Capture.LockSeconds <= 0 {
		c.Capture.LockSeconds = 3
	}
	if c.Capture.MaxWeightGrams == 0 {
		c.Capture.MaxWeightGrams = 200_000_000
	}
	if c.Security.SessionTTLSeconds <= 0 {
		c.Security.SessionTTLSeconds = 3600
	}
	if c.Watchdog.CheckIntervalSeconds <= 0 {
		c.Watchdog.CheckIntervalSeconds = 5
	}
	if c.Watchdog.NoFrameSeconds <= 0 {
		c.Watchdog.NoFrameSeconds = 45
	}
	if c.Watchdog.MaxReopens <= 0 {
		c.Watchdog.MaxReopens = 3
	}
	if c.Watchdog.RestartExitCode == 0 {
		c.Watchdog.RestartExitCode = 2
	}
	if c.Log.Level == "" {
		c.Log.Level = "info"
	}
	if c.Log.RingFrames <= 0 {
		c.Log.RingFrames = 10000
	}
	return c.Validate()
}

// Validate refuses a config that would make the agent lie, hang or expose the scale.
//
// Every message names the field, because this text is shown by PUT /config and by the startup
// log, and a person fixing a weighbridge does not have time to guess which line is wrong.
func (c *Config) Validate() error {
	switch c.Source.Type {
	case "serial", "sim":
	default:
		return fmt.Errorf("source.type: %q is not a source; use \"serial\" or \"sim\"", c.Source.Type)
	}
	switch c.Listen.Host {
	case "127.0.0.1", "::1", "localhost":
		if c.Listen.AllowLANRead {
			return errors.New("listen.allow_lan_read is set while listen.host is loopback; name the LAN address to bind")
		}
		if c.Listen.AllowRemoteControl {
			return errors.New("listen.allow_remote_control cannot be used with a loopback host")
		}
	default:
		if !c.Listen.AllowLANRead {
			return fmt.Errorf("listen.host %q is reachable from the network but listen.allow_lan_read is false; set it to true or bind 127.0.0.1", c.Listen.Host)
		}
	}
	if c.Listen.AllowRemoteControl && c.Security.ConfigPasswordHash == "" {
		// Zeroing a scale from another machine with no password is the one combination that must
		// not exist: the write endpoints change the instrument money is measured on.
		return errors.New("listen.allow_remote_control requires a config password; run `agent -set-password` first")
	}
	if c.Listen.Port < 1 || c.Listen.Port > 65535 {
		return fmt.Errorf("listen.port: %d is out of range", c.Listen.Port)
	}
	switch c.Source.Serial.Parity {
	case "none", "even", "odd", "mark", "space":
	default:
		return fmt.Errorf("source.serial.parity: %q is not none, even, odd, mark or space", c.Source.Serial.Parity)
	}
	switch c.Source.Serial.StopBits {
	case "1", "1.5", "2":
	default:
		return fmt.Errorf("source.serial.stop_bits: %q is not 1, 1.5 or 2", c.Source.Serial.StopBits)
	}
	if c.Source.Serial.BaudRate < 75 || c.Source.Serial.BaudRate > 1_000_000 {
		return fmt.Errorf("source.serial.baud_rate: %d is not a baud rate", c.Source.Serial.BaudRate)
	}
	if c.Source.Serial.DataBits < 5 || c.Source.Serial.DataBits > 8 {
		return fmt.Errorf("source.serial.data_bits: %d is out of range (5-8)", c.Source.Serial.DataBits)
	}
	if c.Source.Type == "sim" && !c.Source.Sim.Enabled {
		return errors.New("source.type is \"sim\" but source.sim.enabled is false")
	}
	switch c.Stability.Mode {
	case "hardware", "software":
	default:
		return fmt.Errorf("stability.mode: %q is not hardware or software", c.Stability.Mode)
	}
	// A profile with no stable/motion field can never answer "is it still", so hardware mode there
	// is a permanent refusal dressed up as a setting: every capture would wait out its timeout and
	// fail with MOTION_NOT_STABLE. Say so at load time instead of at the scale.
	if c.Stability.Mode == "hardware" && !c.Protocol.HasHardwareStable() {
		return fmt.Errorf("stability.mode is \"hardware\" but protocol %q carries no stable or motion field; set stability.mode to \"software\" so the agent judges stillness from the readings", c.Protocol.ID)
	}
	if c.Stability.MinWeightGrams > c.Stability.MaxWeightGrams {
		return errors.New("stability.min_weight_grams is above stability.max_weight_grams")
	}
	if c.Capture.LockSeconds < 0 {
		return errors.New("capture.lock_seconds cannot be negative")
	}
	return nil
}
