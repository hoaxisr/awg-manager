// internal/singbox/awgoutbounds/service.go
package awgoutbounds

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/events"
)

// NewService constructs the Service. All Deps fields are optional —
// nil triggers safe degradation.
func NewService(d Deps) *ServiceImpl {
	return &ServiceImpl{deps: d}
}

// Interfaces — интерфейсы AWG-туннелей для выбора bind_interface. Сбой одного
// источника — в журнал, список из остальных (I2); ошибка — только когда не
// ответил ни один.
func (s *ServiceImpl) Interfaces(ctx context.Context) ([]Interface, error) {
	entries, err := s.catalog(ctx)
	if err != nil && len(entries) == 0 {
		return nil, err
	}
	out := make([]Interface, 0, len(entries))
	for _, e := range entries {
		out = append(out, Interface{Name: e.Iface, Label: e.Label, Kind: e.Kind, Up: s.ifaceExists(e.Iface)})
	}
	return out, nil
}

// catalog — enumerate с записью сбоя источника в журнал.
func (s *ServiceImpl) catalog(ctx context.Context) ([]AWGEntry, error) {
	entries, err := s.enumerate(ctx)
	if err != nil {
		s.logWarn("interfaces", "", "каталог интерфейсов неполон: "+err.Error())
	}
	return entries, err
}

// ListTags — outbound'ы 15-awg.json. Подписи и вид берутся из каталога
// интерфейсов по возможности: его сбой даёт подпись-тег, а не отказ.
func (s *ServiceImpl) ListTags(ctx context.Context) ([]TagInfo, error) {
	f, err := s.load()
	if err != nil {
		return nil, err
	}
	if len(f.Outbounds) == 0 {
		return []TagInfo{}, nil
	}
	entries, _ := s.catalog(ctx)
	perIface := map[string]int{}
	for _, o := range f.Outbounds {
		perIface[o.BindInterface]++
	}
	out := make([]TagInfo, 0, len(f.Outbounds))
	for _, o := range f.Outbounds {
		ti := TagInfo{Tag: o.Tag, Label: o.Tag, Kind: "system", Iface: o.BindInterface, DNSViaInterface: o.dnsOn()}
		if i := slices.IndexFunc(entries, func(e AWGEntry) bool { return e.Iface == o.BindInterface }); i >= 0 {
			ti.Kind = entries[i].Kind
			ti.Label = entries[i].Label
			// Несколько outbound'ов одного туннеля (с DNS и без) иначе
			// неразличимы в пикерах по подписи «туннель (интерфейс)».
			if perIface[o.BindInterface] > 1 {
				ti.Label += " · " + o.Tag
			}
		}
		out = append(out, ti)
	}
	return out, nil
}

// OutboundsBoundTo — теги outbound'ов, привязанных к iface. Защита удаления
// туннеля: ошибка чтения возвращается, вызывающий отказывает (fail-closed).
func (s *ServiceImpl) OutboundsBoundTo(iface string) ([]string, error) {
	if iface == "" {
		return nil, nil
	}
	f, err := s.load()
	if err != nil {
		return nil, err
	}
	var out []string
	for _, o := range f.Outbounds {
		if o.BindInterface == iface {
			out = append(out, o.Tag)
		}
	}
	return out, nil
}

// OutboundDNS — выходы файла: тег → тег DNS-сервера, который резолвит его
// домены через него же ("" — такого нет).
func (s *ServiceImpl) OutboundDNS() (map[string]string, error) {
	f, err := s.load()
	if err != nil {
		return nil, err
	}
	out := make(map[string]string, len(f.Outbounds))
	for _, o := range f.Outbounds {
		out[o.Tag] = ""
		if o.dnsOn() {
			out[o.Tag] = DNSTag(o.Tag)
		}
	}
	return out, nil
}

// Create добавляет outbound.
func (s *ServiceImpl) Create(ctx context.Context, in Input) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := validateInput(in); err != nil {
		return err
	}
	resolver, err := s.bindTarget(ctx, in.BindInterface)
	if err != nil {
		return err
	}
	if err := s.checkTaken(in.Tag, in.DNSViaInterface != nil && *in.DNSViaInterface); err != nil {
		return err
	}
	if err := s.mutate(func(f *fileShape) error { return f.add(in, resolver) }); err != nil {
		return err
	}
	s.changed("create", in.Tag)
	return nil
}

// Update правит outbound tag. Переименование и снятие DNS-сервера отказывают,
// пока на старый тег (или его dns-<tag>) ссылаются потребители: ссылки в
// чужих слотах и настройках этот сервис не переписывает.
func (s *ServiceImpl) Update(ctx context.Context, tag string, in Input) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := validateInput(in); err != nil {
		return err
	}
	f, err := s.load()
	if err != nil {
		return err
	}
	i := f.outboundIndex(tag)
	if i < 0 {
		return fmt.Errorf("%w: %q", ErrNotFound, tag)
	}
	cur := f.Outbounds[i]
	on := cur.dnsOn()
	if in.DNSViaInterface != nil {
		on = *in.DNSViaInterface
	}
	var resolver string
	if cur.BindInterface != in.BindInterface {
		if resolver, err = s.bindTarget(ctx, in.BindInterface); err != nil {
			return err
		}
	} else if r, ok := s.lookup(ctx, in.BindInterface); ok {
		resolver = r
	} else if si := f.ownServerIndex(tag); si >= 0 {
		// I3: каталог не ответил — адрес сервера остаётся прежним, а не
		// резервным 1.1.1.1.
		resolver = f.DNS.Servers[si].Server
	}
	if err := s.checkTaken(in.Tag, on); err != nil {
		return err
	}
	var guarded []string
	if in.Tag != tag {
		guarded = append(guarded, tag)
	}
	if cur.dnsOn() && (in.Tag != tag || !on) {
		guarded = append(guarded, DNSTag(tag))
	}
	if err := s.checkReferenced(guarded); err != nil {
		return err
	}
	if err := s.mutate(func(f *fileShape) error { return f.update(tag, in, resolver) }); err != nil {
		return err
	}
	s.changed("update", in.Tag)
	return nil
}

// Delete снимает outbound вместе с его DNS-сервером; отказ, пока на них
// ссылаются потребители.
func (s *ServiceImpl) Delete(ctx context.Context, tag string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.checkReferenced([]string{tag, DNSTag(tag)}); err != nil {
		return err
	}
	if err := s.mutate(func(f *fileShape) error { return f.remove(tag) }); err != nil {
		return err
	}
	s.changed("delete", tag)
	return nil
}

// SyncTunnelDNS — DNS своего туннеля id сменился: у выходов на его интерфейсе
// с флажком «DNS через этот интерфейс» обновляется адрес сервера dns-<tag>,
// остальное не трогается. Запись туннеля перечитывается из стора под mu (R2):
// синхронизации двух правок подряд сериализованы, последняя пишет актуальный
// DNS, какой бы ни была очерёдность вызовов. Туннеля нет или нечего менять —
// без записи.
func (s *ServiceImpl) SyncTunnelDNS(ctx context.Context, id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.deps.AWGTunnels == nil {
		return nil
	}
	tuns, err := s.deps.AWGTunnels.List(ctx)
	if err != nil {
		return err
	}
	i := slices.IndexFunc(tuns, func(t AWGTunnelInfo) bool { return t.ID == id })
	if i < 0 || tuns[i].BackendIface == "" {
		return nil
	}
	iface, resolver := tuns[i].BackendIface, firstIP(tuns[i].DNS)
	return s.mutate(func(f *fileShape) error {
		f.setResolver(iface, resolver)
		return nil
	})
}

// lookup — резолвер iface из каталога интерфейсов; false — iface в каталоге
// нет (не AWG-интерфейс или источник каталога не ответил).
func (s *ServiceImpl) lookup(ctx context.Context, iface string) (string, bool) {
	entries, _ := s.catalog(ctx)
	for _, e := range entries {
		if e.Iface == iface {
			return e.Resolver, true
		}
	}
	return "", false
}

// bindTarget проверяет, что iface — интерфейс AWG-туннеля, и отдаёт его
// резолвер.
func (s *ServiceImpl) bindTarget(ctx context.Context, iface string) (string, error) {
	if r, ok := s.lookup(ctx, iface); ok {
		return r, nil
	}
	return "", fmt.Errorf("%w: %q is not an AWG tunnel interface", ErrInvalid, iface)
}

// checkTaken — тег (и dns-<tag>, если у выхода будет свой DNS-сервер) не
// объявлен другими слотами ни в одной копии (I2). Сбой сбора — отказ.
func (s *ServiceImpl) checkTaken(tag string, withDNS bool) error {
	if s.deps.TakenTags == nil {
		return nil
	}
	taken, err := s.deps.TakenTags()
	if err != nil {
		return fmt.Errorf("check tags: %w", err)
	}
	if taken.Outbounds[tag] {
		return fmt.Errorf("%w: %q", ErrTagConflict, tag)
	}
	if withDNS && taken.DNSServers[DNSTag(tag)] {
		return fmt.Errorf("%w: dns server %q", ErrTagConflict, DNSTag(tag))
	}
	return nil
}

func (s *ServiceImpl) checkReferenced(tags []string) error {
	if s.deps.Referenced == nil || len(tags) == 0 {
		return nil
	}
	refs, err := s.deps.Referenced(tags)
	if err != nil {
		return fmt.Errorf("check references: %w", err)
	}
	var hit []string
	for _, t := range tags {
		if refs[t] {
			hit = append(hit, t)
		}
	}
	if len(hit) > 0 {
		return fmt.Errorf("%w: %s", ErrReferenced, strings.Join(hit, ", "))
	}
	return nil
}

func (s *ServiceImpl) load() (fileShape, error) {
	if s.deps.Slot == nil {
		return fileShape{}, nil
	}
	raw, err := s.deps.Slot.Load()
	if err != nil {
		return fileShape{}, err
	}
	return parseFile(raw)
}

// errConcurrent — файл поменялся между расчётом кандидата и записью.
var errConcurrent = errors.New("15-awg.json changed concurrently, retry")

// mutate правит файл в три шага: снимок тех байт, что правил бы Mutate;
// кандидат и его merged-проверка (I1) — вне лока оркестратора, мутатор под
// ним должен быть быстрым; запись, только если файл с тех пор не менялся.
// Кандидат, равный файлу, — без проверки и записи.
func (s *ServiceImpl) mutate(op func(f *fileShape) error) error {
	if s.deps.Slot == nil {
		return fmt.Errorf("15-awg.json is not available")
	}
	var cur []byte
	if err := s.deps.Slot.Mutate(func(c []byte, _ bool) ([]byte, error) {
		cur = bytes.Clone(c)
		return nil, nil
	}); err != nil {
		return err
	}
	f, err := parseFile(cur)
	if err != nil {
		return err
	}
	if err := op(&f); err != nil {
		return err
	}
	next, err := f.marshal()
	if err != nil {
		return err
	}
	if cur != nil && bytes.Equal(cur, next) {
		return nil
	}
	if err := s.check(cur, next); err != nil {
		return err
	}
	return s.deps.Slot.Mutate(func(c []byte, _ bool) ([]byte, error) {
		if !bytes.Equal(c, cur) {
			return nil, errConcurrent
		}
		return next, nil
	})
}

// check — merged-проверка кандидата, как у 10-tunnels (operator_tunnels.go,
// writeTunnelsSlot): отказ, только если сломали мы. Merged-конфиг, не
// проходящий проверку и с текущим файлом, запись не запирает — иначе одна
// протухшая ссылка соседа заперла бы весь CRUD выходов; тогда кандидат
// проверяется сам по себе (checkOwn, O1).
func (s *ServiceImpl) check(cur, next []byte) error {
	problem, err := s.deps.Slot.Check(next)
	if err != nil {
		return fmt.Errorf("check 15-awg.json: %w", err)
	}
	if problem == "" {
		return nil
	}
	base := cur
	if len(base) == 0 {
		base, _ = fileShape{}.marshal()
	}
	if prev, err := s.deps.Slot.Check(base); err == nil && prev != "" {
		if err := s.checkOwn(next); err != nil {
			return err
		}
		s.logWarn("check", "", "merged-конфиг невалиден и без правки 15-awg.json, запись идёт: "+problem)
		return nil
	}
	return fmt.Errorf("%w: sing-box check: %s", ErrInvalid, problem)
}

// checkOwn — кандидат без остальных слотов: sing-box check одного файла и
// теги его выходов и DNS-серверов, не объявленные другими слотами (O1).
func (s *ServiceImpl) checkOwn(next []byte) error {
	problem, err := s.deps.Slot.CheckAlone(next)
	if err != nil {
		return fmt.Errorf("check 15-awg.json alone: %w", err)
	}
	if problem != "" {
		return fmt.Errorf("%w: sing-box check: %s", ErrInvalid, problem)
	}
	if s.deps.TakenTags == nil {
		return nil
	}
	taken, err := s.deps.TakenTags()
	if err != nil {
		return fmt.Errorf("check tags: %w", err)
	}
	f, err := parseFile(next)
	if err != nil {
		return err
	}
	for _, o := range f.Outbounds {
		if taken.Outbounds[o.Tag] {
			return fmt.Errorf("%w: %q", ErrTagConflict, o.Tag)
		}
	}
	for _, d := range f.DNS.Servers {
		if taken.DNSServers[d.Tag] {
			return fmt.Errorf("%w: dns server %q", ErrTagConflict, d.Tag)
		}
	}
	return nil
}

// changed — журнал и подсказка: прокси для устройств пересобирает члены
// селектора по ResourceSingboxTunnels (как при смене набора туннелей).
func (s *ServiceImpl) changed(action, tag string) {
	s.logInfo(action, tag, "15-awg.json: "+action+" "+tag)
	s.deps.Bus.PublishInvalidated(events.ResourceSingboxTunnels, "awg-outbounds")
}

func (s *ServiceImpl) logInfo(action, target, msg string) {
	if s.deps.AppLog != nil {
		s.deps.AppLog.Info(action, target, msg)
	}
}

func (s *ServiceImpl) logWarn(action, target, msg string) {
	if s.deps.AppLog != nil {
		s.deps.AppLog.Warn(action, target, msg)
	}
}
