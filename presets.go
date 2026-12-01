package main

// Presets are starting points, not authorities.
//
// An indicator's manual is the only authority on its bytes: the same model can be configured for
// gross-only or net, for continuous or on-demand output, with or without a checksum. So each preset
// here is shaped so that `GET /frames` on a real machine shows immediately whether it fits, and the
// README says to look before trusting it.
//
// A profile that is wrong does not silently produce a plausible number: the pattern either does
// not match — and /health counts a parse error — or the weight is nonsense and the plausibility
// rails in stability reject it.

// PresetNames lists what PresetProtocol accepts, for the CLI and the README.
func PresetNames() []string {
	return []string{"toledo_continuous", "generic_ascii", "generic_offset"}
}

// PresetProtocol returns a copy of a built-in profile, ready to be adjusted in config.json.
func PresetProtocol(name string) Protocol {
	switch name {
	case "generic_ascii":
		return genericASCII()
	case "generic_offset":
		return genericOffset()
	default:
		return toledoContinuous()
	}
}

// toledoContinuous is shaped like the TOLEDO Continuous mode most terminals in the field stream:
//
//	STX  status A  status B  status C  6 digits weight  6 digits tare  CR
//
// The weight field carries NO decimal point — the decimal place is a setting on the machine, which
// is why `decimals` exists and why getting it wrong turns 12.340 kg into 1.234 kg. The status
// characters are modelled here as 'S'/'M' so the simulator and the parser agree; on a real terminal
// they are control bits, and `parse.stable_true_regex` is where the operator says how that model
// spells "steady" (verify with GET /frames).
func toledoContinuous() Protocol {
	return Protocol{
		ID:          "toledo_continuous",
		Description: "STX + 3 status bytes + 6-digit weight + 6-digit tare + CR, no decimal point in the frame",
		Frame: FrameSpec{
			StartHex:           "02",
			EndHex:             "0d",
			MaxBytes:           64,
			InterCharTimeoutMs: 250,
		},
		Parse: ParseSpec{
			Type:            "regex",
			Regex:           "^\x02(?P<sign>[ +-])(?P<stable>[SM])(?P<unit>.)(?P<weight>[ 0-9]{6})(?P<tare>[ 0-9]{6})\r$",
			WeightGroup:     "weight",
			SignGroup:       "sign",
			UnitGroup:       "unit",
			StableGroup:     "stable",
			StableTrueRegex: `^S$`,
		},
		Decimals:   1,
		Unit:       "kg",
		Multiplier: 1,
		Checksum:   ChecksumSpec{Type: "none"},
		Sim: SimSpec{
			FrameTemplate: "\x02{sign}{stable}k{weight}{tare}\r",
			WeightWidth:   6,
			WeightPad:     "0",
			TareWidth:     6,
			StableToken:   "S",
			MotionToken:   "M",
			PositiveToken: " ",
			NegativeToken: "-",
		},
	}
}

// genericASCII is the shape most cheap indicators send when they are set to "print" or "continuous
// ASCII": a signed number, an optional unit, and a line ending.
//
//	12.340 kg
//	-250 kg
//
// Stable is not in the frame, so `stability.mode` has to be "software" for this one — the agent
// then judges stillness itself from the last two seconds of readings.
func genericASCII() Protocol {
	return Protocol{
		ID:          "generic_ascii",
		Description: "signed decimal number, optional unit, CR/LF — the common plain-ASCII output",
		Frame: FrameSpec{
			StartHex:           "",
			EndHex:             "0d",
			MaxBytes:           64,
			InterCharTimeoutMs: 250,
		},
		Parse: ParseSpec{
			Type:        "regex",
			Regex:       `^\s*(?P<weight>[+-]?\d+(?:[.,]\d+)?)\s*(?P<unit>kg|KG|g|t)?\s*$`,
			WeightGroup: "weight",
			UnitGroup:   "unit",
		},
		Decimals:   3,
		Unit:       "kg",
		Multiplier: 1,
		Checksum:   ChecksumSpec{Type: "none"},
		Sim: SimSpec{
			FrameTemplate: "{value} {unit}\r",
			StableToken:   "S",
			MotionToken:   "M",
			PositiveToken: "+",
			NegativeToken: "-",
		},
	}
}

// genericOffset is for machines that put the weight at fixed positions with no separator at all —
// the shape a terminal with a 7-segment display and a serial card usually has.
func genericOffset() Protocol {
	return Protocol{
		ID:          "generic_offset",
		Description: "STX + 7 fixed-width weight digits + CR; sign and motion read from fixed bytes",
		Frame: FrameSpec{
			StartHex:           "02",
			EndHex:             "0d",
			MaxBytes:           32,
			InterCharTimeoutMs: 250,
		},
		Parse: ParseSpec{
			Type: "offset",
			Offset: &OffsetSpec{
				WeightStart:     1,
				WeightLen:       7,
				SignIndex:       -1,
				StableIndex:     -1,
				StableByte:      "",
				StableFalseByte: "",
			},
		},
		Decimals:   0,
		Unit:       "kg",
		Multiplier: 1,
		Checksum:   ChecksumSpec{Type: "none"},
		Sim: SimSpec{
			FrameTemplate: "\x02{weight}\r",
			WeightWidth:   7,
			WeightPad:     "0",
			TareWidth:     7,
			StableToken:   "S",
			MotionToken:   "M",
			PositiveToken: "+",
			NegativeToken: "-",
		},
	}
}
