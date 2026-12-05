package subscription

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/sys/httpclient"
)

// EgressTransportSpec описывает конкретный способ скачивания URL подписки
// через выбранный исходящий интерфейс или каскадный туннель.
type EgressTransportSpec struct {
	Interface  string
	DNSServers []string
	ProxyURL   string
}

// EgressTransportResolver преобразует BindInterface/Detour подписки в
// конкретный сетевой транспорт для FetchWithEgress. Возвращает ошибку, если
// цель остановлена, недоступна или не поддерживает загрузку URL (например, awg3).
type EgressTransportResolver interface {
	ResolveFetchTransport(ctx context.Context, bindInterface, detour string) (EgressTransportSpec, error)
}

// FetchWithEgress скачивает URL подписки строго через заданный EgressTransportSpec
// (привязка сокета и DNS к интерфейсу роутера/AWG либо через локальный mixed
// inbound туннеля/подписки/сводной группы sing-box). Никогда не использует
// системный HTTP_PROXY или прямой маршрут при отказе.
func FetchWithEgress(ctx context.Context, raw string, headers []Header, opts FetchOpts, spec EgressTransportSpec) ([]byte, string, error) {
	iface := strings.TrimSpace(spec.Interface)
	proxyURL := strings.TrimSpace(spec.ProxyURL)
	if iface == "" && proxyURL == "" {
		return nil, "", fmt.Errorf("egress fetch requires interface or proxy URL")
	}
	if err := validateBoundFetchURL(raw); err != nil {
		return nil, "", err
	}
	req := buildRequest(raw, headers, opts)
	tr, err := httpclient.NewTransport(httpclient.TransportConfig{
		Interface:  iface,
		DNSServers: spec.DNSServers,
		ProxyURL:   proxyURL,
		Proxy:      httpclient.ProxyDirect,
	})
	if err != nil {
		return nil, "", fmt.Errorf("egress subscription transport: %w", err)
	}
	defer tr.CloseIdleConnections()

	client := &http.Client{
		Transport:     tr,
		Timeout:       req.Timeout,
		CheckRedirect: httpclient.RedirectPolicy(httpclient.MaxRedirectHops, validateBoundFetchURL),
	}
	httpReq, err := http.NewRequestWithContext(ctx, req.Method, req.URL, nil)
	if err != nil {
		return nil, "", err
	}
	httpReq.Header = req.Headers.Clone()
	if req.UserAgent != "" {
		httpReq.Header.Set("User-Agent", req.UserAgent)
	}
	resp, err := client.Do(httpReq)
	if err != nil {
		var urlError *url.Error
		if errors.As(err, &urlError) {
			err = urlError.Err
		}
		return nil, "", fmt.Errorf("egress subscription download failed: %w", err)
	}
	defer resp.Body.Close()

	allowed := make(map[int]struct{}, len(req.AllowedStatus))
	for _, code := range req.AllowedStatus {
		allowed[code] = struct{}{}
	}
	if _, ok := allowed[resp.StatusCode]; !ok {
		return nil, "", fmt.Errorf("fetch: HTTP %d", resp.StatusCode)
	}
	body, err := io.ReadAll(io.LimitReader(resp.Body, req.MaxBodyBytes+1))
	if err != nil {
		return nil, "", fmt.Errorf("egress subscription body read failed: %w", err)
	}
	if int64(len(body)) > req.MaxBodyBytes {
		return nil, "", fmt.Errorf("fetch: body exceeds %d bytes", req.MaxBodyBytes)
	}
	return body, resp.Header.Get("Content-Type"), nil
}

func (s *Service) fetchViaEgress(ctx context.Context, sub *Subscription, fetchURL string) ([]byte, string, error) {
	if s.egressTransport == nil {
		return nil, "", fmt.Errorf("загрузка URL подписки через выбранный выход недоступна: транспортный резолвер не настроен")
	}
	spec, err := s.egressTransport.ResolveFetchTransport(ctx, sub.BindInterface, sub.Detour)
	if err != nil {
		return nil, "", err
	}
	return FetchWithEgress(ctx, fetchURL, sub.Headers, s.fetchOpts, spec)
}
