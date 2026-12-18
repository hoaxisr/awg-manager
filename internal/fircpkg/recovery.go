package fircpkg

import (
	"context"
	"encoding/json"
	"errors"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
	"os"
	"strconv"
	"strings"
)

type recovery struct {
	Revision                                 uint64
	OldState                                 State
	Format                                   int
	Adopted, Parked                          bool
	ID                                       int64
	Old, Engine, Target, Path, Stage, Digest string
	Running, Auto, Adopt                     bool
}

func (m *Manager) SetChangedFetch(fn func(context.Context, string) (string, string, error)) {
	m.changedFetch = fn
}

// Keep the journal beside firc.conf, outside the restored manager data.
func (m *Manager) journal() string { return m.conf + ".upgrade.tmp" }
func (m *Manager) save(r *recovery) error {
	data, e := json.Marshal(r)
	if e != nil {
		return e
	}
	return storage.AtomicWritePerm(m.journal(), data, 0600)
}
func (m *Manager) pending() (*recovery, error) {
	if m.conf == "" {
		return nil, nil
	}
	b, e := os.ReadFile(m.journal())
	if errors.Is(e, os.ErrNotExist) {
		return nil, nil
	}
	if e != nil {
		return nil, e
	}
	var r recovery
	if e = json.Unmarshal(b, &r); e != nil {
		return nil, e
	}
	if r.Format > 2 || r.ID == 0 || r.Target == "" || (r.Stage != "package" && r.Stage != "service" && r.Stage != "unsupported") {
		return nil, errors.New("invalid firc upgrade journal")
	}
	return &r, nil
}
func (m *Manager) clearPending() error {
	e := os.Remove(m.journal())
	if os.IsNotExist(e) {
		return nil
	}
	return e
}
func (m *Manager) retry(parent context.Context, initial upgradeSnapshot, r *recovery) error {
	unlock, ok := m.e.TryLock()
	if !ok {
		return ErrBusy
	}
	defer unlock()
	if e := maintenance.Commit(parent); e != nil {
		return e
	}
	ctx, cancel := context.WithTimeout(context.WithoutCancel(parent), opTimeout)
	defer cancel()
	now, e := m.snapshot(ctx)
	if e != nil {
		return e
	}
	current, err := m.pending()
	if err != nil {
		return err
	}
	if current == nil || *current != *r || now != initial {
		return ErrBusy
	}
	if !m.ownsAdoption(r) {
		if r.Format < 2 {
			return errors.New("confirm current routing choice before retiring legacy recovery")
		}
		if now.revision != r.Revision || now.engine != r.Engine || r.Adopted {
			return m.retireChoice(ctx, now, r)
		}
	}
	if now.version == r.Old && now.version != r.Target && r.Stage == "package" {
		if e = m.recoverUpgrade(upgradeSnapshot{version: r.Old, running: r.Running, autostart: r.Auto, state: r.OldState, engine: r.Engine}); e != nil {
			return e
		}
		if e = m.clearPending(); e != nil {
			return e
		}
		return errors.New("previous firc version restored; retry update")
	}
	if now.version == r.Target && now.state == StateUnsupported && !Supported(now.version, MinVersion) {
		if e := m.confirmPackage(ctx, r.Target); e != nil {
			return e
		}
		return m.finishUnsupported(ctx, r)
	}
	if now.version != r.Target || now.state != StateReady {
		return errors.New("cannot confirm firc package; verify installation")
	}
	if e := m.confirmPackage(ctx, r.Target); e != nil {
		return e
	}
	if r.Stage != "service" {
		r.Stage = "service"
		if e = m.save(r); e != nil {
			return e
		}
	}
	if now.autostart != (r.Engine == "firc") && !r.Adopt {
		return errors.New("firc autostart changed; check service manually")
	}
	return m.finishService(ctx, r)
}

// Retire only the package obligation. A newer manual choice owns the service.
func (m *Manager) retireChoice(ctx context.Context, now upgradeSnapshot, r *recovery) error {
	if now.version == "" || (now.version != r.Target && !(r.Stage == "package" && now.version == r.Old)) {
		return errors.New("cannot confirm firc package")
	}
	if err := m.confirmPackage(ctx, now.version); err != nil {
		return err
	}
	if err := m.clearPending(); err != nil {
		return err
	}
	if now.version != r.Target {
		return errors.New("previous firc version retained; retry update")
	}
	return nil
}

// StartKeepChoice explicitly resolves pre-revision journals, never a later operation.
func (m *Manager) StartKeepChoice(id string) error {
	return m.start("upgrade", func(context.Context) error { return m.needPackage() }, func(ctx context.Context) error {
		r, e := m.pending()
		if e != nil {
			return e
		}
		if r == nil || r.Format >= 2 || strconv.FormatInt(r.ID, 10) != id || m.ownsAdoption(r) {
			return ErrBusy
		}
		now, e := m.snapshot(ctx)
		if e != nil {
			return e
		}
		return m.retireChoice(ctx, now, r)
	})
}

func (o opkgCLI) Configured(ctx context.Context, target string) bool {
	return o.confirm(ctx, target) == nil
}
func (o opkgCLI) confirm(ctx context.Context, target string) error {
	out, e := o.run(ctx, o.bin, "status", PackageName)
	if e != nil {
		return errors.Join(e, ctx.Err())
	}
	found := false
	for _, block := range strings.Split(strings.ReplaceAll(string(out), "\r\n", "\n"), "\n\n") {
		fields := map[string]string{}
		for _, line := range strings.Split(block, "\n") {
			k, v, _ := strings.Cut(line, ":")
			if k != "Package" && k != "Version" && k != "Status" {
				continue
			}
			if _, dup := fields[k]; dup {
				return errors.New("duplicate opkg field")
			}
			fields[k] = strings.TrimSpace(v)
		}
		if fields["Package"] != PackageName || fields["Version"] != target {
			continue
		}
		status := strings.Fields(fields["Status"])
		if found || len(status) != 3 || status[0] != "install" || (status[1] != "ok" && status[1] != "hold" && status[1] != "user") || status[2] != "installed" {
			return errors.New("firc postinst not confirmed; check opkg status")
		}
		found = true
	}
	if !found {
		return errors.New("firc postinst not confirmed; check opkg status")
	}
	return ctx.Err()
}
func (m *Manager) confirmPackage(ctx context.Context, target string) error {
	if c, ok := m.o.(interface {
		confirm(context.Context, string) error
	}); ok {
		return c.confirm(ctx, target)
	}
	if c, ok := m.o.(interface {
		Configured(context.Context, string) bool
	}); ok && c.Configured(ctx, target) {
		return nil
	}
	return errors.New("firc postinst not confirmed; check opkg status")
}
func (m *Manager) ownsAdoption(r *recovery) bool {
	if !r.Adopt || r.Stage != "service" {
		return false
	}
	if check := m.e.h.OwnsAdoption; check != nil {
		return check(strconv.FormatInt(r.ID, 10))
	}
	return r.Adopted
}
func (m *Manager) completeAdoption(ctx context.Context, r *recovery) error {
	h := m.e.h
	if !m.ownsAdoption(r) {
		if r.Adopted {
			return errors.New("firc selection changed during adoption")
		}
		if h.SingboxBusy(ctx) {
			return m.e.markConflict()
		}
		m.e.clearConflict()
		var e error
		if h.CommitChoice != nil {
			e = h.CommitChoice(ctx, strconv.FormatInt(r.ID, 10), r.Revision, r.Engine)
		} else if h.CommitAdoption != nil {
			e = h.CommitAdoption(ctx, strconv.FormatInt(r.ID, 10))
		} else {
			e = h.CommitSettings(ctx, "firc")
		}
		if e != nil {
			return e
		}
	}
	if !r.Adopted {
		r.Adopted = true
		if e := m.save(r); e != nil {
			return e
		}
	}
	if !r.Parked {
		if e := h.ParkForStartup(ctx); e != nil {
			return e
		}
		r.Parked = true
		if e := m.save(r); e != nil {
			return e
		}
	}
	if !m.d.Autostart() {
		return m.d.SetAutostart(true)
	}
	return nil
}
func (m *Manager) finishUnsupported(ctx context.Context, r *recovery) error {
	r.Stage = "unsupported"
	if e := m.save(r); e != nil {
		return e
	}
	if r.Adopt && r.Running {
		if !m.d.Running(ctx) {
			if e := m.d.Start(ctx); e != nil {
				return e
			}
		}
		if !m.d.Running(ctx) {
			return errors.New("firc did not resume")
		}
		if e := m.d.SetAutostart(r.Auto); e != nil {
			return e
		}
	} else {
		if m.d.Running(ctx) {
			if e := m.d.Stop(ctx); e != nil {
				return e
			}
		}
		if e := m.d.SetAutostart(false); e != nil {
			return e
		}
	}
	info, e := m.det.Detect()
	if e != nil {
		return e
	}
	if info.Version != r.Target {
		return errors.New("firc version changed during recovery")
	}
	return errors.Join(ErrNotReady{Info: info}, m.clearPending())
}
func (m *Manager) finishService(ctx context.Context, r *recovery) error {
	if r.Adopt || r.Engine == "firc" {
		if !m.d.Running(ctx) {
			if e := m.d.Start(ctx); e != nil {
				return e
			}
		}
		ready := m.d.Running(ctx)
		if d, ok := m.d.(interface{ ready(context.Context) bool }); ok {
			ready = d.ready(ctx)
		}
		if !ready {
			return errors.New("firc did not become ready")
		}
		if r.Adopt {
			if e := m.completeAdoption(ctx, r); e != nil {
				return e
			}
		}
	}
	if e := m.clearPending(); e != nil {
		return e
	}
	if sum, e := httpdownload.Digest(ctx, r.Path); e == nil && sum == r.Digest {
		if e = os.Remove(r.Path); e != nil {
			m.logWarn("cleanup", e.Error())
		}
	}
	return nil
}
