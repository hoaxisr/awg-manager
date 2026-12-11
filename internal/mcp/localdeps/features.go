package localdeps

import (
	"context"
	"time"

	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
)

func (l *Local) ListSingboxAWGOutbounds(ctx context.Context) ([]mcpsrv.SingboxAWGOutbound, error) {
	if l.c.AWGOutbounds == nil {
		return nil, errUnavailable("sing-box outbounds through AWG")
	}
	tags, err := l.c.AWGOutbounds.Tags(ctx)
	if err != nil {
		return nil, err
	}
	out := make([]mcpsrv.SingboxAWGOutbound, 0, len(tags))
	for _, t := range tags {
		out = append(out, mcpsrv.SingboxAWGOutbound{
			// The label is the tunnel's name, typed by the user.
			Tag: sanitizeLabel(t.Tag), Label: sanitizeLabel(t.Label), Kind: token(t.Kind),
			Interface: sanitizeLabel(t.Iface), DNSViaInterface: t.DNSViaInterface,
		})
	}
	return out, nil
}

func (l *Local) GetKeenDNSCloud(ctx context.Context) (mcpsrv.KeenDNSCloud, error) {
	if l.c.KeenDNSCloud == nil {
		return mcpsrv.KeenDNSCloud{}, errUnavailable("KeenDNS cloud through a tunnel")
	}
	d := l.c.KeenDNSCloud.Data(ctx)
	out := mcpsrv.KeenDNSCloud{
		Enabled: d.Enabled, Interface: sanitizeLabel(d.Interface),
		Active: d.Status.Active, Addresses: max(d.Status.Addresses, 0),
		// The error is the panel's own sentence, but it can quote NDMS.
		Error: sanitizeText(d.Status.Error, maxMessageRunes),
	}
	if d.Status.UpdatedAt > 0 {
		out.UpdatedAt = time.Unix(d.Status.UpdatedAt, 0).UTC().Format(time.RFC3339)
	}
	// The label and the link state come from the interfaces that can be
	// chosen now. A chosen interface that has since gone (its tunnel was
	// deleted) is reported by name alone.
	for _, c := range d.Candidates {
		if d.Interface != "" && c.Iface == d.Interface {
			up := c.Up
			out.InterfaceLabel, out.InterfaceUp = sanitizeLabel(c.Label), &up
			break
		}
	}
	return out, nil
}
