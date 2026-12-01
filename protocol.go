package main

import (
	"bytes"
	"encoding/hex"
	"errors"
	"fmt"
	"math"
	"regexp"
	"strconv"
	"strings"
)

// Protocol describes ONE indicator model: where a frame begins and ends, and how to find the
// weight, the sign and the stable flag inside it.
//
// It is data, not code. That is the whole answer to "universal": a new machine is a new block in
// config.json, never a new build. Two ways of reading a frame are supported, and between them
// they cover essentially everything an indicator emits:
//
//	regex  — named groups; use it for the delimited ASCII most machines send.
//	offset — fixed byte positions; use it for the six-digit, no-separator frames that Toledo-style
//	         terminals stream.
type Protocol struct {
	ID          string `json:"id"`
	Description string `json:"description,omitempty"`

	Frame    FrameSpec    `json:"frame"`
	Parse    ParseSpec    `json:"parse"`
	Decimals int          `json:"decimals"`
	Unit     string       `json:"unit"`
	// Multiplier scales what the machine reports into the unit above (e.g. 0.001 for grams→kg
	// when the indicator counts in grams but the site talks in kilograms).
	Multiplier float64      `json:"multiplier"`
	Checksum   ChecksumSpec `json:"checksum"`
	Sim        SimSpec      `json:"sim"`
	// Commands are the bytes this machine understands for tare, zero and clear. They are written
	// as a string with escapes ("T\r") or as hex ("0x54"), because that is how the manual spells
	// them; an empty map means the agent honestly has nothing to send.
	Commands map[string]string `json:"commands,omitempty"`

	// Compiled once at load. Unexported so the JSON stays a description of the machine rather
	// than a dump of the runtime.
	re       *regexp.Regexp
	stableRe *regexp.Regexp
	motionRe *regexp.Regexp
	overRe   *regexp.Regexp
	start    []byte
	end      []byte
}

// FrameSpec is the framing: what tells the parser where one reading stops and the next begins.
type FrameSpec struct {
	StartHex string `json:"start_hex"` // "" for none; "02" for STX
	EndHex   string `json:"end_hex"`   // "" for none; "0d" for CR
	// MaxBytes bounds a frame so a stuck stream cannot grow the buffer forever.
	MaxBytes int `json:"max_bytes"`
	// InterCharTimeoutMs discards a partial frame when the bytes stop mid-frame, which is what a
	// noisy cable does. Without it, half a frame poisons the next one.
	InterCharTimeoutMs int `json:"inter_char_timeout_ms"`
}

// ParseSpec is how one frame becomes a number.
type ParseSpec struct {
	Type string `json:"type"` // regex | offset

	Regex       string `json:"regex,omitempty"`
	WeightGroup string `json:"weight_group,omitempty"`
	SignGroup   string `json:"sign_group,omitempty"`
	UnitGroup   string `json:"unit_group,omitempty"`

	// Stable is reported by the machine itself: a group whose value matches StableTrueRegex.
	StableGroup     string `json:"stable_group,omitempty"`
	StableTrueRegex string `json:"stable_true_regex,omitempty"`
	// Motion is the same idea inverted, which is how most terminals say it.
	MotionGroup     string `json:"motion_group,omitempty"`
	MotionTrueRegex string `json:"motion_true_regex,omitempty"`
	OverloadGroup     string `json:"overload_group,omitempty"`
	OverloadTrueRegex string `json:"overload_true_regex,omitempty"`

	Offset *OffsetSpec `json:"offset,omitempty"`
}

// OffsetSpec reads a frame by position, for machines whose weight is a fixed-width run of digits
// with no separator in front of it.
type OffsetSpec struct {
	WeightStart int `json:"weight_start"`
	WeightLen   int `json:"weight_len"`
	// SignIndex is the byte holding '-' for a negative reading, or -1 when the frame has none.
	SignIndex int `json:"sign_index"`
	// StableIndex is the byte that carries the stable/motion flag, or -1.
	StableIndex     int    `json:"stable_index"`
	StableByte      string `json:"stable_byte"`       // e.g. "S"
	StableFalseByte string `json:"stable_false_byte"` // e.g. "M" or " "
}

type ChecksumSpec struct {
	Type string `json:"type"` // none | xor | sum8
	// Length is how many trailing bytes hold the checksum; Skip is how many leading bytes are not
	// included in the sum (a start byte usually is not).
	Length int  `json:"length"`
	Skip   int  `json:"skip"`
	Hex    bool `json:"hex"` // the checksum arrives as two ASCII hex digits rather than one byte
}

// SimSpec lets the simulator speak this protocol.
//
// The placeholders are filled from the weight being simulated, so the bytes that reach the parser
// are the bytes a real machine would send. A test mode that skipped the parser would prove
// nothing about the machine this profile is for.
type SimSpec struct {
	FrameTemplate  string `json:"frame_template"`
	WeightWidth    int    `json:"weight_width"`
	WeightPad      string `json:"weight_pad"`      // "0" or " "
	TareWidth      int    `json:"tare_width"`
	StableToken    string `json:"stable_token"`    // substituted for {stable}
	MotionToken    string `json:"motion_token"`    // substituted for {motion}
	PositiveToken  string `json:"positive_token"`  // substituted for {sign} when >= 0
	NegativeToken  string `json:"negative_token"`
}

// Reading is one parsed frame, in grams.
type Reading struct {
	WeightGrams int64
	Stable      bool
	Motion      bool
	Overload    bool
	Unit        string
}

// Normalize compiles the profile and fills what a hand-written block may leave out.
func (p *Protocol) Normalize() error {
	if p.ID == "" {
		return errors.New("protocol.id is empty")
	}
	if p.Unit == "" {
		p.Unit = "kg"
	}
	if p.Multiplier == 0 {
		p.Multiplier = 1
	}
	if p.Decimals < 0 {
		p.Decimals = 0
	}
	if p.Decimals > 4 {
		return fmt.Errorf("protocol.decimals: %d is more than 4; an indicator that reports finer than 0.1 g is not a weighbridge", p.Decimals)
	}
	if p.Frame.MaxBytes <= 0 {
		p.Frame.MaxBytes = 128
	}
	if p.Frame.InterCharTimeoutMs <= 0 {
		p.Frame.InterCharTimeoutMs = 250
	}
	if p.Checksum.Type == "" {
		p.Checksum.Type = "none"
	}
	switch p.Checksum.Type {
	case "none":
	case "xor", "sum8":
		if p.Checksum.Length <= 0 {
			p.Checksum.Length = 1
		}
	default:
		return fmt.Errorf("protocol.checksum.type: %q is not none, xor or sum8", p.Checksum.Type)
	}

	var err error
	if p.start, err = decodeHexOrNone(p.Frame.StartHex); err != nil {
		return fmt.Errorf("protocol.frame.start_hex: %w", err)
	}
	if p.end, err = decodeHexOrNone(p.Frame.EndHex); err != nil {
		return fmt.Errorf("protocol.frame.end_hex: %w", err)
	}

	switch p.Parse.Type {
	case "", "regex":
		p.Parse.Type = "regex"
		if p.Parse.Regex == "" {
			return errors.New("protocol.parse.regex is empty; a regex profile needs a pattern")
		}
		if p.re, err = regexp.Compile(p.Parse.Regex); err != nil {
			return fmt.Errorf("protocol.parse.regex: %w", err)
		}
		if p.Parse.WeightGroup == "" {
			return errors.New("protocol.parse.weight_group is empty; the parser would have nothing to read")
		}
		if p.re.SubexpIndex(p.Parse.WeightGroup) < 0 {
			return fmt.Errorf("protocol.parse.weight_group: the regex has no group named %q", p.Parse.WeightGroup)
		}
		for name, group := range map[string]string{
			"sign_group": p.Parse.SignGroup, "unit_group": p.Parse.UnitGroup,
			"stable_group": p.Parse.StableGroup, "motion_group": p.Parse.MotionGroup,
			"overload_group": p.Parse.OverloadGroup,
		} {
			if group != "" && p.re.SubexpIndex(group) < 0 {
				return fmt.Errorf("protocol.parse.%s: the regex has no group named %q", name, group)
			}
		}
	case "offset":
		if p.Parse.Offset == nil {
			return errors.New("protocol.parse.type is \"offset\" but protocol.parse.offset is missing")
		}
		if p.Parse.Offset.WeightLen <= 0 {
			return errors.New("protocol.parse.offset.weight_len must be at least 1")
		}
		if p.Parse.Offset.WeightStart < 0 {
			return errors.New("protocol.parse.offset.weight_start cannot be negative")
		}
	default:
		return fmt.Errorf("protocol.parse.type: %q is not regex or offset", p.Parse.Type)
	}

	if p.Parse.StableTrueRegex != "" {
		if p.stableRe, err = regexp.Compile(p.Parse.StableTrueRegex); err != nil {
			return fmt.Errorf("protocol.parse.stable_true_regex: %w", err)
		}
	}
	if p.Parse.MotionTrueRegex != "" {
		if p.motionRe, err = regexp.Compile(p.Parse.MotionTrueRegex); err != nil {
			return fmt.Errorf("protocol.parse.motion_true_regex: %w", err)
		}
	}
	if p.Parse.OverloadTrueRegex != "" {
		if p.overRe, err = regexp.Compile(p.Parse.OverloadTrueRegex); err != nil {
			return fmt.Errorf("protocol.parse.overload_true_regex: %w", err)
		}
	}

	if p.Sim.FrameTemplate == "" {
		return errors.New("protocol.sim.frame_template is empty; without it the simulator cannot speak this profile")
	}
	if p.Sim.WeightWidth <= 0 {
		p.Sim.WeightWidth = 6
	}
	if p.Sim.WeightPad == "" {
		p.Sim.WeightPad = "0"
	}
	if p.Sim.TareWidth <= 0 {
		p.Sim.TareWidth = p.Sim.WeightWidth
	}
	if p.Sim.StableToken == "" {
		p.Sim.StableToken = "S"
	}
	if p.Sim.MotionToken == "" {
		p.Sim.MotionToken = "M"
	}
	if p.Sim.PositiveToken == "" {
		p.Sim.PositiveToken = "+"
	}
	if p.Sim.NegativeToken == "" {
		p.Sim.NegativeToken = "-"
	}
	return nil
}

// HasHardwareStable says whether this profile can answer "is it stable" from the machine itself.
func (p *Protocol) HasHardwareStable() bool {
	return p.Parse.StableGroup != "" || p.Parse.MotionGroup != "" ||
		(p.Parse.Offset != nil && p.Parse.Offset.StableIndex >= 0)
}

func decodeHexOrNone(s string) ([]byte, error) {
	s = strings.TrimSpace(s)
	if s == "" {
		return nil, nil
	}
	b, err := hex.DecodeString(s)
	if err != nil {
		return nil, fmt.Errorf("%q is not hex (try \"0d\" for CR)", s)
	}
	return b, nil
}

// Framer turns a byte stream into frames.
//
// A serial line is not a sequence of messages, it is a sequence of bytes, and a cable that picks
// up interference hands over half a frame as readily as a whole one. So framing is a small state
// machine with a resync rule: a start byte always begins a new frame, and a frame that outgrows
// MaxBytes is abandoned at the next start byte rather than growing.
type Framer struct {
	start    []byte
	end      []byte
	maxBytes int
	buf      []byte
	dropped  uint64
}

func NewFramer(p *Protocol) *Framer {
	return &Framer{start: p.start, end: p.end, maxBytes: p.Frame.MaxBytes}
}

// Feed appends bytes and calls emit once per complete frame.
func (f *Framer) Feed(chunk []byte, emit func(frame []byte)) {
	f.buf = append(f.buf, chunk...)

	for {
		if len(f.start) > 0 {
			idx := bytes.Index(f.buf, f.start)
			if idx < 0 {
				// Nothing that could begin a frame: keep the tail in case the start byte is split
				// across two reads, but never keep more than a start byte's worth.
				if keep := len(f.start) - 1; len(f.buf) > keep {
					f.dropped += uint64(len(f.buf) - keep)
					f.buf = append(f.buf[:0], f.buf[len(f.buf)-keep:]...)
				}
				return
			}
			if idx > 0 {
				f.dropped += uint64(idx)
				f.buf = f.buf[idx:]
			}
		}

		if len(f.end) > 0 {
			from := len(f.start)
			idx := bytes.Index(f.buf[from:], f.end)
			if idx < 0 {
				if len(f.buf) > f.maxBytes {
					f.dropped += uint64(len(f.buf))
					f.buf = f.buf[:0]
					return
				}
				return
			}
			stop := from + idx + len(f.end)
			frame := make([]byte, stop)
			copy(frame, f.buf[:stop])
			f.buf = f.buf[stop:]
			emit(frame)
			continue
		}

		// No end byte: a read is a frame, which is what a machine that just streams numbers does.
		if len(f.buf) == 0 {
			return
		}
		if len(f.buf) > f.maxBytes {
			f.dropped += uint64(len(f.buf))
			f.buf = f.buf[:0]
			return
		}
		frame := make([]byte, len(f.buf))
		copy(frame, f.buf)
		f.buf = f.buf[:0]
		emit(frame)
		return
	}
}

// Reset throws away a partial frame, which is what an inter-character timeout means.
func (f *Framer) Reset() {
	if len(f.buf) > 0 {
		f.dropped += uint64(len(f.buf))
	}
	f.buf = f.buf[:0]
}

// Decode turns one frame into a reading.
func (p *Protocol) Decode(frame []byte) (Reading, error) {
	if err := p.checkChecksum(frame); err != nil {
		return Reading{}, err
	}

	var (
		weightText string
		negative   bool
		stable     bool
		motion     bool
		overload   bool
		unit       = p.Unit
	)

	if p.Parse.Type == "offset" {
		o := p.Parse.Offset
		if len(frame) < o.WeightStart+o.WeightLen {
			return Reading{}, fmt.Errorf("frame is %d bytes, the weight sits at %d+%d", len(frame), o.WeightStart, o.WeightLen)
		}
		weightText = string(frame[o.WeightStart : o.WeightStart+o.WeightLen])
		if o.SignIndex >= 0 && o.SignIndex < len(frame) && frame[o.SignIndex] == '-' {
			negative = true
		}
		if o.StableIndex >= 0 && o.StableIndex < len(frame) {
			at := string(frame[o.StableIndex])
			switch {
			case o.StableByte != "":
				stable = at == o.StableByte
			case o.StableFalseByte != "":
				stable = at != o.StableFalseByte
			}
			motion = !stable
		}
	} else {
		m := p.re.FindSubmatch(frame)
		if m == nil {
			return Reading{}, fmt.Errorf("frame %q does not match the profile's pattern", printable(frame))
		}
		group := func(name string) string {
			if name == "" {
				return ""
			}
			i := p.re.SubexpIndex(name)
			if i < 0 || i >= len(m) {
				return ""
			}
			return string(m[i])
		}
		weightText = group(p.Parse.WeightGroup)
		sign := group(p.Parse.SignGroup)
		negative = strings.Contains(sign, "-")
		if u := group(p.Parse.UnitGroup); u != "" {
			if expanded := expandUnit(u); expanded != "" {
				unit = expanded
			}
		}
		if g := group(p.Parse.StableGroup); g != "" && p.stableRe != nil {
			stable = p.stableRe.MatchString(g)
		}
		if g := group(p.Parse.MotionGroup); g != "" && p.motionRe != nil {
			motion = p.motionRe.MatchString(g)
			stable = !motion
		}
		if g := group(p.Parse.OverloadGroup); g != "" && p.overRe != nil {
			overload = p.overRe.MatchString(g)
		}
	}

	grams, err := gramsFromText(weightText, p.Decimals, p.Multiplier)
	if err != nil {
		return Reading{}, err
	}
	if negative || strings.HasPrefix(strings.TrimSpace(weightText), "-") {
		grams = -grams
	}
	return Reading{WeightGrams: grams, Stable: stable, Motion: motion, Overload: overload, Unit: unit}, nil
}

// expandUnit turns the single character most terminals send for their unit into a word.
//
// A Toledo status byte carries "k" for kilograms, not "kg", and a screen that printed "12.4 k"
// would look broken to every operator who saw it.
func expandUnit(raw string) string {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "k", "kg":
		return "kg"
	case "g":
		return "g"
	case "t":
		return "t"
	case "l", "lb":
		return "lb"
	case "":
		return ""
	default:
		return strings.ToLower(strings.TrimSpace(raw))
	}
}

// gramsFromText reads a number out of whatever the machine put in the field.
//
// Separators are the interesting part. With decimals configured, a '.' or ',' IS the decimal point
// ("13.5" is thirteen and a half). With decimals 0, the same character can only be a thousands
// separator ("12.340" is twelve thousand three hundred and forty) — which is exactly the reading a
// Toledo-style six-digit field needs.
func gramsFromText(text string, decimals int, multiplier float64) (int64, error) {
	cleaned := strings.Map(func(r rune) rune {
		switch {
		case r >= '0' && r <= '9':
			return r
		case r == '-', r == '+', r == ' ', r == '.', r == ',':
			return -1
		default:
			return -1
		}
	}, text)
	if cleaned == "" {
		return 0, fmt.Errorf("no digits in the weight field %q", text)
	}
	digits, err := strconv.ParseInt(cleaned, 10, 64)
	if err != nil {
		return 0, fmt.Errorf("weight field %q is not a number", text)
	}
	if multiplier == 0 {
		multiplier = 1
	}
	value := float64(digits) * multiplier / math.Pow10(decimals)
	return int64(math.Round(value * 1000)), nil
}

func (p *Protocol) checkChecksum(frame []byte) error {
	if p.Checksum.Type == "none" {
		return nil
	}
	n := p.Checksum.Length
	width := n
	if p.Checksum.Hex {
		width = 2 * n
	}
	if len(frame) <= p.Checksum.Skip+width {
		return errors.New("frame is too short to carry its checksum")
	}
	body := frame[p.Checksum.Skip : len(frame)-width]
	var sum byte
	if p.Checksum.Type == "xor" {
		for _, b := range body {
			sum ^= b
		}
	} else {
		for _, b := range body {
			sum += b
		}
	}
	tail := frame[len(frame)-width:]
	if p.Checksum.Hex {
		want, err := strconv.ParseUint(strings.ToUpper(string(tail)), 16, 8)
		if err != nil {
			return fmt.Errorf("checksum field %q is not hex", printable(tail))
		}
		if byte(want) != sum {
			return fmt.Errorf("checksum is %02X, the frame says %02X", sum, byte(want))
		}
		return nil
	}
	var got byte
	for _, b := range tail {
		got = b
	}
	if got != sum {
		return fmt.Errorf("checksum is %02X, the frame says %02X", sum, got)
	}
	return nil
}

// SimFrame builds the bytes a real machine of this profile would send, so the simulator exercises
// the parser rather than bypassing it.
func (p *Protocol) SimFrame(grams int64, stable bool) []byte {
	negative := grams < 0
	value := grams
	if negative {
		value = -value
	}
	// The machine's own digits: whole units scaled by its declared decimals, rounded rather than
	// truncated so 12.450 kg sent with one decimal reads as 12.5 rather than 12.4.
	digits := strconv.FormatInt((value*pow10int(p.Decimals)+500)/1000, 10)
	if len(digits) < p.Sim.WeightWidth {
		digits = strings.Repeat(p.Sim.WeightPad, p.Sim.WeightWidth-len(digits)) + digits
	}
	if len(digits) > p.Sim.WeightWidth {
		digits = digits[len(digits)-p.Sim.WeightWidth:]
	}
	// `{value}` is the same number with its decimal point in place, for the profiles whose frame
	// carries one (most plain-ASCII machines).
	withPoint := digits
	if p.Decimals > 0 {
		cut := len(withPoint) - p.Decimals
		if cut <= 0 {
			withPoint = "0." + strings.Repeat("0", -cut) + withPoint
		} else {
			withPoint = withPoint[:cut] + "." + withPoint[cut:]
		}
	}
	if negative {
		withPoint = "-" + withPoint
	}
	tare := strings.Repeat(p.Sim.WeightPad, p.Sim.TareWidth)
	if tare == "" {
		tare = "0"
	}

	sign, steady, moving := p.Sim.PositiveToken, p.Sim.StableToken, p.Sim.MotionToken
	if negative {
		sign = p.Sim.NegativeToken
	}
	if !stable {
		steady, moving = moving, steady
	}

	out := p.Sim.FrameTemplate
	out = strings.ReplaceAll(out, "{sign}", sign)
	out = strings.ReplaceAll(out, "{stable}", steady)
	out = strings.ReplaceAll(out, "{motion}", moving)
	out = strings.ReplaceAll(out, "{weight}", digits)
	out = strings.ReplaceAll(out, "{value}", withPoint)
	out = strings.ReplaceAll(out, "{tare}", tare)
	out = strings.ReplaceAll(out, "{unit}", p.Unit)
	// The checksum placeholder is a marker, not content: the bytes are appended below, after the
	// rest of the frame exists.
	out = strings.ReplaceAll(out, "{checksum}", "")

	frame := []byte(unescapeTemplate(out))
	if p.Checksum.Type != "none" && strings.Contains(p.Sim.FrameTemplate, "{checksum}") {
		frame = append(frame, checksumFor(p, frame)...)
	}
	return frame
}

func pow10int(n int) int64 {
	out := int64(1)
	for i := 0; i < n; i++ {
		out *= 10
	}
	return out
}

func checksumFor(p *Protocol, body []byte) []byte {
	if len(body) <= p.Checksum.Skip {
		return nil
	}
	slice := body[p.Checksum.Skip:]
	var sum byte
	if p.Checksum.Type == "xor" {
		for _, b := range slice {
			sum ^= b
		}
	} else {
		for _, b := range slice {
			sum += b
		}
	}
	if p.Checksum.Hex {
		return []byte(strings.ToUpper(hex.EncodeToString([]byte{sum})))
	}
	return []byte{sum}
}

// unescapeTemplate understands \x02, \r, \n and \t, because a config file is written by a person
// and a person thinks in CR and STX, not in raw control characters.
func unescapeTemplate(s string) string {
	var b strings.Builder
	for i := 0; i < len(s); i++ {
		if s[i] != '\\' || i+1 >= len(s) {
			b.WriteByte(s[i])
			continue
		}
		switch s[i+1] {
		case 'r':
			b.WriteByte('\r')
			i++
		case 'n':
			b.WriteByte('\n')
			i++
		case 't':
			b.WriteByte('\t')
			i++
		case '0':
			b.WriteByte(0)
			i++
		case 'x':
			if i+3 < len(s) {
				if v, err := strconv.ParseUint(s[i+2:i+4], 16, 8); err == nil {
					b.WriteByte(byte(v))
					i += 3
					continue
				}
			}
			b.WriteByte(s[i])
		default:
			b.WriteByte(s[i])
		}
	}
	return b.String()
}

// printable makes a frame safe to put in a log line or an error message.
func printable(b []byte) string {
	var out strings.Builder
	for _, c := range b {
		switch {
		case c == '\r':
			out.WriteString("\\r")
		case c == '\n':
			out.WriteString("\\n")
		case c < 0x20 || c > 0x7e:
			fmt.Fprintf(&out, "\\x%02x", c)
		default:
			out.WriteByte(c)
		}
	}
	return out.String()
}
