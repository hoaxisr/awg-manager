package warpscout

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/signature"
)

const (
	masqueMaxCandidates    = 24
	masqueProbeReadyWait   = 7 * time.Second
	masqueProbeHTTPTimeout = 6 * time.Second
	masqueTelegramTimeout  = 3500 * time.Millisecond
)

var defaultMasqueFallbackSNIs = []string{
	MasqueDefaultSNI,
	"yandex.ru",
	"vk.com",
	"ozon.ru",
	"max.ru",
	"cloudflare.com",
}

// MasqueProbeCandidate — одна комбинация транспорта, SNI и порта для проверки MASQUE.
type MasqueProbeCandidate struct {
	Transport string
	SNI       string
	Host      string
	Port      int
	Endpoint  string
}

// MasqueProber выполняет проверку одной комбинации MASQUE через usque.
type MasqueProber interface {
	Probe(ctx context.Context, usqueBin string, acct *MasqueAccount, cand MasqueProbeCandidate, requireTelegram bool) (Hit, error)
}

func buildMasqueCandidates(f Filters, acct *MasqueAccount) []MasqueProbeCandidate {
	var transports []string
	switch strings.ToLower(strings.TrimSpace(f.MasqueTransport)) {
	case MasqueTransportHTTP3:
		transports = []string{MasqueTransportHTTP3}
	case MasqueTransportHTTP2:
		transports = []string{MasqueTransportHTTP2}
	default:
		transports = []string{MasqueTransportHTTP3, MasqueTransportHTTP2}
	}

	snis := resolveMasqueSNIs(f)

	var ports []int
	seenPort := map[int]bool{}
	for _, p := range f.Ports {
		if p > 0 && p < 65536 && !seenPort[p] {
			seenPort[p] = true
			ports = append(ports, p)
			if len(ports) >= 4 {
				break
			}
		}
	}
	if len(ports) == 0 {
		ports = []int{MasqueDefaultPort}
	}

	h3Host := MasqueDefaultH3Endpoint
	h2Host := MasqueDefaultH2Endpoint
	if acct != nil {
		if h := stripEndpointPort(acct.EndpointV4); h != "" {
			h3Host = h
		}
		if h := stripEndpointPort(acct.EndpointH2V4); h != "" {
			h2Host = h
		}
	}

	out := make([]MasqueProbeCandidate, 0, masqueMaxCandidates)
	for _, port := range ports {
		for _, sni := range snis {
			for _, tr := range transports {
				host := h3Host
				if tr == MasqueTransportHTTP2 {
					host = h2Host
				}
				out = append(out, MasqueProbeCandidate{
					Transport: tr,
					SNI:       sni,
					Host:      host,
					Port:      port,
					Endpoint:  net.JoinHostPort(host, strconv.Itoa(port)),
				})
				if len(out) >= masqueMaxCandidates {
					return out
				}
			}
		}
	}
	return out
}

func resolveMasqueSNIs(f Filters) []string {
	out := make([]string, 0, 8)
	seen := map[string]bool{}
	add := func(s string) {
		s = strings.TrimSpace(strings.ToLower(s))
		if s == "" || seen[s] || ValidateMasqueSNI(s) != nil {
			return
		}
		seen[s] = true
		out = append(out, s)
	}

	preset := signature.CanonicalHostPreset(f.MasqueSNIPreset)
	switch preset {
	case signature.HostPresetCustom:
		fields := strings.FieldsFunc(f.MasqueSNI, func(r rune) bool {
			return r == ',' || r == ';' || r == ' ' || r == '\t' || r == '\n'
		})
		for _, d := range fields {
			add(d)
			if len(out) >= 8 {
				break
			}
		}
		if len(out) == 0 {
			add(MasqueDefaultSNI)
		}
	case signature.HostPresetRU, signature.HostPresetCDN:
		add(MasqueDefaultSNI)
		if pool, ok := signature.PresetDomains(preset); ok {
			for _, d := range pool {
				add(d)
				if len(out) >= 7 {
					break
				}
			}
		}
	default:
		for _, d := range defaultMasqueFallbackSNIs {
			add(d)
		}
	}
	return out
}

// UsqueSocksProber тестирует комбинацию MASQUE через временный процесс `usque socks`
// на 127.0.0.1 без создания/изменения интерфейсов OpkgTun.
type UsqueSocksProber struct{}

func buildMasqueSocksArgs(cfgPath, socksPort, transport, sni string, connectPort int) []string {
	args := []string{
		"-c", cfgPath,
		"socks",
		"-b", "127.0.0.1",
		"-p", socksPort,
		"-P", strconv.Itoa(connectPort),
		"-s", sni,
		"-d", "1.1.1.1",
		"-d", "1.0.0.1",
		"-S",
		"--always-reconnect",
		"-m", strconv.Itoa(DefaultMTU),
		"-k", "15s",
		"-r", "1s",
	}
	if transport == MasqueTransportHTTP2 {
		args = append(args, "--http2")
	}
	return args
}

func isUsqueErrorLine(l string) bool {
	return strings.Contains(l, "Failed to connect tunnel:") ||
		strings.Contains(l, "Tunnel connection failed:") ||
		strings.Contains(l, "Config not loaded") ||
		strings.Contains(l, "Failed to ")
}

func inspectUsqueProbeOutput(raw string) (connected bool, failMsg string) {
	for _, line := range strings.Split(raw, "\n") {
		l := strings.TrimSpace(line)
		if l == "" {
			continue
		}
		if strings.Contains(l, "Connected to MASQUE server") {
			connected = true
			failMsg = ""
			continue
		}
		if isUsqueErrorLine(l) {
			connected = false
			failMsg = l
		}
	}
	return connected, failMsg
}

func lastUsqueErrorLine(raw string) string {
	var last string
	for _, line := range strings.Split(raw, "\n") {
		l := strings.TrimSpace(line)
		if l == "" {
			continue
		}
		if isUsqueErrorLine(l) {
			last = l
		}
	}
	return last
}

// Probe запускает временный SOCKS5 прокси usque и снимает Cloudflare trace + RTT.
func (p *UsqueSocksProber) Probe(ctx context.Context, usqueBin string, acct *MasqueAccount, cand MasqueProbeCandidate, requireTelegram bool) (Hit, error) {
	if usqueBin == "" {
		return Hit{}, errors.New("бинарник usque не установлен")
	}
	if err := ValidateMasqueSNI(cand.SNI); err != nil {
		return Hit{}, err
	}
	tr, err := ValidateMasqueTransport(cand.Transport)
	if err != nil {
		return Hit{}, err
	}
	port, err := ValidateMasquePort(cand.Port)
	if err != nil {
		return Hit{}, err
	}

	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return Hit{}, fmt.Errorf("выделить локальный порт для проверки MASQUE: %w", err)
	}
	socksAddr := ln.Addr().String()
	_ = ln.Close()
	_, socksPort, _ := net.SplitHostPort(socksAddr)

	tmpDir, err := os.MkdirTemp("", "awgm-usque-probe-*")
	if err != nil {
		return Hit{}, err
	}
	defer os.RemoveAll(tmpDir)

	cfgPath := filepath.Join(tmpDir, "config.json")
	if err := WriteUsqueConfig(cfgPath, acct, cand.Host, cand.Host); err != nil {
		return Hit{}, err
	}

	args := buildMasqueSocksArgs(cfgPath, socksPort, tr, cand.SNI, port)

	probeCtx, cancel := context.WithCancel(ctx)
	defer cancel()

	cmd := exec.CommandContext(probeCtx, usqueBin, args...)
	setMasqueCmdAttr(cmd)
	var errBuf limitedTailBuffer
	cmd.Stderr = &errBuf
	cmd.Stdout = &errBuf

	startAt := time.Now()
	if err := cmd.Start(); err != nil {
		return Hit{}, fmt.Errorf("запуск usque socks: %w", err)
	}
	var (
		waitErrMu sync.Mutex
		waitErr   error
	)
	doneCh := make(chan struct{})
	go func() {
		err := cmd.Wait()
		waitErrMu.Lock()
		waitErr = err
		waitErrMu.Unlock()
		close(doneCh)
	}()
	defer func() {
		select {
		case <-doneCh:
			cancel()
		default:
			cancel()
			_ = killMasqueProcess(cmd.Process)
			<-doneCh
		}
	}()

	getWaitErr := func() error {
		waitErrMu.Lock()
		defer waitErrMu.Unlock()
		return waitErr
	}

	if err := waitSOCKSReady(probeCtx, socksAddr, doneCh, getWaitErr, &errBuf); err != nil {
		return Hit{}, err
	}
	handshakeMs := int(time.Since(startAt).Milliseconds())
	if handshakeMs <= 0 {
		handshakeMs = 1
	}

	trRes, pingMs, err := fetchTraceViaSOCKS5(probeCtx, socksAddr)
	if err != nil {
		if msg := lastUsqueErrorLine(errBuf.String()); msg != "" {
			return Hit{}, fmt.Errorf("%s (%w)", msg, err)
		}
		return Hit{}, err
	}
	if trRes.Colo == "" {
		return Hit{}, errors.New("в ответе Cloudflare trace отсутствует colo")
	}

	tgOK := false
	if requireTelegram {
		tgCtx, tgCancel := context.WithTimeout(probeCtx, masqueTelegramTimeout)
		c, tgErr := dialSOCKS5(tgCtx, socksAddr, "149.154.167.50", 443)
		tgCancel()
		if tgErr == nil {
			tgOK = true
			_ = c.Close()
		}
	}

	ep := cand.Endpoint
	if ep == "" {
		ep = net.JoinHostPort(cand.Host, strconv.Itoa(port))
	}
	return Hit{
		Endpoint:    ep,
		HandshakeMs: handshakeMs,
		PingMs:      pingMs,
		Colo:        trRes.Colo,
		Loc:         trRes.Loc,
		Warp:        trRes.Warp,
		TgOK:        tgOK,
		Masque: &MasqueParams{
			Transport: tr,
			SNI:       cand.SNI,
			Port:      port,
		},
	}, nil
}

func waitSOCKSReady(ctx context.Context, addr string, doneCh <-chan struct{}, getWaitErr func() error, out *limitedTailBuffer) error {
	deadline := time.NewTimer(masqueProbeReadyWait)
	defer deadline.Stop()
	ticker := time.NewTicker(80 * time.Millisecond)
	defer ticker.Stop()

	d := net.Dialer{Timeout: 250 * time.Millisecond}
	for {
		select {
		case <-doneCh:
			msg := strings.TrimSpace(out.String())
			if msg != "" {
				return fmt.Errorf("usque socks завершился: %s", msg)
			}
			return fmt.Errorf("usque socks завершился: %v", getWaitErr())
		case <-deadline.C:
			if msg := lastUsqueErrorLine(out.String()); msg != "" {
				return errors.New(msg)
			}
			return errors.New("таймаут ожидания подключения MASQUE / SOCKS5 usque")
		case <-ctx.Done():
			return ctx.Err()
		case <-ticker.C:
			connected, failMsg := inspectUsqueProbeOutput(out.String())
			if !connected {
				if failMsg != "" {
					return errors.New(failMsg)
				}
				continue
			}
			c, err := d.DialContext(ctx, "tcp", addr)
			if err == nil {
				_ = c.Close()
				return nil
			}
		}
	}
}

func fetchTraceViaSOCKS5(ctx context.Context, socksAddr string) (TraceResult, int, error) {
	reqCtx, cancel := context.WithTimeout(ctx, masqueProbeHTTPTimeout)
	defer cancel()

	client := &http.Client{
		Timeout: masqueProbeHTTPTimeout,
		Transport: &http.Transport{
			DisableKeepAlives: true,
			DialContext: func(dctx context.Context, network, address string) (net.Conn, error) {
				if network != "tcp" && network != "tcp4" && network != "tcp6" {
					return nil, fmt.Errorf("неподдерживаемый транспорт %s", network)
				}
				host, portStr, err := net.SplitHostPort(address)
				if err != nil {
					return nil, err
				}
				port, err := strconv.Atoi(portStr)
				if err != nil || port < 1 || port > 65535 {
					return nil, fmt.Errorf("некорректный порт %q", portStr)
				}
				if strings.EqualFold(host, "cp.cloudflare.com") {
					host = "1.1.1.1"
				}
				return dialSOCKS5(dctx, socksAddr, host, port)
			},
		},
	}

	req, err := http.NewRequestWithContext(reqCtx, http.MethodGet, TraceURL, nil)
	if err != nil {
		return TraceResult{}, 0, err
	}
	t0 := time.Now()
	resp, err := client.Do(req)
	if err != nil {
		return TraceResult{}, 0, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return TraceResult{}, 0, fmt.Errorf("trace HTTP %d", resp.StatusCode)
	}
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 8192))
	if err != nil {
		return TraceResult{}, 0, err
	}
	pingMs := int(time.Since(t0).Milliseconds())
	if pingMs <= 0 {
		pingMs = 1
	}
	return ParseTrace(string(raw)), pingMs, nil
}

// dialSOCKS5 выполняет минимальное RFC 1928 рукопожатие без аутентификации к локальному прокси.
func dialSOCKS5(ctx context.Context, proxyAddr, targetHost string, targetPort int) (net.Conn, error) {
	var d net.Dialer
	conn, err := d.DialContext(ctx, "tcp", proxyAddr)
	if err != nil {
		return nil, err
	}
	success := false
	defer func() {
		if !success {
			_ = conn.Close()
		}
	}()

	if dl, ok := ctx.Deadline(); ok {
		_ = conn.SetDeadline(dl)
		defer func() { _ = conn.SetDeadline(time.Time{}) }()
	}

	if _, err := conn.Write([]byte{0x05, 0x01, 0x00}); err != nil {
		return nil, err
	}
	var authResp [2]byte
	if _, err := io.ReadFull(conn, authResp[:]); err != nil {
		return nil, err
	}
	if authResp[0] != 0x05 || authResp[1] != 0x00 {
		return nil, errors.New("SOCKS5: отказ метода аутентификации")
	}

	req := make([]byte, 0, 7+len(targetHost))
	req = append(req, 0x05, 0x01, 0x00)
	if ip, err := netip.ParseAddr(targetHost); err == nil {
		ip = ip.Unmap()
		if ip.Is4() {
			req = append(req, 0x01)
			b := ip.As4()
			req = append(req, b[:]...)
		} else {
			req = append(req, 0x04)
			b := ip.As16()
			req = append(req, b[:]...)
		}
	} else {
		if len(targetHost) > 255 {
			return nil, errors.New("SOCKS5: слишком длинное имя хоста")
		}
		req = append(req, 0x03, byte(len(targetHost)))
		req = append(req, targetHost...)
	}
	var portBytes [2]byte
	binary.BigEndian.PutUint16(portBytes[:], uint16(targetPort))
	req = append(req, portBytes[:]...)

	if _, err := conn.Write(req); err != nil {
		return nil, err
	}
	var hdr [4]byte
	if _, err := io.ReadFull(conn, hdr[:]); err != nil {
		return nil, err
	}
	if hdr[0] != 0x05 || hdr[1] != 0x00 {
		return nil, fmt.Errorf("SOCKS5: ошибка подключения код %d", hdr[1])
	}

	var addrLen int
	switch hdr[3] {
	case 0x01:
		addrLen = 4
	case 0x04:
		addrLen = 16
	case 0x03:
		var lb [1]byte
		if _, err := io.ReadFull(conn, lb[:]); err != nil {
			return nil, err
		}
		addrLen = int(lb[0])
	default:
		return nil, errors.New("SOCKS5: неизвестный тип адреса в ответе")
	}
	if addrLen+2 > 0 {
		discard := make([]byte, addrLen+2)
		if _, err := io.ReadFull(conn, discard); err != nil {
			return nil, err
		}
	}
	success = true
	return conn, nil
}

func (s *Service) masqueProber() MasqueProber {
	if s.d.MasqueProber != nil {
		return s.d.MasqueProber
	}
	return &UsqueSocksProber{}
}

func (s *Service) ensureMasqueAccount(ctx context.Context) (*MasqueAccount, error) {
	if a := s.d.Store.MasqueAccount(); a != nil && a.PrivateKey != "" && a.EndpointPubKey != "" {
		return a, nil
	}
	s.masqueAcctMu.Lock()
	defer s.masqueAcctMu.Unlock()
	if a := s.d.Store.MasqueAccount(); a != nil && a.PrivateKey != "" && a.EndpointPubKey != "" {
		return a, nil
	}
	lic := ""
	if primary := s.d.Store.Account(); primary != nil && primary.WarpPlus && primary.License != "" {
		lic = primary.License
	}
	acct, _, err := s.enrollMasqueAccount(ctx, lic)
	if err != nil {
		return nil, err
	}
	if err := s.d.Store.SaveMasqueAccount(acct); err != nil {
		s.deregisterMasqueAccount(ctx, acct)
		return nil, err
	}
	return acct, nil
}

func masqueHitMatchesFilters(h Hit, f Filters) bool {
	if f.RequireTelegram && !h.TgOK {
		return false
	}
	if f.MaxRTTMs > 0 && h.PingMs > f.MaxRTTMs {
		return false
	}
	colo := strings.ToUpper(strings.TrimSpace(h.Colo))
	for _, ex := range f.ExcludeColos {
		if strings.EqualFold(colo, ex) {
			return false
		}
	}
	if len(f.AllowedCountries) > 0 {
		loc := strings.ToUpper(strings.TrimSpace(h.Loc))
		matched := false
		for _, ac := range f.AllowedCountries {
			if strings.EqualFold(loc, ac) {
				matched = true
				break
			}
		}
		if !matched {
			return false
		}
	}
	return true
}

// probeMasqueCandidates прогоняет кандидатов MASQUE и вызывает onStep по каждому завершённому кандидату.
// Используется как ручным сканом, так и автопилотом.
func (s *Service) probeMasqueCandidates(
	ctx context.Context,
	usqueBin string,
	acct *MasqueAccount,
	f Filters,
	maxHits, maxCandidates int,
	exclude []string,
	onStep func(done, total int, matchedHit *Hit),
) ([]Hit, error) {
	cands := buildMasqueCandidates(f, acct)
	if len(exclude) > 0 {
		exMap := make(map[string]bool, len(exclude))
		for _, e := range exclude {
			exMap[strings.TrimSpace(e)] = true
		}
		filtered := make([]MasqueProbeCandidate, 0, len(cands))
		for _, c := range cands {
			key := c.Transport + "|" + c.SNI + "|" + c.Endpoint
			if exMap[key] {
				continue
			}
			filtered = append(filtered, c)
		}
		if len(filtered) > 0 {
			cands = filtered
		}
	}
	if maxCandidates > 0 && maxCandidates < len(cands) {
		cands = cands[:maxCandidates]
	}

	if onStep != nil {
		onStep(0, len(cands), nil)
	}

	workers := 2
	if runtime.GOARCH == "mips" || runtime.GOARCH == "mipsle" {
		workers = 1
	}
	if workers > len(cands) {
		workers = len(cands)
	}
	if workers < 1 {
		workers = 1
	}

	probeCtx, cancelProbe := context.WithCancel(ctx)
	defer cancelProbe()

	candCh := make(chan MasqueProbeCandidate, len(cands))
	for _, c := range cands {
		candCh <- c
	}
	close(candCh)

	prober := s.masqueProber()
	var (
		wg      sync.WaitGroup
		resMu   sync.Mutex
		done    int
		hits    []Hit
		lastErr error
	)

	for i := 0; i < workers; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for {
				select {
				case <-probeCtx.Done():
					return
				case cand, ok := <-candCh:
					if !ok {
						return
					}
					hit, pErr := prober.Probe(probeCtx, usqueBin, acct, cand, f.RequireTelegram)
					var matched *Hit
					resMu.Lock()
					done++
					curDone := done
					if pErr == nil && masqueHitMatchesFilters(hit, f) {
						hits = append(hits, hit)
						sortHits(hits)
						hCopy := hit
						matched = &hCopy
					} else if pErr != nil && !errors.Is(pErr, context.Canceled) {
						lastErr = pErr
					}
					reachedLimit := maxHits > 0 && len(hits) >= maxHits
					resMu.Unlock()

					if onStep != nil {
						onStep(curDone, len(cands), matched)
					}
					if reachedLimit {
						cancelProbe()
						return
					}
				}
			}
		}()
	}
	wg.Wait()

	if len(hits) == 0 && ctx.Err() == nil && lastErr != nil {
		return nil, lastErr
	}
	sortHits(hits)
	return hits, ctx.Err()
}

// runMasqueScan выполняет сканирование комбинаций MASQUE (transport + SNI) без создания интерфейсов OpkgTun.
func (s *Service) runMasqueScan(ctx context.Context, owner string, req ScanRequest) ([]Hit, error) {
	info := s.usqueInfo()
	if !info.Available || info.Path == "" {
		err := errors.New("usque не установлен — установите бинарник для сканирования MASQUE")
		s.finishScanWithError(err)
		return nil, err
	}

	acct, err := s.ensureMasqueAccount(ctx)
	if err != nil {
		if ctx.Err() != nil {
			s.finishScanAborted()
			return nil, ctx.Err()
		}
		err = fmt.Errorf("регистрация MASQUE: %w", err)
		s.finishScanWithError(err)
		return nil, err
	}

	var hits []Hit
	hits, runErr := s.probeMasqueCandidates(ctx, info.Path, acct, req.Filters, req.MaxHits, req.MaxCandidates, nil, func(done, total int, matchedHit *Hit) {
		s.mu.Lock()
		s.scan.Total = total
		if done > s.scan.Done {
			s.scan.Done = done
		}
		if matchedHit != nil {
			s.scan.Hits = append(s.scan.Hits, *matchedHit)
			sortHits(s.scan.Hits)
		}
		s.scan.ElapsedMs = int(s.d.Now().Sub(s.scan.StartedAt).Milliseconds())
		s.mu.Unlock()
		s.publish(TopicScan, s.ScanSnapshot())
	})

	s.mu.Lock()
	s.scan.Running = false
	s.scan.FinishedAt = s.d.Now()
	s.scan.ElapsedMs = int(s.scan.FinishedAt.Sub(s.scan.StartedAt).Milliseconds())
	if ctx.Err() != nil {
		s.scan.Aborted = true
	} else if len(s.scan.Hits) == 0 && runErr != nil {
		s.scan.Error = runErr.Error()
	}
	s.scanCancel = nil
	finalHits := len(s.scan.Hits)
	s.mu.Unlock()

	s.publish(TopicScan, s.ScanSnapshot())
	if finalHits > 0 {
		s.logInfo("scan", owner, fmt.Sprintf("MASQUE-скан завершён: найдено %d узлов", finalHits))
	} else if runErr != nil {
		s.logWarn("scan", owner, "MASQUE-скан завершился ошибкой: "+runErr.Error())
	}
	return hits, ctx.Err()
}

func (s *Service) finishScanAborted() {
	s.mu.Lock()
	s.scan.Running = false
	s.scan.Aborted = true
	s.scan.FinishedAt = s.d.Now()
	s.scan.ElapsedMs = int(s.scan.FinishedAt.Sub(s.scan.StartedAt).Milliseconds())
	s.scanCancel = nil
	s.mu.Unlock()
	s.publish(TopicScan, s.ScanSnapshot())
}

func (s *Service) finishScanWithError(err error) {
	s.mu.Lock()
	s.scan.Running = false
	s.scan.FinishedAt = s.d.Now()
	s.scan.ElapsedMs = int(s.scan.FinishedAt.Sub(s.scan.StartedAt).Milliseconds())
	s.scan.Error = err.Error()
	s.scanCancel = nil
	s.mu.Unlock()
	s.publish(TopicScan, s.ScanSnapshot())
}
