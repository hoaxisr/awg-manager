package routesmigrate

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestSubscriptionFormat(t *testing.T) {
	cases := []struct {
		name, body, want string
	}{
		{"hosts", "# comment\n0.0.0.0 a.com\n", "hosts"},
		{"hosts v6", "::1 localhost\n", "hosts"},
		{"adblock", "! Title: x\n||a.com^\n", "adblock"},
		{"adblock header", "[Adblock Plus 2.0]\n||a.com^\n", "adblock"},
		{"plain", "a.com\nb.com\n10.0.0.0/8\n", ""},
		{"empty", "", ""},
	}
	for _, c := range cases {
		if got := SubscriptionFormat([]byte(c.body)); got != c.want {
			t.Errorf("%s: SubscriptionFormat = %q, ждали %q", c.name, got, c.want)
		}
	}
}

func TestHTTPFetch_CapsBodyAndChecksStatus(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/missing" {
			http.NotFound(w, r)
			return
		}
		_, _ = w.Write([]byte(strings.Repeat("a", maxSubscriptionBody+100)))
	}))
	defer srv.Close()
	body, err := httpFetch(context.Background(), srv.URL+"/big")
	if err != nil || len(body) != maxSubscriptionBody {
		t.Errorf("big: len=%d err=%v", len(body), err)
	}
	if _, err := httpFetch(context.Background(), srv.URL+"/missing"); err == nil {
		t.Error("404 без ошибки")
	}
}

func TestRun_SubscriptionLosses(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/hosts":
			_, _ = w.Write([]byte("0.0.0.0 a.com\n"))
		case "/plain":
			_, _ = w.Write([]byte("a.com\n"))
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()
	d := dnsYT
	d.Subscriptions = []Subscription{{URL: srv.URL + "/hosts"}, {URL: srv.URL + "/plain"}, {URL: srv.URL + "/gone"}}
	r, f, _, _, _ := newTestRunner(t, []DNSList{d}, nil)
	r.fetch = httpFetch
	rep, err := r.Run(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	rr := rep.Rules[0]
	if !rr.Moved {
		t.Fatalf("правило = %+v", rr)
	}
	joined := strings.Join(rr.Losses, "\n")
	if !strings.Contains(joined, srv.URL+"/hosts") || !strings.Contains(joined, "hosts") {
		t.Errorf("нет потери про hosts: %v", rr.Losses)
	}
	if strings.Contains(joined, srv.URL+"/plain") {
		t.Errorf("лишняя потеря про plain: %v", rr.Losses)
	}
	if !strings.Contains(joined, "подписка "+srv.URL+"/gone не проверена") {
		t.Errorf("нет строки про недоступную подписку: %v", rr.Losses)
	}
	lists := f.created[0].Lists
	if len(lists) != 3 || lists[0].Interval != 86400 {
		t.Errorf("lists = %+v", lists)
	}
}
