package awgoutbounds

import (
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
)

// fallbackResolver — адрес DNS-сервера «DNS через этот интерфейс», когда у
// туннеля своего DNS нет (системные NDMS-туннели его не несут).
const fallbackResolver = "1.1.1.1"

var (
	ErrNotFound    = errors.New("awg outbound not found")
	ErrTagConflict = errors.New("tag already in use")
	ErrReferenced  = errors.New("awg outbound is referenced")
	ErrInvalid     = errors.New("invalid awg outbound")
	// ErrIfaceTaken — на интерфейсе уже есть AWG-выход (один выход на
	// интерфейс).
	ErrIfaceTaken = errors.New("interface already has an awg outbound")
)

// fileShape — содержимое 15-awg.json: outbound'ы direct с bind_interface на
// интерфейс AWG-туннеля и их DNS-серверы «DNS через этот интерфейс».
// sing-box сливает config.d/*.json по ключам, поэтому inbounds/route здесь не
// объявляются.
type fileShape struct {
	Outbounds []outbound `json:"outbounds"`
	DNS       struct {
		Servers []dnsServer `json:"servers"`
	} `json:"dns"`
}

type outbound struct {
	Type           string          `json:"type"`
	Tag            string          `json:"tag"`
	BindInterface  string          `json:"bind_interface"`
	DomainResolver *domainResolver `json:"domain_resolver,omitempty"`
}

type domainResolver struct {
	Server string `json:"server"`
}

type dnsServer struct {
	Type   string `json:"type"`
	Tag    string `json:"tag"`
	Server string `json:"server"`
	Detour string `json:"detour,omitempty"`
}

// Input — outbound в запросе создания/правки. DNSViaInterface nil — оставить
// текущее состояние флажка (при создании — выключен).
type Input struct {
	Tag             string `json:"tag"`
	BindInterface   string `json:"bind_interface"`
	DNSViaInterface *bool  `json:"dns_via_interface,omitempty"`
}

// dnsTag — тег DNS-сервера «DNS через этот интерфейс» у outbound'а tag.
func dnsTag(tag string) string { return "dns-" + tag }

func parseFile(raw []byte) (fileShape, error) {
	var f fileShape
	if len(raw) == 0 {
		return f, nil
	}
	if err := json.Unmarshal(raw, &f); err != nil {
		return f, fmt.Errorf("15-awg.json: parse: %w", err)
	}
	return f, nil
}

// marshal — файл всегда валидный объект: без записей это
// `{"outbounds":[],"dns":{"servers":[]}}`, чтобы sing-box чисто слил config.d.
func (f fileShape) marshal() ([]byte, error) {
	if f.Outbounds == nil {
		f.Outbounds = []outbound{}
	}
	if f.DNS.Servers == nil {
		f.DNS.Servers = []dnsServer{}
	}
	return json.MarshalIndent(f, "", "  ")
}

func (f *fileShape) outboundIndex(tag string) int {
	return slices.IndexFunc(f.Outbounds, func(o outbound) bool { return o.Tag == tag })
}

// ownServerIndex — свой DNS-сервер outbound'а tag: тег dns-<tag> и detour на
// сам outbound.
func (f *fileShape) ownServerIndex(tag string) int {
	return slices.IndexFunc(f.DNS.Servers, func(s dnsServer) bool {
		return s.Tag == dnsTag(tag) && s.Detour == tag
	})
}

// dnsOn — включён ли у outbound'а флажок «DNS через этот интерфейс».
func (o outbound) dnsOn() bool {
	return o.DomainResolver != nil && o.DomainResolver.Server == dnsTag(o.Tag)
}

// tagTaken — занят ли тег outbound'ом или DNS-сервером файла (кроме except).
func (f *fileShape) tagTaken(tag, except string) bool {
	for _, o := range f.Outbounds {
		if o.Tag == tag && o.Tag != except {
			return true
		}
	}
	for _, s := range f.DNS.Servers {
		if s.Tag == tag && s.Detour != except {
			return true
		}
	}
	return false
}

func validateInput(in Input) error {
	if strings.TrimSpace(in.Tag) == "" || in.Tag != strings.TrimSpace(in.Tag) {
		return fmt.Errorf("%w: tag is required and must not have surrounding spaces", ErrInvalid)
	}
	if strings.TrimSpace(in.BindInterface) == "" {
		return fmt.Errorf("%w: bind_interface is required", ErrInvalid)
	}
	return nil
}

func resolverOr(resolver string) string {
	if resolver == "" {
		return fallbackResolver
	}
	return resolver
}

// setDNS приводит свой DNS-сервер outbound'а i к флажку on: включён —
// domain_resolver на dns-<tag> и сервер с резолвером туннеля (существующий
// получает новые адрес и detour — смена интерфейса, I3); выключен — оба
// снимаются.
func (f *fileShape) setDNS(i int, on bool, resolver string) {
	o := &f.Outbounds[i]
	si := f.ownServerIndex(o.Tag)
	if !on {
		o.DomainResolver = nil
		if si >= 0 {
			f.DNS.Servers = slices.Delete(f.DNS.Servers, si, si+1)
		}
		return
	}
	o.DomainResolver = &domainResolver{Server: dnsTag(o.Tag)}
	srv := dnsServer{Type: "udp", Tag: dnsTag(o.Tag), Server: resolverOr(resolver), Detour: o.Tag}
	if si >= 0 {
		f.DNS.Servers[si] = srv
		return
	}
	f.DNS.Servers = append(f.DNS.Servers, srv)
}

// add — новый outbound; resolver — DNS туннеля за bind_interface.
func (f *fileShape) add(in Input, resolver string) error {
	if err := validateInput(in); err != nil {
		return err
	}
	if f.tagTaken(in.Tag, "") || f.tagTaken(dnsTag(in.Tag), "") {
		return fmt.Errorf("%w: %q", ErrTagConflict, in.Tag)
	}
	if err := f.checkIface(in.BindInterface, ""); err != nil {
		return err
	}
	f.Outbounds = append(f.Outbounds, outbound{Type: "direct", Tag: in.Tag, BindInterface: in.BindInterface})
	f.setDNS(len(f.Outbounds)-1, in.DNSViaInterface != nil && *in.DNSViaInterface, resolver)
	return nil
}

// update правит outbound tag: переименование (свой DNS-сервер — следом),
// смена интерфейса и флажок (nil — оставить как есть).
func (f *fileShape) update(tag string, in Input, resolver string) error {
	if err := validateInput(in); err != nil {
		return err
	}
	i := f.outboundIndex(tag)
	if i < 0 {
		return fmt.Errorf("%w: %q", ErrNotFound, tag)
	}
	if err := f.checkIface(in.BindInterface, tag); err != nil {
		return err
	}
	on := f.Outbounds[i].dnsOn()
	if in.DNSViaInterface != nil {
		on = *in.DNSViaInterface
	}
	if in.Tag != tag {
		if f.tagTaken(in.Tag, tag) || f.tagTaken(dnsTag(in.Tag), tag) {
			return fmt.Errorf("%w: %q", ErrTagConflict, in.Tag)
		}
		f.setDNS(i, false, "")
		f.Outbounds[i].Tag = in.Tag
	}
	f.Outbounds[i].BindInterface = in.BindInterface
	f.setDNS(i, on, resolver)
	return nil
}

// checkIface — один AWG-выход на интерфейс: iface не занят никем, кроме
// except. Несколько выходов на одном интерфейсе может оставить только
// миграция старого файла — тогда правка любого из них, не уводящая его на
// свободный интерфейс, отказывает, пока их не разведут.
func (f *fileShape) checkIface(iface, except string) error {
	for _, o := range f.Outbounds {
		if o.BindInterface == iface && o.Tag != except {
			return fmt.Errorf("%w: %q is used by %q", ErrIfaceTaken, iface, o.Tag)
		}
	}
	return nil
}

// setResolver — адрес своих DNS-серверов у выходов на iface (DNS туннеля
// сменился); выходы без флажка не трогаются.
func (f *fileShape) setResolver(iface, resolver string) {
	for _, o := range f.Outbounds {
		if o.BindInterface != iface {
			continue
		}
		if si := f.ownServerIndex(o.Tag); si >= 0 {
			f.DNS.Servers[si].Server = resolverOr(resolver)
		}
	}
}

// remove снимает outbound tag вместе с его DNS-сервером.
func (f *fileShape) remove(tag string) error {
	i := f.outboundIndex(tag)
	if i < 0 {
		return fmt.Errorf("%w: %q", ErrNotFound, tag)
	}
	f.setDNS(i, false, "")
	f.Outbounds = slices.Delete(f.Outbounds, i, i+1)
	return nil
}
