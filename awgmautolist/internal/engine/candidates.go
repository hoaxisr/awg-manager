// Candidate publication, automatic write gating and user actions.
package engine

import (
	"context"
	"fmt"
	"time"

	"github.com/hoaxisr/awg-manager/awgmautolist/internal/awgm"
	"github.com/hoaxisr/awg-manager/awgmautolist/internal/capture"
	"github.com/hoaxisr/awg-manager/awgmautolist/internal/config"
	"github.com/hoaxisr/awg-manager/awgmautolist/internal/model"
	"github.com/hoaxisr/awg-manager/awgmautolist/internal/probe"
	"github.com/hoaxisr/awg-manager/awgmautolist/internal/store"
)

// publishDecision stores a candidate card under commitMu. persist controls
// whether the store writes to flash: intermediate checking states stay in
// memory only. A stale attempt never writes, and a candidate whose state
// advanced beyond checking (user action or previous decision) cannot be
// resurrected by a late result.
func (e *Engine) publishDecision(att *attempt, key string, cand model.Candidate, state model.CandidateState, persist bool) bool {
	e.commitMu.Lock()
	defer e.commitMu.Unlock()
	if !att.valid(e) {
		e.debugf("%s decision stale, no write for %s", att.id, key)
		return false
	}
	cand.State = state
	cand.LastAt = time.Now()
	var stored bool
	perr := e.deps.State.Update(persist, func(s *store.State) {
		existing, ok := s.Candidates[key]
		if ok && existing.State != model.CandidateChecking {
			// A decided candidate keeps its state; a repeated waiting card
			// is a no-op.
			stored = existing.State == state
			return
		}
		s.Candidates[key] = cand
		stored = true
	})
	if perr != nil {
		e.setLastError(fmt.Sprintf("%s state write: %v", att.id, perr))
	}
	return stored
}

// resolveTunnel returns the explicitly configured tunnel used for checks and rules.
func (e *Engine) resolveTunnel(ctx context.Context, cfg config.Config) (awgm.Tunnel, error) {
	if cfg.TargetInterface == "" {
		return awgm.Tunnel{}, ErrNoTunnel
	}
	tunnel := awgm.Tunnel{Interface: cfg.TargetInterface, Enabled: true}
	e.mu.Lock()
	e.tunnelInterface = tunnel.Interface
	e.tunnelOutbound = tunnel.Outbound
	e.mu.Unlock()
	return tunnel, nil
}

// autoAdd performs the gated automatic write. Every gate is re-checked under
// commitMu immediately before the writer call, so a user action, a
// configuration change, a WAN outage or a budget change cannot slip between
// the checks and the write:
//   - tunnel probe enabled, AutoAdd enabled and tunnel verdict reachable;
//   - not a manual recheck: the decision belongs to the user;
//   - current decision generation;
//   - fresh WAN reachable on the same direct path;
//   - budget: at most 50 actual new additions in the rolling hour.
//
// A write error never moves the candidate to added: the card stays in its
// previous working state, carries the error and is completed idempotently
// by a later add.
func (e *Engine) autoAdd(att *attempt, cand *model.Candidate, directPath awgm.DirectPath, manual bool) bool {
	if cand.Tunnel.Verdict != model.VerdictReachable {
		return false
	}
	e.commitMu.Lock()
	defer e.commitMu.Unlock()

	refuse := func(reason string) {
		e.logf("%s auto-add refused: %s", att.id, reason)
	}
	cfg := e.deps.Config.Config()
	if !cfg.TunnelProbe || !cfg.AutoAdd {
		refuse("autoAdd is disabled in configuration")
		return false
	}
	if manual {
		refuse("manual recheck: the decision belongs to the user")
		return false
	}
	if e.deps.Writer == nil {
		refuse(ErrNoWriter.Error())
		e.setLastError(ErrNoWriter.Error())
		return false
	}
	if att.ctx.Err() != nil || e.gen.Load() != att.generation {
		refuse("decision is stale")
		return false
	}
	if e.additionsUsed() >= cfg.AddsPerHour {
		refuse(ErrAddLimit.Error())
		e.setLastError(fmt.Sprintf("%s auto-add: %v", att.id, ErrAddLimit))
		return false
	}
	wan := e.deps.Probes.CheckWAN(att.ctx, cfg.WANCheckURL, probe.Path{Interface: directPath.Interface})
	if wan.Verdict != model.VerdictReachable {
		refuse(fmt.Sprintf("fresh WAN %s before write", wan.Verdict))
		return false
	}

	iface := cand.TargetInterface
	if iface == "" {
		tunnel, err := e.resolveTunnel(att.ctx, cfg)
		if err != nil {
			refuse(err.Error())
			return false
		}
		iface = tunnel.Interface
	}

	result, err := e.deps.Writer.Add(att.ctx, cand.Target, iface)
	if err != nil {
		// Any write error leaves the candidate in its previous working
		// state: not added, not dropped. The error is carried on the card
		// and journaled. Partially written route objects are NOT rolled
		// back: a retry completes the same operation idempotently, and a
		// destination entry that was really created spends the rolling
		// budget exactly once.
		cand.LastError = err.Error()
		e.setLastError(fmt.Sprintf("%s writer: %v", att.id, err))
		e.errorf("%s auto-add write failed: %v", att.id, err)
		failed := *cand
		failed.TargetInterface = iface
		failed.TargetOutbound = result.Outbound
		updateErr := e.deps.State.Update(true, func(s *store.State) {
			if result.NewEntry {
				s.Additions = append(s.Additions, time.Now())
			}
			s.History = append(s.History, historyEntry(failed, "added", "auto", "error: "+err.Error()))
		})
		if updateErr != nil {
			e.setLastError(fmt.Sprintf("%s state write: %v", att.id, updateErr))
		}
		return false
	}
	cand.LastError = ""

	stored := false
	updateErr := e.deps.State.Update(true, func(s *store.State) {
		if existing, ok := s.Candidates[cand.ID]; ok && existing.State != model.CandidateChecking {
			return // a user decision appeared first: keep it
		}
		cand.State = model.CandidateAdded
		cand.TargetInterface = iface
		if result.Outbound != "" {
			cand.TargetOutbound = result.Outbound
		}
		cand.LastAt = time.Now()
		s.Candidates[cand.ID] = *cand
		stored = true
		if result.NewEntry {
			// Confirmed new destination: spend the rolling budget once. Owner/
			// outbound repairs and duplicate no-ops are free.
			s.Additions = append(s.Additions, time.Now())
			s.History = append(s.History, historyEntry(*cand, "added", "auto", ""))
		}
	})
	if updateErr != nil {
		e.setLastError(fmt.Sprintf("%s state write: %v", att.id, updateErr))
	}
	if result.Persisted {
		e.logf("%s auto-added %s via %s (%s)", att.id, cand.ID, iface, result.Outbound)
	} else {
		e.debugf("%s auto-add was a duplicate, no budget spent", att.id)
	}
	return stored
}

// historyEntry builds one history record for a candidate.
func historyEntry(cand model.Candidate, action, source, note string) model.HistoryEntry {
	entry := model.HistoryEntry{
		At:        time.Now(),
		Domain:    cand.Target.Domain,
		Host:      cand.Target.Host,
		IP:        cand.Target.IP,
		Network:   cand.Target.Network,
		Port:      cand.Target.Port,
		Action:    action,
		Source:    source,
		ClientIP:  cand.ClientIP,
		ClientMAC: cand.ClientMAC,
		Interface: cand.TargetInterface,
		Outbound:  cand.TargetOutbound,
		Reason:    cand.Reason,
	}
	switch {
	case note != "":
		entry.Result = note
	case action == "added" || action == "removed":
		entry.Result = "ok"
	}
	return entry
}

// pruneBlockedCandidates removes legacy waiting cards that can use neither
// direct nor tunnel. Added rules and rejected user decisions are preserved.
func (e *Engine) pruneBlockedCandidates(cfg config.Config) {
	if !cfg.TunnelProbe {
		return
	}
	var ids []string
	for id, candidate := range e.deps.State.Snapshot(time.Now()).Candidates {
		if candidate.State == model.CandidateWaiting &&
			candidate.Direct.Verdict == model.VerdictBlocked && candidate.Tunnel.Verdict == model.VerdictBlocked {
			ids = append(ids, id)
		}
	}
	if len(ids) == 0 {
		return
	}
	e.commitMu.Lock()
	defer e.commitMu.Unlock()
	if err := e.deps.State.Update(true, func(s *store.State) {
		for _, id := range ids {
			delete(s.Candidates, id)
		}
	}); err != nil {
		e.setLastError("legacy blocked candidates prune: " + err.Error())
	}
}

// discardCandidate removes a decision card without touching routing rules or
// adding a history event. It is used when both usable paths are blocked.
func (e *Engine) discardCandidate(att *attempt, key string) {
	e.commitMu.Lock()
	defer e.commitMu.Unlock()
	if !att.valid(e) {
		return
	}
	if err := e.deps.State.Update(true, func(s *store.State) {
		delete(s.Candidates, key)
	}); err != nil {
		e.setLastError(fmt.Sprintf("%s candidate discard: %v", att.id, err))
		return
	}
	e.logf("%s direct+tunnel blocked, candidate discarded: %s", att.id, key)
}

// ClearHistory clears only the persisted event journal. Candidates, routing
// rules and the rolling addition budget deliberately remain untouched.
func (e *Engine) ClearHistory() error {
	if !e.Running() {
		return ErrStopped
	}
	e.commitMu.Lock()
	defer e.commitMu.Unlock()
	if err := e.deps.State.Update(true, func(s *store.State) {
		s.History = []model.HistoryEntry{}
	}); err != nil {
		e.setLastError("history clear: " + err.Error())
		return err
	}
	e.logf("history cleared")
	return nil
}

// User actions ------------------------------------------------------------

// Add adds a candidate manually. A manual add does not require tunnel proof;
// only a tunnel interface is needed for the writer mapping. Idempotent: an
// already added candidate is not written twice. The rolling hourly limit
// covers manual and automatic additions alike and is checked immediately
// before the writer call. Any write error leaves the candidate in its
// previous state with the error on the card; a retry completes the same
// operation idempotently.
func (e *Engine) Add(ctx context.Context, id string) error {
	if err := e.singboxUnavailable(); err != nil {
		return err
	}
	return e.userAction(ctx, id, "added", false, func(cand model.Candidate) (model.Candidate, string, bool, error) {
		if cand.State == model.CandidateAdded {
			return cand, "", false, nil // already routed: no second write
		}
		if e.additionsUsed() >= e.deps.Config.Config().AddsPerHour {
			return cand, "", false, ErrAddLimit
		}
		if e.deps.Writer == nil {
			return cand, "", false, ErrNoWriter
		}
		tunnel, err := e.resolveTunnel(ctx, e.deps.Config.Config())
		if err != nil {
			return cand, "", false, err
		}
		result, err := e.deps.Writer.Add(ctx, cand.Target, tunnel.Interface)
		if result.Outbound != "" {
			cand.TargetOutbound = result.Outbound
		} else {
			cand.TargetOutbound = tunnel.Outbound
		}
		if err != nil {
			// The candidate keeps its state; userAction journals the error
			// and stores it on the card. A destination entry that was really
			// created spends the rolling budget once, so the idempotent
			// retry of the same add is free.
			cand.LastError = err.Error()
			if result.NewEntry {
				e.spendAddition()
			}
			return cand, "", false, err
		}
		cand.State = model.CandidateAdded
		cand.TargetInterface = tunnel.Interface
		cand.LastError = ""
		if result.NewEntry {
			e.spendAddition()
			return cand, "", false, nil
		}
		return cand, "duplicate: rule already present", false, nil
	})
}

// Dismiss hides a candidate while it is still being checked or waiting. A
// routed (added) candidate is not hidden by a dismissal. Idempotent: a
// candidate that does not exist yet is still marked rejected when it appears,
// so this action also blocks the attempt in flight. Returns ErrNotFound only
// when no card exists and no attempt is running.
func (e *Engine) Dismiss(id string) error {
	return e.userAction(context.Background(), id, "dismissed", false, func(cand model.Candidate) (model.Candidate, string, bool, error) {
		switch cand.State {
		case model.CandidateRejected:
			return cand, "", false, nil
		case model.CandidateAdded:
			return cand, "", false, ErrInvalidState
		}
		cand.State = model.CandidateRejected
		return cand, "", false, nil
	})
}

// Delete forgets a candidate and removes an owned rule only if this module
// added it. Idempotent: deleting an already removed candidate does nothing.
func (e *Engine) Delete(ctx context.Context, id string) error {
	if err := e.singboxUnavailable(); err != nil {
		return err
	}
	return e.userAction(ctx, id, "removed", true, func(cand model.Candidate) (model.Candidate, string, bool, error) {
		if cand.State == model.CandidateAdded {
			if e.deps.Writer == nil {
				return cand, "", false, ErrNoWriter
			}
			result, err := e.deps.Writer.Remove(ctx, cand.Target, removeKey(cand))
			if err != nil {
				if result.Persisted {
					cand.LastError = err.Error()
					return cand, "", true, err
				}
				return cand, "", false, err
			}
		}
		return cand, "", true, nil
	})
}

// Forget drops the candidate card without touching routing rules.
func (e *Engine) Forget(id string) error {
	return e.userAction(context.Background(), id, "forgotten", true, func(cand model.Candidate) (model.Candidate, string, bool, error) {
		return cand, "", true, nil
	})
}

// Restore returns a rejected candidate to waiting. Idempotent.
func (e *Engine) Restore(id string) error {
	return e.userAction(context.Background(), id, "restored", false, func(cand model.Candidate) (model.Candidate, string, bool, error) {
		if cand.State != model.CandidateRejected {
			return cand, "", false, nil
		}
		cand.State = model.CandidateWaiting
		return cand, "", false, nil
	})
}

// Recheck reruns the active checks of one stored candidate: checking,
// waiting and rejected cards go through the full decision pipeline, added
// entries rerun the probes only and keep their state — only the evidence
// fields are refreshed. The call is synchronous: the checks may take up to
// ~30s (probe timeouts), the operational API and the panel proxy allow that.
// The request context does not govern the checks: once accepted, a recheck
// always writes its outcome, so the store is never left with a card stuck in
// checking because the UI closed.
func (e *Engine) Recheck(ctx context.Context, id string) error {
	if err := e.singboxUnavailable(); err != nil {
		return err
	}
	if !e.Running() {
		return ErrStopped
	}
	e.commitMu.Lock()
	cand, exists := e.deps.State.Snapshot(time.Now()).Candidates[id]
	if !exists {
		e.commitMu.Unlock()
		return ErrNotFound
	}
	// The previous attempt for this candidate is authoritative no longer: a
	// late decision must not overwrite the fresh rerun that starts below.
	e.cancelCandidateAttempt(id)
	e.commitMu.Unlock()
	e.waitCandidateAttemptStopped(id, 2*time.Second)

	// Re-read under commitMu: a user action may have changed or removed the
	// card while the previous attempt was unwinding.
	e.commitMu.Lock()
	cand, exists = e.deps.State.Snapshot(time.Now()).Candidates[id]
	if !exists {
		e.commitMu.Unlock()
		return ErrNotFound
	}
	probeCtx := context.WithoutCancel(e.baseCtx)
	if cand.State == model.CandidateAdded {
		e.commitMu.Unlock()
		return e.recheckAdded(probeCtx, id, cand)
	}

	// A fresh attempt under the current generation, bypassing the admission
	// drop of a decided candidate: the state is reset to checking first, so
	// beginAttempt sees a checking card and the publishDecision gate passes.
	previousState := cand.State
	cand.State = model.CandidateChecking
	cand.Coverage = model.CoverageEvidence{}
	cand.Direct = model.CheckEvidence{Verdict: model.VerdictNotChecked}
	cand.WAN = model.CheckEvidence{Verdict: model.VerdictNotChecked}
	cand.Tunnel = model.CheckEvidence{Verdict: model.VerdictNotChecked}
	perr := e.deps.State.Update(false, func(s *store.State) {
		s.Candidates[id] = cand
	})
	e.commitMu.Unlock()
	if perr != nil {
		e.setLastError(fmt.Sprintf("recheck %s state write: %v", id, perr))
	}

	suspect := capture.Suspect{
		Target:    cand.Target,
		Reason:    cand.Reason,
		ClientIP:  cand.ClientIP,
		ClientMAC: cand.ClientMAC,
		FirstAt:   cand.FirstAt,
		LastAt:    time.Now(),
	}
	e.process(suspect, previousState)

	// process finalizes the card unless a user action raced the rerun.
	e.commitMu.Lock()
	current, exists := e.deps.State.Snapshot(time.Now()).Candidates[id]
	if !exists {
		e.commitMu.Unlock()
		return fmt.Errorf("recheck discarded candidate %s: both paths blocked", id)
	}
	if current.State == model.CandidateChecking {
		current.State = previousState
		if current.State == model.CandidateChecking {
			current.State = model.CandidateWaiting
		}
		current.LastError = "recheck could not start: another check is still active"
		current.LastAt = time.Now()
		_ = e.deps.State.Update(true, func(s *store.State) {
			s.Candidates[id] = current
		})
	}
	e.commitMu.Unlock()
	return nil
}

// recheckAdded reruns direct, WAN and tunnel probes for a routed entry
// without touching its state: coverage does not gate an added rule, and the
// card must stay added whatever the fresh verdicts say.
func (e *Engine) recheckAdded(ctx context.Context, id string, cand model.Candidate) error {
	cfg := e.deps.Config.Config()
	directPath, err := e.deps.Routes.Resolve(ctx)
	if err != nil {
		e.setLastError(fmt.Sprintf("recheck %s direct path: %v", id, err))
		return err
	}
	results := e.deps.Probes.DirectAndWAN(ctx, cand.Target, cfg.WANCheckURL, probe.Path{Interface: directPath.Interface})
	tunnelResult := probe.Result{Verdict: model.VerdictNotChecked}
	if cfg.TunnelProbe {
		iface := cand.TargetInterface
		if iface == "" {
			resolved, err := e.resolveTunnel(ctx, cfg)
			if err != nil {
				tunnelResult = probe.Result{Verdict: model.VerdictError, Detail: err.Error()}
			} else {
				iface = resolved.Interface
			}
		}
		if tunnelResult.Verdict == model.VerdictNotChecked {
			tunnelResult = e.deps.Probes.Check(ctx, cand.Target, probe.Path{Interface: iface})
		}
	}
	tunnel := probeEvidence(tunnelResult)
	e.debugf("recheck %s direct=%s%s wan=%s%s tunnel=%s%s", id,
		results.Direct.Verdict, probeLogDetail(results.Direct), results.WAN.Verdict, probeLogDetail(results.WAN), tunnelResult.Verdict, probeLogDetail(tunnelResult))
	updated := cand
	updated.Direct = probeEvidence(results.Direct)
	updated.WAN = probeEvidence(results.WAN)
	updated.Tunnel = tunnel
	updated.LastAt = time.Now()
	e.commitMu.Lock()
	defer e.commitMu.Unlock()
	if _, ok := e.deps.State.Snapshot(time.Now()).Candidates[id]; !ok {
		return nil // forgotten or deleted while the rerun ran
	}
	if perr := e.deps.State.Update(true, func(s *store.State) {
		if existing, ok := s.Candidates[id]; ok && existing.State == model.CandidateAdded {
			s.Candidates[id] = updated
		}
	}); perr != nil {
		e.setLastError(fmt.Sprintf("recheck %s state write: %v", id, perr))
		return perr
	}
	return nil
}

// userAction runs one user decision under commitMu. In-flight attempts for
// the candidate are cancelled after the decision is stored, so a late result
// can neither overwrite the user decision nor resurrect a removed card. The
// apply closure may perform writer I/O: the store is not locked while it
// runs, and commitMu guarantees no other mutator changes the store meanwhile.
func (e *Engine) userAction(ctx context.Context, id, action string, missingOK bool, apply func(model.Candidate) (model.Candidate, string, bool, error)) error {
	if ctx.Err() != nil {
		return ctx.Err()
	}
	if !e.Running() {
		return ErrStopped
	}
	e.commitMu.Lock()
	defer e.commitMu.Unlock()

	cand, exists := e.deps.State.Snapshot(time.Now()).Candidates[id]
	if !exists {
		e.cancelCandidateAttempt(id)
		if !missingOK {
			return ErrNotFound
		}
		e.logf("user %s %s: no stored candidate", action, id)
		return nil
	}
	before := cand.State
	updated, note, removeCard, actionErr := apply(cand)
	if actionErr != nil {
		e.setLastError(fmt.Sprintf("user %s %s: %v", action, id, actionErr))
		failed := updated
		failed.LastAt = time.Now()
		_ = e.deps.State.Update(true, func(s *store.State) {
			if removeCard {
				delete(s.Candidates, id)
			} else if updated.State != before || updated.LastError != cand.LastError {
				// Persist error annotations even when the state did not
				// change, so the card keeps its error for the UI instead of
				// silently reverting to the stale snapshot.
				s.Candidates[id] = failed
			}
			s.History = append(s.History, historyEntry(failed, action, "user", "error: "+actionErr.Error()))
		})
		return actionErr
	}
	if !removeCard {
		updated.LastAt = time.Now()
	}
	after := updated.State
	changed := removeCard || before != after || note != ""
	entry := historyEntry(updated, action, "user", note)
	var perr error
	if removeCard {
		perr = e.deps.State.Update(true, func(s *store.State) {
			delete(s.Candidates, id)
			s.History = append(s.History, entry)
		})
	} else if changed {
		perr = e.deps.State.Update(true, func(s *store.State) {
			s.Candidates[id] = updated
			s.History = append(s.History, entry)
		})
	}
	if perr != nil {
		e.setLastError(fmt.Sprintf("user %s %s: %v", action, id, perr))
		return perr
	}
	e.cancelCandidateAttempt(id)
	e.logf("user %s %s: %s -> %s%s", action, id, before, after, noteSuffix(note))
	return nil
}

// cancelCandidateAttempt stops the in-flight decision for one candidate.
func (e *Engine) cancelCandidateAttempt(id string) {
	e.mu.Lock()
	if att, busy := e.active[id]; busy {
		att.cancel()
	}
	e.mu.Unlock()
}

// waitCandidateAttemptStopped waits until the candidate's attempt leaves the
// active table (or the timeout expires). After cancelCandidateAttempt the
// worker goroutine still has to unwind from its probe before beginAttempt
// accepts a replacement attempt; without this wait a recheck would be
// dropped as a duplicate signal.
func (e *Engine) waitCandidateAttemptStopped(id string, timeout time.Duration) {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		e.mu.Lock()
		_, busy := e.active[id]
		e.mu.Unlock()
		if !busy {
			return
		}
		time.Sleep(time.Millisecond)
	}
}

// spendAddition records one actual addition in the rolling budget.
func (e *Engine) spendAddition() {
	_ = e.deps.State.Update(true, func(s *store.State) {
		s.Additions = append(s.Additions, time.Now())
	})
}

// removeKey is the interface identifier handed back to the writer for
// removal; it matches what the writer received for the addition.
func removeKey(cand model.Candidate) string {
	if cand.TargetInterface != "" {
		return cand.TargetInterface
	}
	return cand.TargetOutbound
}

func noteSuffix(note string) string {
	if note == "" {
		return ""
	}
	return " (" + note + ")"
}
