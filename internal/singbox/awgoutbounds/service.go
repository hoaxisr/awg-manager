// internal/singbox/awgoutbounds/service.go
package awgoutbounds

import (
	"context"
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
	if err := s.checkTaken(in.Tag); err != nil {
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
	resolver := ""
	if cur.BindInterface != in.BindInterface {
		if resolver, err = s.bindTarget(ctx, in.BindInterface); err != nil {
			return err
		}
	} else {
		resolver = s.resolverFor(ctx, in.BindInterface)
	}
	var guarded []string
	if in.Tag != tag {
		if err := s.checkTaken(in.Tag); err != nil {
			return err
		}
		guarded = append(guarded, tag)
	}
	dnsOff := in.DNSViaInterface != nil && !*in.DNSViaInterface
	if cur.dnsOn() && (in.Tag != tag || dnsOff) {
		guarded = append(guarded, dnsTag(tag))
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
	if err := s.checkReferenced([]string{tag, dnsTag(tag)}); err != nil {
		return err
	}
	if err := s.mutate(func(f *fileShape) error { return f.remove(tag) }); err != nil {
		return err
	}
	s.changed("delete", tag)
	return nil
}

// bindTarget проверяет, что iface — интерфейс AWG-туннеля, и отдаёт его
// резолвер.
func (s *ServiceImpl) bindTarget(ctx context.Context, iface string) (string, error) {
	entries, _ := s.catalog(ctx)
	for _, e := range entries {
		if e.Iface == iface {
			return e.Resolver, nil
		}
	}
	return "", fmt.Errorf("%w: %q is not an AWG tunnel interface", ErrInvalid, iface)
}

func (s *ServiceImpl) resolverFor(ctx context.Context, iface string) string {
	r, _ := s.bindTarget(ctx, iface)
	return r
}

func (s *ServiceImpl) checkTaken(tag string) error {
	if s.deps.TakenTags != nil && s.deps.TakenTags()[tag] {
		return fmt.Errorf("%w: %q", ErrTagConflict, tag)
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

func (s *ServiceImpl) mutate(op func(f *fileShape) error) error {
	if s.deps.Slot == nil {
		return fmt.Errorf("15-awg.json is not available")
	}
	return s.deps.Slot.Mutate(func(cur []byte, _ bool) ([]byte, error) {
		f, err := parseFile(cur)
		if err != nil {
			return nil, err
		}
		if err := op(&f); err != nil {
			return nil, err
		}
		return f.marshal()
	})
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
