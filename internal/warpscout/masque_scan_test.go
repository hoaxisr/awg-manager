package warpscout

import (
	"context"
	"encoding/binary"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
	"time"
)

func TestBuildMasqueCandidates(t *testing.T) {
	cands := buildMasqueCandidates(Filters{
		Protocol:        ProtocolMasque,
		MasqueTransport: MasqueTransportAuto,
		MasqueSNIPreset: "default",
	}, nil)
	if len(cands) != 12 {
		t.Fatalf("expected 12 default candidates (6 SNIs x 2 transports), got %d", len(cands))
	}
	if cands[0].Transport != MasqueTransportHTTP3 || cands[1].Transport != MasqueTransportHTTP2 {
		t.Fatalf("expected interleaved http3/http2, got %s then %s", cands[0].Transport, cands[1].Transport)
	}
	if cands[0].Endpoint != "162.159.198.1:443" || cands[1].Endpoint != "162.159.198.2:443" {
		t.Fatalf("unexpected endpoints: %s / %s", cands[0].Endpoint, cands[1].Endpoint)
	}

	custom := buildMasqueCandidates(Filters{
		Protocol:        ProtocolMasque,
		MasqueTransport: MasqueTransportHTTP2,
		MasqueSNIPreset: "custom",
		MasqueSNI:       "yandex.ru, bad..sni, -inject, vk.com",
		Ports:           []int{8443},
	}, nil)
	if len(custom) != 2 {
		t.Fatalf("expected 2 valid custom candidates, got %d: %+v", len(custom), custom)
	}
	if custom[0].Transport != MasqueTransportHTTP2 || custom[0].SNI != "yandex.ru" || custom[0].Endpoint != "162.159.198.2:8443" {
		t.Fatalf("unexpected first custom candidate: %+v", custom[0])
	}
	if custom[1].SNI != "vk.com" {
		t.Fatalf("expected second SNI vk.com, got %q", custom[1].SNI)
	}
}

func TestMasqueHitMatchesFilters(t *testing.T) {
	base := Hit{
		Endpoint: "162.159.198.1:443",
		PingMs:   45,
		Colo:     "HEL",
		Loc:      "FI",
		TgOK:     true,
	}
	if !masqueHitMatchesFilters(base, Filters{ExcludeColos: []string{"DME"}, AllowedCountries: []string{"FI"}, MaxRTTMs: 100, RequireTelegram: true}) {
		t.Fatal("expected matching hit to pass")
	}
	if masqueHitMatchesFilters(base, Filters{ExcludeColos: []string{"HEL"}}) {
		t.Fatal("expected excluded colo HEL to fail")
	}
	if masqueHitMatchesFilters(base, Filters{AllowedCountries: []string{"DE"}}) {
		t.Fatal("expected country mismatch to fail")
	}
	if masqueHitMatchesFilters(base, Filters{MaxRTTMs: 30}) {
		t.Fatal("expected MaxRTTMs to reject ping=45")
	}
	noTg := base
	noTg.TgOK = false
	if masqueHitMatchesFilters(noTg, Filters{RequireTelegram: true}) {
		t.Fatal("expected RequireTelegram to reject TgOK=false")
	}
}

func TestDialSOCKS5_NoAuthIPv4Connect(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()

	done := make(chan error, 1)
	go func() {
		c, err := ln.Accept()
		if err != nil {
			done <- err
			return
		}
		defer c.Close()

		var greeting [3]byte
		if _, err := io.ReadFull(c, greeting[:]); err != nil {
			done <- err
			return
		}
		if _, err := c.Write([]byte{0x05, 0x00}); err != nil {
			done <- err
			return
		}
		var reqHdr [4]byte
		if _, err := io.ReadFull(c, reqHdr[:]); err != nil {
			done <- err
			return
		}
		var dstIP [4]byte
		if _, err := io.ReadFull(c, dstIP[:]); err != nil {
			done <- err
			return
		}
		var dstPort [2]byte
		if _, err := io.ReadFull(c, dstPort[:]); err != nil {
			done <- err
			return
		}
		if net.IP(dstIP[:]).String() != "149.154.167.50" || binary.BigEndian.Uint16(dstPort[:]) != 443 {
			done <- errors.New("unexpected SOCKS5 connect target")
			return
		}
		if _, err := c.Write([]byte{0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 80}); err != nil {
			done <- err
			return
		}
		_, _ = c.Write([]byte("OK"))
		done <- nil
	}()

	conn, err := dialSOCKS5(context.Background(), ln.Addr().String(), "149.154.167.50", 443)
	if err != nil {
		t.Fatalf("dialSOCKS5: %v", err)
	}
	defer conn.Close()
	buf := make([]byte, 2)
	if _, err := io.ReadFull(conn, buf); err != nil || string(buf) != "OK" {
		t.Fatalf("unexpected tunneled payload %q (%v)", buf, err)
	}
	if err := <-done; err != nil {
		t.Fatalf("mock SOCKS5 server error: %v", err)
	}
}

func TestBuildMasqueSocksArgs(t *testing.T) {
	h3 := buildMasqueSocksArgs("/tmp/cfg.json", "10800", MasqueTransportHTTP3, "yandex.ru", 443)
	if !slices.Contains(h3, "--always-reconnect") {
		t.Fatalf("expected --always-reconnect in usque socks args: %v", h3)
	}
	if !slices.Contains(h3, "1.1.1.1") || slices.Contains(h3, "--http2") {
		t.Fatalf("unexpected http3 socks args: %v", h3)
	}
	h2 := buildMasqueSocksArgs("/tmp/cfg.json", "10801", MasqueTransportHTTP2, "vk.com", 8443)
	if !slices.Contains(h2, "--http2") || !slices.Contains(h2, "--always-reconnect") {
		t.Fatalf("expected --http2 and --always-reconnect in http2 socks args: %v", h2)
	}
}

func TestWaitSOCKSReady_WaitsForMasqueConnectAndFailsFast(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	go func() {
		for {
			c, err := ln.Accept()
			if err != nil {
				return
			}
			_ = c.Close()
		}
	}()

	// 1. Локальный SOCKS порт уже открыт, но туннель упал при подключении — должны упасть сразу с ошибкой usque.
	outFail := &limitedTailBuffer{}
	_, _ = outFail.Write([]byte("2026/12/02 SOCKS proxy listening on 127.0.0.1:1080\n2026/12/02 Failed to connect tunnel: tls: handshake timeout\n"))
	doneFail := make(chan struct{})
	err = waitSOCKSReady(context.Background(), ln.Addr().String(), doneFail, func() error { return nil }, outFail)
	if err == nil || !strings.Contains(err.Error(), "Failed to connect tunnel") {
		t.Fatalf("expected fast tunnel error, got %v", err)
	}

	// 2. Если сразу после Connected пришло падение туннеля, отражаем последнее состояние и падаем быстро.
	outFlap := &limitedTailBuffer{}
	_, _ = outFlap.Write([]byte("2026/12/02 Connected to MASQUE server\n2026/12/02 Tunnel connection failed: 403 Forbidden\n"))
	if err := waitSOCKSReady(context.Background(), ln.Addr().String(), doneFail, func() error { return nil }, outFlap); err == nil || !strings.Contains(err.Error(), "Tunnel connection failed") {
		t.Fatalf("expected post-connect failure to fail fast, got %v", err)
	}

	// 3. Туннель подключается с задержкой после бинда SOCKS — ждём "Connected to MASQUE server".
	outWait := &limitedTailBuffer{}
	_, _ = outWait.Write([]byte("2026/12/02 SOCKS proxy listening on 127.0.0.1:1080\n"))
	timer := time.AfterFunc(150*time.Millisecond, func() {
		_, _ = outWait.Write([]byte("2026/12/02 Connected to MASQUE server\n"))
	})
	defer timer.Stop()
	doneOK := make(chan struct{})
	if err := waitSOCKSReady(context.Background(), ln.Addr().String(), doneOK, func() error { return nil }, outWait); err != nil {
		t.Fatalf("expected waitSOCKSReady to succeed after Connected log, got %v", err)
	}
}

func TestFetchTraceViaSOCKS5_UsesDirectCloudflareIP(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()

	var targetHost string
	var targetPort uint16
	done := make(chan error, 1)

	httpSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Host != "cp.cloudflare.com" {
			t.Errorf("expected Host cp.cloudflare.com, got %q", r.Host)
		}
		_, _ = w.Write([]byte("colo=HEL\nloc=FI\nwarp=on\n"))
	}))
	defer httpSrv.Close()

	go func() {
		c, err := ln.Accept()
		if err != nil {
			done <- err
			return
		}
		defer c.Close()

		var hdr [3]byte
		if _, err := io.ReadFull(c, hdr[:]); err != nil {
			done <- err
			return
		}
		if _, err := c.Write([]byte{0x05, 0x00}); err != nil {
			done <- err
			return
		}
		var req [4]byte
		if _, err := io.ReadFull(c, req[:]); err != nil {
			done <- err
			return
		}
		switch req[3] {
		case 0x01:
			var ip [4]byte
			if _, err := io.ReadFull(c, ip[:]); err != nil {
				done <- err
				return
			}
			targetHost = net.IP(ip[:]).String()
		default:
			done <- errors.New("expected direct IPv4 ATYP=1 for cp.cloudflare.com")
			return
		}
		var portBuf [2]byte
		if _, err := io.ReadFull(c, portBuf[:]); err != nil {
			done <- err
			return
		}
		targetPort = binary.BigEndian.Uint16(portBuf[:])
		if _, err := c.Write([]byte{0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 80}); err != nil {
			done <- err
			return
		}

		up, err := net.Dial("tcp", httpSrv.Listener.Addr().String())
		if err != nil {
			done <- err
			return
		}
		defer up.Close()
		go func() { _, _ = io.Copy(up, c) }()
		_, _ = io.Copy(c, up)
		done <- nil
	}()

	tr, _, err := fetchTraceViaSOCKS5(context.Background(), ln.Addr().String())
	if err != nil {
		t.Fatalf("fetchTraceViaSOCKS5: %v", err)
	}
	if err := <-done; err != nil {
		t.Fatalf("socks5 proxy err: %v", err)
	}
	if targetHost != "1.1.1.1" || targetPort != 80 {
		t.Fatalf("expected SOCKS5 target 1.1.1.1:80, got %s:%d", targetHost, targetPort)
	}
	if tr.Colo != "HEL" || tr.Warp != "on" {
		t.Fatalf("unexpected trace result: %+v", tr)
	}
}
