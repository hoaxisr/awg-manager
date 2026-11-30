package api

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/singbox/router"
)

// fakeDesyncBinary подменяет awgm-box скриптом sh с телом body.
func fakeDesyncBinary(t *testing.T, body string) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "awgm-box")
	if err := os.WriteFile(path, []byte("#!/bin/sh\n"+body+"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	old := desyncBinary
	desyncBinary = func() string { return path }
	t.Cleanup(func() { desyncBinary = old })
}

func probeFake(t *testing.T, ctx context.Context, body, target string) (SingboxRouterDesyncProbeResult, error) {
	t.Helper()
	fakeDesyncBinary(t, body)
	o := router.Outbound{Type: "desync", Tag: "t"}
	return runDesyncProbe(ctx, o, target, "http", 5*time.Second)
}

func TestRunDesyncProbe(t *testing.T) {
	ctx := context.Background()
	const redirect = `echo '{"success":false,"protocol":"http","error":"HTTP redirect 301","error_kind":"redirect","redirect_url":"https://b/"}'; exit 1`

	t.Run("failed report with exit 1 is a result", func(t *testing.T) {
		res, err := probeFake(t, ctx, `echo '{"success":false,"protocol":"http","error":"x","error_kind":"timeout"}'; exit 1`, "https://a/")
		if err != nil || res.ErrorKind != "timeout" || res.Error != "x" {
			t.Fatalf("res=%+v err=%v", res, err)
		}
	})
	t.Run("success report", func(t *testing.T) {
		res, err := probeFake(t, ctx, `echo '{"success":true,"protocol":"tls"}'`, "a:443")
		if err != nil || !res.Success {
			t.Fatalf("res=%+v err=%v", res, err)
		}
	})
	for name, stderr := range map[string]string{
		"cobra error":     `echo 'Error: ttl' >&2; exit 1`,
		"log.Fatal error": `echo 'FATAL[0000] ttl' >&2; exit 1`,
	} {
		t.Run(name, func(t *testing.T) {
			_, err := probeFake(t, ctx, stderr, "a:443")
			var input errProbeInput
			if !errors.As(err, &input) || input.msg != "ttl" {
				t.Fatalf("err=%#v", err)
			}
		})
	}
	t.Run("colour disabled", func(t *testing.T) {
		res, err := probeFake(t, ctx, `case " $* " in *" --disable-color "*) echo '{"success":true,"protocol":"tls"}';; *) exit 1;; esac`, "a:443")
		if err != nil || !res.Success {
			t.Fatalf("res=%+v err=%v", res, err)
		}
	})
	t.Run("redirect on https is success", func(t *testing.T) {
		res, err := probeFake(t, ctx, redirect, "HTTPS://a/")
		if err != nil || !res.Success || res.Error != "" || res.RedirectURL != "https://b/" {
			t.Fatalf("res=%+v err=%v", res, err)
		}
	})
	t.Run("redirect on http is failure", func(t *testing.T) {
		res, err := probeFake(t, ctx, redirect, "http://a/")
		if err != nil || res.Success || res.RedirectURL != "https://b/" {
			t.Fatalf("res=%+v err=%v", res, err)
		}
	})
	t.Run("killed probe is an error", func(t *testing.T) {
		short, cancel := context.WithTimeout(ctx, 200*time.Millisecond)
		defer cancel()
		_, err := probeFake(t, short, `echo '{"success":true,"protocol":"tls"}'; exec sleep 30`, "a:443")
		if !errors.Is(err, context.DeadlineExceeded) {
			t.Fatalf("err=%v", err)
		}
	})
}
