package main

import (
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/base64"
	"fmt"
	"strconv"
	"strings"
	"sync"
	"time"
)

// Configuration is open until somebody closes it.
//
// The default in this agent is no password at all, and that is a considered choice rather than an
// oversight: the person who needs to fix a weighbridge at 2 a.m. is standing next to it with a
// laptop, and locking them out of their own instrument is worse than the risk. What the password
// protects is not the readings — those are open on purpose, so any screen can show them — it is the
// WRITES: changing the config, zeroing the scale, taring it.
//
// `agent -set-password` turns the lock on; `agent -clear-password` turns it off again. With no
// password set, every endpoint behaves as it did before, which is what "default tidak memiliki
// password" has to mean in practice.

const pbkdf2Iterations = 210000

// hashPassword produces `pbkdf2$sha256$<iterations>$<salt>$<hash>`, the same shape the rest of this
// family of tools uses, so a hash is recognisable everywhere it turns up.
func hashPassword(password string) (string, error) {
	if len(password) < 8 {
		return "", fmt.Errorf("the password must be at least 8 characters")
	}
	salt := make([]byte, 16)
	if _, err := rand.Read(salt); err != nil {
		return "", err
	}
	sum := pbkdf2SHA256([]byte(password), salt, pbkdf2Iterations, 32)
	return fmt.Sprintf("pbkdf2$sha256$%d$%s$%s",
		pbkdf2Iterations,
		base64.RawStdEncoding.EncodeToString(salt),
		base64.RawStdEncoding.EncodeToString(sum),
	), nil
}

// verifyPassword compares in constant time, and answers false for a hash it cannot parse rather
// than pretending the password was wrong for a reason.
func verifyPassword(stored, password string) bool {
	parts := strings.Split(stored, "$")
	if len(parts) != 5 || parts[0] != "pbkdf2" || parts[1] != "sha256" {
		return false
	}
	iterations, err := strconv.Atoi(parts[2])
	if err != nil || iterations < 1000 {
		return false
	}
	salt, err := base64.RawStdEncoding.DecodeString(parts[3])
	if err != nil {
		return false
	}
	want, err := base64.RawStdEncoding.DecodeString(parts[4])
	if err != nil {
		return false
	}
	got := pbkdf2SHA256([]byte(password), salt, iterations, len(want))
	return subtle.ConstantTimeCompare(got, want) == 1
}

// pbkdf2SHA256 is PBKDF2-HMAC-SHA256, written out because the standard library has no exported
// PBKDF2 and this agent carries exactly one dependency on purpose.
func pbkdf2SHA256(password, salt []byte, iterations, keyLen int) []byte {
	var out []byte
	block := 1
	for len(out) < keyLen {
		mac := hmac.New(sha256.New, password)
		mac.Write(salt)
		mac.Write([]byte{byte(block >> 24), byte(block >> 16), byte(block >> 8), byte(block)})
		u := mac.Sum(nil)

		mix := make([]byte, len(u))
		copy(mix, u)
		for i := 1; i < iterations; i++ {
			mac = hmac.New(sha256.New, password)
			mac.Write(u)
			u = mac.Sum(nil)
			for j := range mix {
				mix[j] ^= u[j]
			}
		}
		out = append(out, mix...)
		block++
	}
	return out[:keyLen]
}

// Sessions are short-lived bearers handed out for one password.
//
// They live in memory, because a restart should not leave a token alive that nobody can revoke, and
// because the only thing this protects is a settings page on a machine in a weighbridge cabin.
type Sessions struct {
	mu     sync.Mutex
	tokens map[string]time.Time
	ttl    time.Duration
}

func NewSessions(ttl time.Duration) *Sessions {
	if ttl <= 0 {
		ttl = time.Hour
	}
	return &Sessions{tokens: make(map[string]time.Time), ttl: ttl}
}

func (s *Sessions) Issue() (string, time.Time) {
	buf := make([]byte, 32)
	if _, err := rand.Read(buf); err != nil {
		return "", time.Time{}
	}
	token := base64.RawURLEncoding.EncodeToString(buf)
	expires := time.Now().Add(s.ttl)
	s.mu.Lock()
	for tok, at := range s.tokens {
		if time.Now().After(at) {
			delete(s.tokens, tok)
		}
	}
	s.tokens[token] = expires
	s.mu.Unlock()
	return token, expires
}

func (s *Sessions) Valid(token string) bool {
	if token == "" {
		return false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	expires, ok := s.tokens[token]
	if !ok {
		return false
	}
	if time.Now().After(expires) {
		delete(s.tokens, token)
		return false
	}
	return true
}

func (s *Sessions) RevokeAll() {
	s.mu.Lock()
	s.tokens = make(map[string]time.Time)
	s.mu.Unlock()
}
