package iproute2

import (
	"context"
	"errors"
	"strings"
	"testing"
)

// want — подстрока ошибки, по которой видно, какая ветка сработала; "" — ошибки нет.
func TestClassify(t *testing.T) {
	for _, c := range []struct {
		name string
		out  string
		err  error
		want string
	}{
		{"ip-full 4.4", "ip utility, iproute2-ss160111\n", nil, ""},
		{"ip-full 6.x", "ip utility, iproute2-6.11.0, libbpf 1.4.5\n", nil, ""},
		{"busybox", "BusyBox v1.37.0 (2026-02-13 14:22:43 UTC) multi-call binary.\n\nUsage: ip", errors.New("exit status 1"), "busybox"},
		{"нет файла", "", errors.New("no such file or directory"), "не запускается"},
		{"чужой вывод", "something else", nil, "не похож"},
	} {
		got := classify(c.out, c.err)
		switch {
		case c.want == "" && got != nil:
			t.Errorf("%s: classify = %v, want nil", c.name, got)
		case c.want != "" && (got == nil || !strings.Contains(got.Error(), c.want)):
			t.Errorf("%s: classify = %v, want ошибку с %q", c.name, got, c.want)
		}
	}
}

// Ensure: исправный ip — без переустановки; битый — переустановка и повторная
// проверка; не помогло — ошибка с причиной обеих попыток.
func TestEnsure(t *testing.T) {
	broken := errors.New("ссылка на busybox")
	for _, c := range []struct {
		name      string
		checks    []error // ответы check по порядку
		reinstall error
		wantCalls int // вызовов reinstall
		wantErr   bool
	}{
		{"исправен", []error{nil}, nil, 0, false},
		{"починился", []error{broken, nil}, nil, 1, false},
		{"не починился", []error{broken, broken}, nil, 1, true},
		{"opkg упал", []error{broken, broken}, errors.New("нет сети"), 1, true},
	} {
		i, calls := 0, 0
		check := func(context.Context) error { e := c.checks[i]; i++; return e }
		reinstall := func(context.Context) error { calls++; return c.reinstall }
		err := Ensure(context.Background(), check, reinstall)
		if calls != c.wantCalls || (err != nil) != c.wantErr {
			t.Errorf("%s: reinstall=%d err=%v", c.name, calls, err)
		}
		if c.reinstall != nil && (err == nil || !strings.Contains(err.Error(), "нет сети")) {
			t.Errorf("%s: причина opkg потеряна: %v", c.name, err)
		}
	}
}
