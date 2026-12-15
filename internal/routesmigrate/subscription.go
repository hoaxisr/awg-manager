package routesmigrate

import (
	"bufio"
	"bytes"
	"context"
	"fmt"
	"io"
	"net"
	"net/http"
	"strings"
	"time"
)

const (
	maxSubscriptionBody = 1 << 20 // 1 МиБ: для определения формата хватает начала
	subscriptionTimeout = 15 * time.Second
)

var subscriptionClient = &http.Client{Timeout: subscriptionTimeout}

// httpFetch скачивает подписку; тело обрезается до maxSubscriptionBody.
func httpFetch(ctx context.Context, url string) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return nil, err
	}
	resp, err := subscriptionClient.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("HTTP %d", resp.StatusCode)
	}
	return io.ReadAll(io.LimitReader(resp.Body, maxSubscriptionBody))
}

// SubscriptionFormat определяет формат, из которого firc ничего не возьмёт:
// "hosts" (`0.0.0.0 a.com`) или "adblock" (`||a.com^`). Обычный список
// (домен или подсеть на строку) — "". Решает первая значащая строка.
func SubscriptionFormat(body []byte) string {
	sc := bufio.NewScanner(bytes.NewReader(body))
	sc.Buffer(make([]byte, 0, 64*1024), maxSubscriptionBody)
	for sc.Scan() {
		line := strings.TrimSpace(sc.Text())
		switch {
		case line == "" || strings.HasPrefix(line, "#") || strings.HasPrefix(line, "!"):
			continue
		case strings.HasPrefix(line, "||") || strings.HasPrefix(line, "[Adblock"):
			return "adblock"
		}
		if f := strings.Fields(line); len(f) >= 2 && net.ParseIP(f[0]) != nil {
			return "hosts"
		}
		return ""
	}
	return ""
}

// subscriptionLosses качает подписки и возвращает строки отчёта: недоступные
// и в чужом формате. На перенос не влияет — список группы останется ссылкой.
func (r *Runner) subscriptionLosses(ctx context.Context, urls []string) []string {
	var out []string
	for _, u := range urls {
		body, err := r.fetch(ctx, u)
		if err != nil {
			out = append(out, fmt.Sprintf("подписка %s не проверена: %v", u, err))
			continue
		}
		if f := SubscriptionFormat(body); f != "" {
			out = append(out, fmt.Sprintf("подписка %s в формате %s: firc не возьмёт из неё записей", u, f))
		}
	}
	return out
}
