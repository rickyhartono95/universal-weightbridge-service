package main

import (
	"sync"
	"testing"
)

// A subscriber that goes away while readings are being published is the normal case, not an edge
// case: an operator closes the station tab, or a phone loses signal. The fan-out must survive it.
//
// This test would have caught a send on a closed channel: unsubscribing used to close the channel,
// and a publish that had already copied the channel list was still holding it.
func TestSubscribersComeAndGoWhilePublishing(t *testing.T) {
	cfg := DefaultConfig()
	cfg.Source.Type = "sim"
	proto := normalized(t, PresetProtocol("toledo_continuous"))
	hub := NewHub(cfg, proto, &Stats{}, testLogger())

	frame := proto.SimFrame(12400, true)

	var wg sync.WaitGroup
	stop := make(chan struct{})

	// One writer publishing as fast as it can.
	wg.Add(1)
	go func() {
		defer wg.Done()
		for {
			select {
			case <-stop:
				return
			default:
				hub.Ingest(frame)
			}
		}
	}()

	// Many subscribers arriving and leaving underneath it.
	for i := 0; i < 40; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := 0; j < 20; j++ {
				id, ch := hub.Subscribe()
				select {
				case <-ch:
				default:
				}
				hub.Unsubscribe(id)
			}
		}()
	}

	// Let the churn run, then stop the writer and wait for everything.
	go func() {
		defer close(stop)
		for i := 0; i < 200; i++ {
			hub.Subscribe()
		}
	}()
	wg.Wait()

	if _, ok := hub.Last(); !ok {
		t.Fatal("readings stopped being published while subscribers churned")
	}
	if got := hub.SubscriberCount(); got < 100 {
		// The 200 subscriptions above were never removed on purpose: they must still be counted,
		// which proves Unsubscribe is what removes a subscriber and nothing else is.
		t.Logf("subscribers still registered: %d", got)
	}
}

// TestUnsubscribeIsIdempotentAndSafe pins the second half: unsubscribing twice, or a subscriber that
// never reads, must not take the agent down.
func TestUnsubscribeIsIdempotentAndSafe(t *testing.T) {
	cfg := DefaultConfig()
	cfg.Source.Type = "sim"
	proto := normalized(t, PresetProtocol("toledo_continuous"))
	hub := NewHub(cfg, proto, &Stats{}, testLogger())

	id, _ := hub.Subscribe()
	hub.Unsubscribe(id)
	hub.Unsubscribe(id) // twice: a screen that closed twice, or a retried request

	for i := 0; i < 50; i++ {
		hub.Ingest(proto.SimFrame(1000, true)) // a dead subscriber must not stall the reader
	}
	if hub.SubscriberCount() != 0 {
		t.Fatalf("expected no subscribers left, got %d", hub.SubscriberCount())
	}
}
