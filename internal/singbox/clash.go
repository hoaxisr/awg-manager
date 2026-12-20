package singbox

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"slices"
	"strings"
	"sync"
	"time"
)

// ClashClient is a thin HTTP client for sing-box's Clash API.
//
// address меняется в рантайме (пользователь может сменить порт — issue #788),
// а читают его конкурентно DelayChecker, LogForwarder, прокси Clash и
// подписочные селекторы, поэтому доступ к полю только через Address/SetAddress.
type ClashClient struct {
	mu      sync.RWMutex
	address string // e.g. "127.0.0.1:9099" — построен через ClashAddr
	http    *http.Client
}

func NewClashClient(address string) *ClashClient {
	return &ClashClient{
		address: address,
		http:    &http.Client{Timeout: 5 * time.Second},
	}
}

// ClashProxy mirrors Clash API /proxies item shape.
type ClashProxy struct {
	Name    string         `json:"name"`
	Type    string         `json:"type"`
	Now     string         `json:"now,omitempty"`
	All     []string       `json:"all,omitempty"`
	UDP     bool           `json:"udp,omitempty"`
	History []DelayHistory `json:"history,omitempty"`
}

type DelayHistory struct {
	Time  string `json:"time"`
	Delay int    `json:"delay"`
}

// GetProxies returns the map of proxies keyed by name.
func (c *ClashClient) GetProxies() (map[string]ClashProxy, error) {
	u := fmt.Sprintf("http://%s/proxies", c.Address())
	resp, err := c.http.Get(u)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return nil, fmt.Errorf("proxies status: %d", resp.StatusCode)
	}
	var wrap struct {
		Proxies map[string]ClashProxy `json:"proxies"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&wrap); err != nil {
		return nil, err
	}
	return wrap.Proxies, nil
}

// ClashConnection is one open connection as the Clash API's /connections
// reports it. Chains runs from the outbound that carries the connection
// back to the one the rule chose (a group's member first, the group last).
type ClashConnection struct {
	ID       string `json:"id"`
	Metadata struct {
		Network         string     `json:"network"`
		Type            string     `json:"type"`
		SourceIP        string     `json:"sourceIP"`
		InboundIP       string     `json:"inboundIP,omitempty"`
		InboundPort     FlexString `json:"inboundPort,omitempty"`
		SourcePort      FlexString `json:"sourcePort"`
		DestinationIP   string     `json:"destinationIP"`
		DestinationPort FlexString `json:"destinationPort"`
		Host            string     `json:"host"`
	} `json:"metadata"`
	Upload      int64    `json:"upload"`
	Download    int64    `json:"download"`
	Start       string   `json:"start"`
	Chains      []string `json:"chains"`
	Rule        string   `json:"rule"`
	RulePayload string   `json:"rulePayload"`
}

// FlexString takes a JSON string or number: the Clash API writes ports as
// strings, and an implementation that writes numbers must not break the
// read.
type FlexString string

func (f *FlexString) UnmarshalJSON(b []byte) error {
	var s string
	if err := json.Unmarshal(b, &s); err == nil {
		*f = FlexString(s)
		return nil
	}
	var n json.Number
	if err := json.Unmarshal(b, &n); err != nil {
		return err
	}
	*f = FlexString(n.String())
	return nil
}

// GetConnections reads the open connections once (GET /connections).
func (c *ClashClient) GetConnections() ([]ClashConnection, error) {
	return c.readConnections(context.Background(), c.Address(), 0)
}

var ErrClashLimit = errors.New("Clash response exceeds monitor budget")

func (c *ClashClient) GetConnectionsContext(ctx context.Context) ([]ClashConnection, error) {
	// Pin the address for the whole operation: the version probe must go to
	// the same endpoint that served /connections even if SetAddress races.
	addr := c.Address()
	conns, err := c.readConnections(ctx, addr, 2<<20)
	if err != nil {
		return nil, err
	}
	if len(conns) > 8192 {
		return conns, nil
	}
	needsNormalize := false
	for i := range conns {
		if len(conns[i].Chains) > 1 {
			needsNormalize = true
			break
		}
	}
	if !needsNormalize {
		return conns, nil
	}
	if !c.isAWGMCoreVersionAt(ctx, addr) {
		return conns, nil
	}
	for i := range conns {
		slices.Reverse(conns[i].Chains)
	}
	return conns, nil
}

// readConnections reads /connections from addr. Its response body is closed
// before it returns, so callers can safely issue the /version probe afterwards.
func (c *ClashClient) readConnections(ctx context.Context, addr string, limit int64) ([]ClashConnection, error) {
	u := fmt.Sprintf("http://%s/connections", addr)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return nil, err
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return nil, fmt.Errorf("connections status: %d", resp.StatusCode)
	}
	var wrap struct {
		Connections []ClashConnection `json:"connections"`
	}
	if limit > 0 {
		if resp.ContentLength > limit {
			return nil, ErrClashLimit
		}
		data, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
		if err != nil {
			return nil, err
		}
		if int64(len(data)) > limit {
			return nil, ErrClashLimit
		}
		if err = json.Unmarshal(data, &wrap); err != nil {
			return nil, err
		}
	} else if err := json.NewDecoder(resp.Body).Decode(&wrap); err != nil {
		return nil, err
	}
	return wrap.Connections, nil
}

const (
	connectionVersionTimeout = 250 * time.Millisecond
	connectionVersionLimit   = 4 << 10
)

// isAWGMCoreVersionAt asks addr for /version once and reports whether the
// running engine is awgm-core. Any failure, oversized/malformed response or
// unknown engine is treated as "not awgm-core" so callers keep the existing
// chain order.
func (c *ClashClient) isAWGMCoreVersionAt(ctx context.Context, addr string) bool {
	vctx, cancel := context.WithTimeout(ctx, connectionVersionTimeout)
	defer cancel()
	req, err := http.NewRequestWithContext(vctx, http.MethodGet, fmt.Sprintf("http://%s/version", addr), nil)
	if err != nil {
		return false
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return false
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return false
	}
	if resp.ContentLength > connectionVersionLimit {
		return false
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, connectionVersionLimit+1))
	if err != nil || len(data) > connectionVersionLimit {
		return false
	}
	var body struct {
		Version string `json:"version"`
	}
	if err := json.Unmarshal(data, &body); err != nil {
		return false
	}
	return hasAWGMCoreVersionPrefix(body.Version)
}

func hasAWGMCoreVersionPrefix(version string) bool {
	version = strings.TrimSpace(version)
	const prefix = "awgm-core"
	return version == prefix || strings.HasPrefix(version, prefix+" ")
}

// HasOutbound reports whether an outbound with the given tag is
// currently present in the running sing-box (queried via Clash
// /proxies). Used by the operator to decide tunnel.Running in
// NDMS-proxy-disabled mode, where the kernel-iface probe is not
// applicable.
//
// Returns false on any transport error or non-2xx — semantically
// equivalent to "not operational right now", which matches the UI's
// expectation when Clash is down or sing-box is restarting.
func (c *ClashClient) HasOutbound(tag string) bool {
	if tag == "" {
		return false
	}
	proxies, err := c.GetProxies()
	if err != nil {
		return false
	}
	_, ok := proxies[tag]
	return ok
}

// TestDelay triggers a latency test for a proxy via Clash API.
// ctx обрывает САМ запрос: без него отмена клиента гасила только ожидание
// между попытками, а проба висела до таймаута (F39).
func (c *ClashClient) TestDelay(ctx context.Context, name, testURL string, timeout time.Duration) (int, error) {
	q := url.Values{}
	q.Set("url", testURL)
	q.Set("timeout", fmt.Sprintf("%d", timeout.Milliseconds()))
	u := fmt.Sprintf("http://%s/proxies/%s/delay?%s", c.Address(), url.PathEscape(name), q.Encode())
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u, nil)
	if err != nil {
		return 0, err
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return 0, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return 0, fmt.Errorf("delay status: %d", resp.StatusCode)
	}
	var r struct {
		Delay int `json:"delay"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&r); err != nil {
		return 0, err
	}
	return r.Delay, nil
}

// IsHealthy checks Clash API availability (fast health probe).
func (c *ClashClient) IsHealthy() bool {
	// Ходим общим c.http, как остальной клиент: своя копия http.Client на
	// каждый вызов транспорт НЕ заводила (Transport == nil ⇒ общий
	// DefaultTransport), так что правка чисто про единообразие — выгоды в
	// соединениях у неё нет (F40).
	// Секундная граница пробы сохранена контекстом — у c.http таймаут 5 с,
	// а это быстрая проба живости.
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, fmt.Sprintf("http://%s/version", c.Address()), nil)
	if err != nil {
		return false
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return false
	}
	resp.Body.Close()
	return resp.StatusCode == 200
}

// Version спрашивает версию у запущенного sing-box через /version
// ({"version":"sing-box 1.14.0-awgm.16",…}); префикс "sing-box " срезается.
// Дешёвая замена субпроцессу `sing-box version`, пока процесс жив.
func (c *ClashClient) Version(ctx context.Context) (string, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, fmt.Sprintf("http://%s/version", c.Address()), nil)
	if err != nil {
		return "", err
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return "", fmt.Errorf("version status: %d", resp.StatusCode)
	}
	var body struct {
		Version string `json:"version"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&body); err != nil {
		return "", err
	}
	v := strings.TrimSpace(strings.TrimPrefix(body.Version, "sing-box "))
	if v == "" {
		return "", fmt.Errorf("version: empty")
	}
	return v, nil
}

// Address returns the Clash API address for WebSocket proxying.
func (c *ClashClient) Address() string {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return c.address
}

// SetAddress repoints the client at a new Clash API endpoint. Called when the
// user changes the port (issue #788); in-flight requests keep the old address.
func (c *ClashClient) SetAddress(addr string) {
	c.mu.Lock()
	c.address = addr
	c.mu.Unlock()
}

// SetSelector tells a running sing-box via the Clash API to switch the
// active member of a selector outbound. Live switch: existing
// connections pinned to previous members stay alive; new connections
// go through memberTag.
func (c *ClashClient) SetSelector(selectorTag, memberTag string) error {
	body, err := json.Marshal(map[string]string{"name": memberTag})
	if err != nil {
		return err
	}
	u := fmt.Sprintf("http://%s/proxies/%s", c.Address(), url.PathEscape(selectorTag))
	req, err := http.NewRequest(http.MethodPut, u, bytes.NewReader(body))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := c.http.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return fmt.Errorf("clash SetSelector %s->%s: HTTP %d", selectorTag, memberTag, resp.StatusCode)
	}
	return nil
}

// SelectorActive returns the currently-active member (`now`) of a
// named selector outbound. Queries Clash GET /proxies/<tag>. Returns
// ("", nil) when the selector is reported absent by the daemon so
// callers can treat "no selector yet" as distinct from a transport
// error.
func (c *ClashClient) SelectorActive(selectorTag string) (string, error) {
	u := fmt.Sprintf("http://%s/proxies/%s", c.Address(), url.PathEscape(selectorTag))
	resp, err := c.http.Get(u)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode == http.StatusNotFound {
		return "", nil
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return "", fmt.Errorf("clash SelectorActive %s: HTTP %d", selectorTag, resp.StatusCode)
	}
	var body struct {
		Now string `json:"now"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&body); err != nil {
		return "", fmt.Errorf("decode clash response: %w", err)
	}
	return body.Now, nil
}
