package connections

import (
	"context"
	"testing"
)

// Соединение с меткой группы firc подписано её именем; биты вне метки
// fircd (здесь младшие 0x8c) сопоставлению не мешают.
func TestList_FircGroupFromMark(t *testing.T) {
	withConntrack(t,
		`ipv4     2 tcp      6 100 ESTABLISHED src=192.168.1.15 dst=203.0.113.5 sport=40000 dport=443 packets=1 bytes=60 src=203.0.113.5 dst=192.168.1.15 sport=443 dport=40000 packets=1 bytes=60 [ASSURED] mark=1074069644 nmark=0 sc=0 nomac swan no_if attrs= use=2`,
		`ipv4     2 tcp      6 100 ESTABLISHED src=192.168.1.16 dst=203.0.113.6 sport=40001 dport=443 packets=1 bytes=60 src=203.0.113.6 dst=192.168.1.16 sport=443 dport=40001 packets=1 bytes=60 [ASSURED] mark=0 nmark=0 sc=0 nomac swan no_if attrs= use=2`,
	)
	svc := newCacheTestService(t)
	calls := 0
	svc.SetFircGroupsProvider(func(context.Context) map[uint32]string {
		calls++
		return map[uint32]string{0x40050000: "YouTube"}
	})
	res, err := svc.List(context.Background(), ListParams{Limit: 50})
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]string{}
	for _, c := range res.Connections {
		got[c.Src] = c.FircGroup
	}
	if got["192.168.1.15"] != "YouTube" || got["192.168.1.16"] != "" {
		t.Errorf("fircGroup = %v", got)
	}
	svc.InvalidateSnapshot()
	if _, err := svc.List(context.Background(), ListParams{Limit: 50}); err != nil || calls != 1 {
		t.Errorf("groups fetched %d times, want cached once", calls)
	}
}
