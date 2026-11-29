package firc

import (
	"context"
	"slices"
	"testing"
)

// #1344: пул SSTP изменён на роутере — и мониторинг, и devices.allow берут его, а не дефолт.
func TestServerPoolSubnetFromRCI(t *testing.T) {
	rci := &fakeRCI{answers: map[string]string{
		"/show/rc/sstp-server": `{"config":{"enable":true,"pool-start":"192.168.1.200","pool-size":"10"}}`,
	}}
	op := &Operator{configDir: t.TempDir(), rci: rci, hasComponent: func(n string) bool { return n == "sstp-server" }}
	on := ExtConfig{ServerRouting: ServerRoutingConfig{EnabledServers: []string{"keenetic_sstp"}}}
	groups := []Group{{ID: "g", Enable: true, Devices: GroupDevices{Allow: []string{"192.168.1.50", "172.16.7.0/24"}}}}

	synced, _ := op.syncGroupsWithExt(context.Background(), groups, on)
	// ровно .200–.209, остальная домашняя сеть не захвачена
	want := []string{"192.168.1.50", "192.168.1.200/29", "192.168.1.208/31"}
	if !slices.Equal(synced[0].Devices.Allow, want) {
		t.Fatalf("allow = %v, want %v", synced[0].Devices.Allow, want)
	}
	cidrs := buildCIDRSourcesWithWG(on.ServerRouting, nil, false, op.cachedPoolSubnets())
	for ip, id := range map[string]string{
		"192.168.1.199": "lan_br0", "192.168.1.200": "keenetic_sstp",
		"192.168.1.209": "keenetic_sstp", "192.168.1.210": "lan_br0",
	} {
		if got := classifyClientIP(ip, cidrs); got != id {
			t.Fatalf("classify(%s) = %q, want %q", ip, got, id)
		}
	}

	// Отказ RCI не откатывает подсеть на дефолт.
	rci.err = context.DeadlineExceeded
	if again, changed := op.syncGroupsWithExt(context.Background(), synced, on); changed {
		t.Fatalf("RCI down changed allow to %v", again[0].Devices.Allow)
	}
	rci.err = nil

	cleared, _ := op.syncGroupsWithExt(context.Background(), synced, ExtConfig{})
	if !slices.Equal(cleared[0].Devices.Allow, []string{"192.168.1.50"}) {
		t.Fatalf("after disable allow = %v", cleared[0].Devices.Allow)
	}
}

func TestPoolCIDRs(t *testing.T) {
	for _, c := range []struct {
		start, size string
		want        []string
		detail      string
	}{
		{"172.20.8.1", `"2"`, []string{"172.20.8.1/32", "172.20.8.2/32"}, "172.20.8.1–172.20.8.2"},
		{"10.0.0.0", `512`, []string{"10.0.0.0/23"}, "10.0.0.0/23"},
		// Без размера пул неизвестен: /24 могла бы накрыть всю LAN.
		{"172.16.24.33", ``, []string{"def"}, ""},
		{"", `"200"`, []string{"def"}, ""},
	} {
		got := poolCIDRs(rciPool{PoolStart: c.start, PoolSize: []byte(c.size)}, []string{"def"})
		if !slices.Equal(got, c.want) {
			t.Fatalf("%s+%s = %v, want %v", c.start, c.size, got, c.want)
		}
		if c.detail != "" && poolDetail(got) != c.detail {
			t.Fatalf("detail = %q, want %q", poolDetail(got), c.detail)
		}
	}
}

// Смена пула, холодный старт без RCI, выключение: прежние записи не остаются в группе,
// а своя запись пользователя из пула выключенного сервера не снимается.
func TestPoolSubnetsInjectedAreRemembered(t *testing.T) {
	rci := &fakeRCI{answers: map[string]string{}}
	pool := func(start, size string) {
		rci.answers["/show/rc/sstp-server"] = `{"pool-start":"` + start + `","pool-size":"` + size + `"}`
	}
	dir := t.TempDir()
	newOp := func() *Operator {
		return &Operator{configDir: dir, rci: rci, hasComponent: func(n string) bool { return n == "sstp-server" }}
	}
	on := ExtConfig{ServerRouting: ServerRoutingConfig{EnabledServers: []string{"keenetic_sstp"}}}
	ctx := context.Background()
	user := []string{"192.168.1.50"}

	pool("192.168.1.200", "10")
	groups, _ := newOp().syncGroupsWithExt(ctx, []Group{{ID: "g", Devices: GroupDevices{Allow: user}}}, on)
	pool("192.168.1.100", "4")
	groups, _ = newOp().syncGroupsWithExt(ctx, groups, on)
	if want := []string{"192.168.1.50", "192.168.1.100/30"}; !slices.Equal(groups[0].Devices.Allow, want) {
		t.Fatalf("after pool change allow = %v, want %v", groups[0].Devices.Allow, want)
	}
	rci.err = context.DeadlineExceeded
	cold := newOp()
	groups, _ = cold.syncGroupsWithExt(ctx, groups, ExtConfig{})
	if !slices.Equal(groups[0].Devices.Allow, user) {
		t.Fatalf("cold disable allow = %v, want %v", groups[0].Devices.Allow, user)
	}
	if !slices.Contains(cold.managedSubnets(), "192.168.1.100/30") {
		t.Fatalf("managedSubnets = %v", cold.managedSubnets())
	}

	rci.err = nil
	pool("10.9.0.0", "256")
	own := []Group{{ID: "g", Devices: GroupDevices{Allow: []string{"10.9.0.0/24"}}}}
	if kept, changed := newOp().syncGroupsWithExt(ctx, own, ExtConfig{}); changed {
		t.Fatalf("user entry of a disabled server changed: %v", kept[0].Devices.Allow)
	}
}
