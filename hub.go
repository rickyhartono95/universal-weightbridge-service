package main

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"log/slog"
	"strings"
	"sync"
	"time"
)

// Frame is one reading as the API serves it.
//
// WeightGrams is the number everything else is derived from: an integer of grams, never a float.
// A weighbridge number travels to an invoice, and 12.45 that is really 12.4499999 is a dispute
// waiting to happen.
type Frame struct {
	Seq         uint64  `json:"seq"`
	WeightGrams int64   `json:"weight_grams"`
	Weight      float64 `json:"weight"`
	Unit        string  `json:"unit"`
	Decimals    int     `json:"decimals"`
	Stable      bool    `json:"stable"`
	Motion      bool    `json:"motion"`
	Overload    bool    `json:"overload"`
	Plausible   bool    `json:"plausible"`
	Raw         string  `json:"raw"`
	SeqMs       int64   `json:"device_ts_ms"`
	AgeMs       int64   `json:"age_ms"`
	Simulated   bool    `json:"simulated"`
	Station     string  `json:"station_code"`
}

// CaptureResult is the answer to "give me one reading I can write a ticket from".
type CaptureResult struct {
	CaptureID   string  `json:"capture_id"`
	RequestID   string  `json:"request_id,omitempty"`
	WeightGrams int64   `json:"weight_grams"`
	Weight      float64 `json:"weight"`
	Unit        string  `json:"unit"`
	Decimals    int     `json:"decimals"`
	Stable      bool    `json:"stable"`
	Raw         string  `json:"raw"`
	DeviceTsMs  int64   `json:"device_ts_ms"`
	Seq         uint64  `json:"seq"`
	Simulated   bool    `json:"simulated"`
	Station     string  `json:"station_code"`
	Replayed    bool    `json:"replayed"`
}

// AgentError is a refusal the API can translate: a status, a machine-readable code, and a sentence
// written for the person at the scale.
type AgentError struct {
	Status  int
	Code    string
	Message string
}

func (e *AgentError) Error() string { return e.Code + ": " + e.Message }

func fail(status int, code, message string) *AgentError {
	return &AgentError{Status: status, Code: code, Message: message}
}

var (
	ErrNoFrames         = fail(409, "NO_FRAMES", "The indicator has not sent a single frame yet. Check the port, the baud rate and that the machine is streaming.")
	ErrNotStable        = fail(409, "MOTION_NOT_STABLE", "The weight is still moving. Wait for it to settle.")
	ErrImplausible      = fail(409, "WEIGHT_OUT_OF_RANGE", "The reading is outside the plausible range set in stability.min_weight_grams / max_weight_grams, so it looks like a cable fault rather than a weight.")
	ErrOverload         = fail(409, "DEVICE_OVERLOAD", "The indicator reports an overload.")
	ErrSimulatedCapture = fail(409, "SIMULATED_SOURCE", "The source is the simulator, so a capture would invent a weight. Set capture.allow_simulated to true only for a load test.")
	ErrCaptureBusy      = fail(409, "CAPTURE_BUSY", "Another capture is already in progress on this station.")
)

type sample struct {
	at     time.Time
	grams  int64
	stable bool
}

// Hub is the middle of the agent: it turns bytes into readings, keeps the last few thousand of
// them, hands them to subscribers, and answers captures.
//
// Everything that could be asked twice lives here rather than in the HTTP layer, because "one
// truck, one ticket" is a property of the station, not of a browser tab.
type Hub struct {
	mu    sync.RWMutex
	proto *Protocol
	cfg   Config
	stats *Stats
	log   *slog.Logger

	last    *Frame
	seq     uint64
	ring    []Frame
	ringAt  int
	ringLen int

	subs   map[int64]chan Frame
	nextID int64

	samples []sample

	captureMu sync.Mutex
	captures  map[string]CaptureResult
	window    struct {
		weight int64
		at     time.Time
		result CaptureResult
	}

	startedAt time.Time
	simulated bool
}

func NewHub(cfg Config, proto *Protocol, stats *Stats, log *slog.Logger) *Hub {
	cap := cfg.Log.RingFrames
	if cap <= 0 {
		cap = 10000
	}
	return &Hub{
		proto:     proto,
		cfg:       cfg,
		stats:     stats,
		log:       log,
		ring:      make([]Frame, cap),
		subs:      make(map[int64]chan Frame),
		captures:  make(map[string]CaptureResult),
		startedAt: time.Now(),
		simulated: cfg.Source.Type == "sim",
	}
}

// Configure swaps in a new config and profile after a live edit, keeping the readings that are
// already published: a settings change must not make the screen forget what the scale said.
func (h *Hub) Configure(cfg Config, proto *Protocol) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.cfg = cfg
	h.proto = proto
	h.simulated = cfg.Source.Type == "sim"
	h.samples = nil
}

func (h *Hub) Protocol() *Protocol {
	h.mu.RLock()
	defer h.mu.RUnlock()
	return h.proto
}

// Ingest is the only way bytes enter the agent, whether they came off a cable or the simulator.
func (h *Hub) Ingest(frame []byte) {
	h.mu.RLock()
	proto := h.proto
	h.mu.RUnlock()

	reading, err := proto.Decode(frame)
	if err != nil {
		h.stats.FramesBad.Add(1)
		if isChecksumError(err) {
			h.stats.ChecksumErrors.Add(1)
		} else {
			h.stats.ParseErrors.Add(1)
		}
		h.stats.fail(err)
		h.log.Debug("frame rejected", "raw", printable(frame), "err", err)
		return
	}
	h.publish(reading, frame)
}

func isChecksumError(err error) bool {
	return err != nil && (strings.Contains(err.Error(), "checksum is") || strings.Contains(err.Error(), "checksum field"))
}

func (h *Hub) publish(reading Reading, raw []byte) {
	h.mu.Lock()

	st := h.cfg.Stability
	plausible := reading.WeightGrams >= st.MinWeightGrams && reading.WeightGrams <= st.MaxWeightGrams
	now := time.Now()

	// Software stability is a judgement over a window, because these machines do not say how they
	// feel: the reading is stable when the last two seconds of them agree to within a tolerance.
	h.samples = append(h.samples, sample{at: now, grams: reading.WeightGrams, stable: reading.Stable})
	cutoff := now.Add(-time.Duration(st.WindowMs) * time.Millisecond)
	drop := 0
	for drop < len(h.samples) && h.samples[drop].at.Before(cutoff) {
		drop++
	}
	if drop > 0 {
		h.samples = append(h.samples[:0], h.samples[drop:]...)
	}

	stable := reading.Stable
	if st.Mode == "software" {
		stable = false
		if len(h.samples) >= st.MinFrames {
			lo, hi := h.samples[0].grams, h.samples[0].grams
			for _, s := range h.samples[1:] {
				if s.grams < lo {
					lo = s.grams
				}
				if s.grams > hi {
					hi = s.grams
				}
			}
			stable = hi-lo <= st.ToleranceGrams
		}
	}
	if !plausible || reading.Overload {
		stable = false
	}

	h.seq++
	frame := Frame{
		Seq:         h.seq,
		WeightGrams: reading.WeightGrams,
		Weight:      float64(reading.WeightGrams) / 1000,
		Unit:        reading.Unit,
		Decimals:    h.proto.Decimals,
		Stable:      stable,
		Motion:      reading.Motion || !stable,
		Overload:    reading.Overload,
		Plausible:   plausible,
		Raw:         printable(raw),
		SeqMs:       now.UnixMilli(),
		Simulated:   h.simulated,
		Station:     h.cfg.StationCode,
	}
	h.last = &frame
	h.stats.FramesOK.Add(1)
	h.stats.LastFrameAt.Store(now.UnixMilli())

	if len(h.ring) > 0 {
		h.ring[h.ringAt] = frame
		h.ringAt = (h.ringAt + 1) % len(h.ring)
		if h.ringLen < len(h.ring) {
			h.ringLen++
		}
	}

	subs := make([]chan Frame, 0, len(h.subs))
	for _, ch := range h.subs {
		subs = append(subs, ch)
	}
	h.mu.Unlock()

	for _, ch := range subs {
		select {
		case ch <- frame:
		default:
			// A subscriber that cannot keep up is dropped frames, never a stalled reader: a slow
			// browser tab must not slow the port.
		}
	}
}

// Last is the most recent reading, with its age filled in at read time.
func (h *Hub) Last() (Frame, bool) {
	h.mu.RLock()
	defer h.mu.RUnlock()
	if h.last == nil {
		return Frame{}, false
	}
	out := *h.last
	out.AgeMs = time.Since(time.UnixMilli(out.SeqMs)).Milliseconds()
	return out, true
}

// Subscribe returns a channel of readings and the id to unsubscribe with.
func (h *Hub) Subscribe() (int64, <-chan Frame) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.nextID++
	id := h.nextID
	ch := make(chan Frame, 16)
	h.subs[id] = ch
	return id, ch
}

// Unsubscribe stops a subscriber.
//
// The channel is deliberately NOT closed. A publish copies the subscriber list under the lock and
// sends outside it, so closing here would be a send on a closed channel — a panic that arrives at the
// worst possible moment, when somebody closes the station tab while a truck is being weighed. Because
// the channel is buffered and nothing sends to it once it is out of the map, a dropped subscriber is
// simply garbage collected, and its reader (if any) ends on its own request context.
func (h *Hub) Unsubscribe(id int64) {
	h.mu.Lock()
	defer h.mu.Unlock()
	delete(h.subs, id)
}

func (h *Hub) SubscriberCount() int {
	h.mu.RLock()
	defer h.mu.RUnlock()
	return len(h.subs)
}

// Ring returns readings newer than sinceSeq, oldest first.
func (h *Hub) Ring(sinceSeq uint64, limit int) []Frame {
	h.mu.RLock()
	defer h.mu.RUnlock()
	if limit <= 0 || limit > h.ringLen {
		limit = h.ringLen
	}
	out := make([]Frame, 0, limit)
	start := h.ringAt - h.ringLen
	if start < 0 {
		start += len(h.ring)
	}
	for i := 0; i < h.ringLen; i++ {
		f := h.ring[(start+i)%len(h.ring)]
		if f.Seq > sinceSeq {
			out = append(out, f)
		}
	}
	if len(out) > limit {
		out = out[len(out)-limit:]
	}
	return out
}

// Capture waits for one stable reading and answers it.
//
// Three things are guaranteed here, and each one exists because of a way a weighbridge gets its
// numbers wrong in practice:
//
//   - One at a time. Two captures in flight would let two operators write two tickets for the same
//     truck standing on the same bridge.
//   - The same weight within lock_seconds is the SAME capture, so a double click, a retry after a
//     timeout, or two tabs cannot duplicate a ticket.
//   - A request_id is remembered, so an offline queue that replays its writes is answered rather
//     than counted twice.
func (h *Hub) Capture(ctx context.Context, requestID string) (CaptureResult, error) {
	h.mu.RLock()
	simulated := h.simulated
	allowSim := h.cfg.Capture.AllowSimulated
	requireStable := h.cfg.Capture.RequireStable
	timeout := time.Duration(h.cfg.Capture.TimeoutMs) * time.Millisecond
	lockFor := time.Duration(h.cfg.Capture.LockSeconds) * time.Second
	maxGrams := h.cfg.Capture.MaxWeightGrams
	station := h.cfg.StationCode
	h.mu.RUnlock()

	if simulated && !allowSim {
		return CaptureResult{}, ErrSimulatedCapture
	}

	h.captureMu.Lock()
	defer h.captureMu.Unlock()

	if requestID != "" {
		if done, ok := h.captures[requestID]; ok {
			done.Replayed = true
			return done, nil
		}
	}

	deadline := time.Now().Add(timeout)
	var refusal error = ErrNoFrames

	for {
		if ctx.Err() != nil {
			return CaptureResult{}, fail(499, "CLIENT_GONE", "The caller went away before a stable reading arrived.")
		}
		frame, ok := h.Last()
		switch {
		case !ok:
			refusal = ErrNoFrames
		case !frame.Plausible:
			return CaptureResult{}, ErrImplausible
		case frame.Overload:
			return CaptureResult{}, ErrOverload
		case requireStable && !frame.Stable:
			refusal = ErrNotStable
		case maxGrams > 0 && frame.WeightGrams > maxGrams:
			return CaptureResult{}, fail(409, "WEIGHT_OUT_OF_RANGE", fmt.Sprintf("The reading of %d g is over the capture ceiling of %d g.", frame.WeightGrams, maxGrams))
		default:
			result := CaptureResult{
				CaptureID:   newID(),
				RequestID:   requestID,
				WeightGrams: frame.WeightGrams,
				Weight:      frame.Weight,
				Unit:        frame.Unit,
				Decimals:    frame.Decimals,
				Stable:      frame.Stable,
				Raw:         frame.Raw,
				DeviceTsMs:  frame.SeqMs,
				Seq:         frame.Seq,
				Simulated:   frame.Simulated,
				Station:     station,
			}

			// The window is checked against the reading, not the clock alone: a truck that
			// rolled on and off between two clicks is a new capture even if the seconds match.
			h.mu.Lock()
			same := lockFor > 0 && time.Since(h.window.at) <= lockFor && h.window.weight == frame.WeightGrams && h.window.result.CaptureID != ""
			previous := h.window.result
			if same {
				h.mu.Unlock()
				replay := previous
				replay.Replayed = true
				replay.RequestID = requestID
				h.remember(requestID, replay)
				return replay, nil
			}
			h.window = struct {
				weight int64
				at     time.Time
				result CaptureResult
			}{weight: frame.WeightGrams, at: time.Now(), result: result}
			h.mu.Unlock()

			h.remember(requestID, result)
			return result, nil
		}

		if time.Now().After(deadline) {
			return CaptureResult{}, refusal
		}
		select {
		case <-ctx.Done():
		case <-time.After(50 * time.Millisecond):
		}
	}
}

// remember stores the answer for a request_id so an offline queue can replay its write safely.
//
// It runs under captureMu, which Capture holds for its whole length — that is the lock that owns this
// map, and saying so here is cheaper than discovering it later. The prune keeps a station that has
// been up for months from growing the map without bound; the entries are interchangeable, so dropping
// the oldest is the same as dropping any.
func (h *Hub) remember(requestID string, result CaptureResult) {
	if requestID == "" {
		return
	}
	h.captures[requestID] = result
	if len(h.captures) <= 512 {
		return
	}
	for key := range h.captures {
		delete(h.captures, key)
		if len(h.captures) <= 256 {
			return
		}
	}
}

// StartedAt is used by /health for uptime.
func (h *Hub) StartedAt() time.Time { return h.startedAt }

// SetSimulated is called when a live config edit changes the source kind.
func (h *Hub) SetSimulated(v bool) {
	h.mu.Lock()
	h.simulated = v
	h.mu.Unlock()
}

func (h *Hub) Simulated() bool {
	h.mu.RLock()
	defer h.mu.RUnlock()
	return h.simulated
}

func (h *Hub) Config() Config {
	h.mu.RLock()
	defer h.mu.RUnlock()
	return h.cfg
}

func newID() string {
	buf := make([]byte, 16)
	if _, err := rand.Read(buf); err != nil {
		return fmt.Sprintf("%d", time.Now().UnixNano())
	}
	return hex.EncodeToString(buf)
}
