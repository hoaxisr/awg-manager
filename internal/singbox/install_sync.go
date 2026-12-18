package singbox

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"os"
	"strings"
)

// An activation is recorded before rename. A retry resolves local metadata
// before it runs any callbacks, even when there are no proxy obligations.
type activation struct {
	CandidateInode uint64
	Previous       string
	Migration      string
	Manual         bool
	Removed        bool
	Swapped        bool
}
type syncWork struct {
	Format     int
	ID         string
	Activation *activation `json:",omitempty"`
	SHA        string
	NextSHA    string `json:",omitempty"`
	Aux, Subs  bool
}
type SyncIncomplete struct {
	Installed     bool  `json:"installed"`
	Auxiliary     bool  `json:"auxiliary"`
	Subscriptions bool  `json:"subscriptions"`
	Cause         error `json:"-"`
}

func (e *SyncIncomplete) Error() string {
	return fmt.Sprintf("sing-box installed, proxy synchronization incomplete: %v", e.Cause)
}
func (e *SyncIncomplete) Unwrap() error { return e.Cause }
func (o *Operator) syncPath() string    { return o.binary + ".sync.tmp" }
func (o *Operator) pendingSync() (*syncWork, error) {
	b, e := os.ReadFile(o.syncPath())
	if os.IsNotExist(e) {
		return nil, nil
	}
	if e != nil {
		return nil, e
	}
	var p syncWork
	if e = json.Unmarshal(b, &p); e != nil {
		return nil, e
	}
	if p.Format > 1 || p.Format < 0 || (p.Activation != nil && (p.Format != 1 || p.ID == "" || p.NextSHA == "")) {
		return nil, ErrSyncChanged
	}
	if p.Activation == nil && !p.Aux && !p.Subs {
		return nil, fmt.Errorf("empty sing-box sync journal")
	}
	if p.ID == "" {
		p.ID = fmt.Sprintf("legacy-%x", sha256.Sum256(b))
	}
	return &p, nil
}
func (o *Operator) saveSync(p *syncWork) error {
	if p.Activation == nil && !p.Aux && !p.Subs {
		e := os.Remove(o.syncPath())
		if os.IsNotExist(e) {
			return nil
		}
		return e
	}
	p.Format = 1
	if p.ID == "" {
		p.ID = events.OperationID()
	}
	b, e := json.Marshal(p)
	if e != nil {
		return e
	}
	return storage.AtomicWritePerm(o.syncPath(), b, 0600)
}
func (o *Operator) finishSync(ctx context.Context, p *syncWork) error {
	defer o.runBinaryChanged(ctx)
	var cause error
	run := func(name string, needed *bool, fn func(context.Context) error) {
		if !*needed {
			return
		}
		if fn == nil {
			cause = errors.Join(cause, fmt.Errorf("%s unavailable", name))
			return
		}
		if e := fn(ctx); e != nil {
			cause = errors.Join(cause, fmt.Errorf("%s: %w", name, e))
			return
		}
		*needed = false
		if err := o.saveSync(p); err != nil {
			*needed = true
			cause = errors.Join(cause, err)
		}
	}
	run("auxiliary", &p.Aux, o.postInstallSync)
	run("subscriptions", &p.Subs, o.subProxySync)
	if cause != nil {
		return &SyncIncomplete{true, p.Aux, p.Subs, cause}
	}
	return nil
}

// Resolve an interrupted rename against either recorded digest. A different
// file must never inherit the old operation's outstanding proxy work.
var ErrSyncChanged = errors.New("installed binary changed before sync")

func (o *Operator) verifiedSync(ctx context.Context) (*syncWork, error) {
	p, e := o.pendingSync()
	if e != nil || p == nil {
		return p, e
	}
	if !isExecutable(o.binary) {
		return nil, ErrSyncChanged
	}
	sum, e := httpdownload.Digest(ctx, o.binary)
	if e != nil {
		return nil, e
	}
	if !strings.EqualFold(sum, p.SHA) && !strings.EqualFold(sum, p.NextSHA) {
		return nil, ErrSyncChanged
	}
	p.SHA = sum
	p.NextSHA = ""
	return p, nil
}

func (o *Operator) stageActivation(ctx context.Context, p *syncWork, manual bool) error {
	a := &activation{Manual: manual, CandidateInode: candidateInode(o.binary + ".tmp")}
	if _, err := os.Lstat(o.binary); err == nil {
		sum, e := httpdownload.Digest(ctx, o.binary)
		if e != nil {
			return e
		}
		a.Previous = sum
	} else if !os.IsNotExist(err) {
		return err
	}
	var err error
	a.Migration, err = o.inst.MigrationDigest()
	if err != nil {
		return err
	}
	if a.Migration != "" && a.Previous != "" && !strings.EqualFold(a.Migration, a.Previous) && !manual {
		return ErrSyncChanged
	}
	if manual {
		_, err = os.Lstat(o.removalPath())
		if err != nil && !os.IsNotExist(err) {
			return err
		}
		a.Removed = err == nil
		if a.Removed {
			if b, e := os.ReadFile(o.removalPath()); e == nil && string(b) == "removing-v1" {
				return ErrSyncChanged
			}
		}
	}
	p.Activation = a
	p.NextSHA = o.inst.RequiredSHA256()
	if p.NextSHA == "" {
		return ErrSyncChanged
	}
	return o.saveSync(p)
}

func (o *Operator) completeActivation(p *syncWork) error {
	a := p.Activation
	if !a.Swapped {
		a.Swapped = true
		if e := o.saveSync(p); e != nil {
			return e
		}
	}
	if a.Manual && a.Removed {
		if b, e := os.ReadFile(o.removalPath()); e == nil && string(b) == "removing-v1" {
			return ErrSyncChanged
		}
	}
	if e := o.inst.BindMigration(a.Migration, p.NextSHA); e != nil {
		return e
	}
	if strings.EqualFold(p.NextSHA, o.inst.RequiredSHA256()) {
		o.recordPinnedVersion()
	} else {
		o.resetVersionCache()
	}
	if a.Manual {
		if a.Removed {
			if e := o.confirmManualInstall(); e != nil {
				return fmt.Errorf("clear removal preference: %w", e)
			}
		}
		o.EnsureConfigDirInitialized()
	}
	if p.SHA != "" && !strings.EqualFold(p.SHA, p.NextSHA) {
		p.ID = p.reboundID()
	}
	p.SHA = p.NextSHA
	p.NextSHA = ""
	p.Activation = nil
	return o.saveSync(p)
}

// A read before reconciliation and the eventual commit must identify the
// same task. The previous confirmation cannot authorize different bytes.
func (p *syncWork) reboundID() string {
	sum := sha256.Sum256([]byte(p.ID + "\x00" + strings.ToLower(p.NextSHA)))
	return fmt.Sprintf("%x", sum[:12])
}

func (o *Operator) visibleSyncID(ctx context.Context, p *syncWork) string {
	if p.Activation != nil && p.SHA != "" && !strings.EqualFold(p.SHA, p.NextSHA) {
		sum, e := httpdownload.Digest(ctx, o.binary)
		if e != nil {
			return ""
		}
		if strings.EqualFold(sum, p.NextSHA) {
			return p.reboundID()
		}
		if !strings.EqualFold(sum, p.SHA) {
			return ""
		}
	}
	return p.ID
}

// Called only with the install lock. If the swap did not happen, preserve
// the previous task on updates; the first install owns no older task.
func (o *Operator) reconcileActivation(ctx context.Context, p *syncWork) error {
	if p == nil || p.Activation == nil {
		return nil
	}
	a := p.Activation
	sum, e := httpdownload.Digest(ctx, o.binary)
	if e != nil && !os.IsNotExist(e) {
		return e
	}
	return maintenance.Local(ctx, func() error {
		if !a.Swapped && strings.EqualFold(sum, a.Previous) {
			if strings.EqualFold(sum, p.NextSHA) {
				if a.CandidateInode == 0 {
					return ErrSyncChanged
				}
				if a.CandidateInode == candidateInode(o.binary) && isExecutable(o.binary) {
					return o.completeActivation(p)
				}
			}
			if a.Manual {
				p.Aux = false
				p.Subs = false
			}
			p.Activation = nil
			p.NextSHA = ""
			return o.saveSync(p)
		}
		if p.NextSHA == "" || !strings.EqualFold(sum, p.NextSHA) || !isExecutable(o.binary) {
			return ErrSyncChanged
		}
		return o.completeActivation(p)
	})
}

func (o *Operator) closeFrame(op string, result *error) {
	if f := o.InstallFrame(); f != nil && f.Phase != "done" && f.Phase != "error" && o.installProgress != nil {
		if *result != nil {
			o.emitInstall(op, "error", 0, 0, progressErrText(*result), 0)
		} else {
			o.emitInstall(op, "done", 0, 0, "", 0)
		}
	}
	o.installFrame.Store(nil)
}
