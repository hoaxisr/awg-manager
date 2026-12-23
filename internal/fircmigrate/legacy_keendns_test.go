package fircmigrate

import (
	"context"
	"errors"
	"slices"
	"strings"
	"testing"
)

// keendnsRouter отвечает на команды по ключу «имя аргументы»; чего нет в
// ответах — успех с пустым выводом. Вызовы записываются.
type keendnsRouter struct {
	fails map[string]string // команда → stderr отказа
	out   map[string]string // команда → вывод успеха
	calls []string
}

func (r *keendnsRouter) run(_ context.Context, name string, args ...string) ([]byte, error) {
	c := strings.Join(append([]string{name}, args...), " ")
	r.calls = append(r.calls, c)
	if msg, ok := r.fails[c]; ok {
		return []byte(msg), errors.New("exit status 1")
	}
	return []byte(r.out[c]), nil
}

const (
	kdS = "iptables -w -t mangle -S FEXT_c100d001"
	kdF = "iptables -w -t mangle -F FEXT_c100d001"
	kdX = "iptables -w -t mangle -X FEXT_c100d001"
)

func TestTeardownLegacyKeenDNS_RemovesChainThenSets(t *testing.T) {
	r := &keendnsRouter{out: map[string]string{"ipset list -n": "FEXT_CLOUD\nother\nFEXT_CLOUD_TMP\n"}}
	if err := TeardownLegacyKeenDNS(context.Background(), r.run); err != nil {
		t.Fatal(err)
	}
	want := []string{kdS, kdF, kdX, "ipset list -n", "ipset destroy FEXT_CLOUD_TMP", "ipset destroy FEXT_CLOUD"}
	if !slices.Equal(r.calls, want) {
		t.Fatalf("calls:\n%q\nwant:\n%q", r.calls, want)
	}
}

func TestTeardownLegacyKeenDNS_MissingChainIsNotError(t *testing.T) {
	r := &keendnsRouter{fails: map[string]string{kdS: "iptables: No chain/target/match by that name."}}
	if err := TeardownLegacyKeenDNS(context.Background(), r.run); err != nil {
		t.Fatal(err)
	}
	if slices.Contains(r.calls, kdF) {
		t.Fatalf("flush of a missing chain: %q", r.calls)
	}
}

// Ошибка называет команду и несёт stderr: иначе журнал старта бесполезен.
func TestTeardownLegacyKeenDNS_ErrorNamesCommandAndStderr(t *testing.T) {
	r := &keendnsRouter{
		fails: map[string]string{
			kdF:                        "iptables: Resource temporarily unavailable.",
			"ipset destroy FEXT_CLOUD": "ipset v7.11: Set cannot be destroyed: it is in use by a kernel component",
		},
		out: map[string]string{"ipset list -n": "FEXT_CLOUD\n"},
	}
	err := TeardownLegacyKeenDNS(context.Background(), r.run)
	if err == nil {
		t.Fatal("want error")
	}
	for _, s := range []string{
		"iptables -t mangle -F FEXT_c100d001", "Resource temporarily unavailable",
		"ipset destroy FEXT_CLOUD", "in use by a kernel component",
	} {
		if !strings.Contains(err.Error(), s) {
			t.Errorf("error %q lacks %q", err, s)
		}
	}
}

// Отказ -S, не означающий «цепочки нет», — ошибка, и наборы не трогаются.
func TestTeardownLegacyKeenDNS_UnreadableChainIsError(t *testing.T) {
	r := &keendnsRouter{
		fails: map[string]string{kdS: "iptables v1.8.7 (legacy): can't initialize iptables table `mangle': Permission denied (you must be root)"},
		out:   map[string]string{"ipset list -n": "FEXT_CLOUD\n"},
	}
	err := TeardownLegacyKeenDNS(context.Background(), r.run)
	if err == nil || !strings.Contains(err.Error(), "iptables -t mangle -S FEXT_c100d001") || !strings.Contains(err.Error(), "Permission denied") {
		t.Fatalf("err = %v", err)
	}
	if !slices.Equal(r.calls, []string{kdS}) {
		t.Fatalf("calls after unreadable chain: %q", r.calls)
	}
}
