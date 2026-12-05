package fircpkg

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"strings"
	"time"
)

// clientTimeout — потолок одного запроса читателя: зависший демон не должен
// держать страницу панели.
const clientTimeout = 5 * time.Second

// Client читает публичное API демона firc через его unix-сокет. Только
// чтение: всё остальное идёт через прозрачный прокси /api/firc/v1/.
type Client struct {
	http *http.Client
}

func NewClient(socket string) *Client {
	return &Client{http: &http.Client{
		Timeout: clientTimeout,
		Transport: &http.Transport{
			DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
				var d net.Dialer
				return d.DialContext(ctx, "unix", socket)
			},
			MaxIdleConns:    4,
			IdleConnTimeout: 30 * time.Second,
		},
	}}
}

// Tunnel — туннель firc в той мере, в какой он нужен панели.
type Tunnel struct {
	ID          string `json:"id"`
	Device      string `json:"device"`
	Description string `json:"description"`
	Enable      bool   `json:"enable"`
}

// TunnelState — состояние туннеля по данным демона.
type TunnelState struct {
	ID     string `json:"id"`
	Device string `json:"device"`
	Status string `json:"status"`
}

// GroupBrief — группа маршрутизации firc. Interface — порядок выходов из
// конфигурации; демон отдаёт его строкой или массивом.
type GroupBrief struct {
	ID         string     `json:"id"`
	Name       string     `json:"name"`
	Mark       uint32     `json:"mark"`
	Enable     bool       `json:"enable"`
	Live       bool       `json:"live"`
	LiveReason string     `json:"liveReason"`
	Active     string     `json:"active"`
	Interface  stringList `json:"interface"`
}

// stringList — строка или массив строк.
type stringList []string

func (l *stringList) UnmarshalJSON(data []byte) error {
	var one string
	if err := json.Unmarshal(data, &one); err == nil {
		if one == "" {
			*l = nil
		} else {
			*l = stringList{one}
		}
		return nil
	}
	var many []string
	if err := json.Unmarshal(data, &many); err != nil {
		return err
	}
	*l = many
	return nil
}

// Tunnels — GET /api/v1/tunnels.
func (c *Client) Tunnels(ctx context.Context) ([]Tunnel, error) {
	var out struct {
		Tunnels []Tunnel `json:"tunnels"`
	}
	if err := c.get(ctx, "/api/v1/tunnels", &out); err != nil {
		return nil, err
	}
	return out.Tunnels, nil
}

// TunnelsState — GET /api/v1/tunnels/state.
func (c *Client) TunnelsState(ctx context.Context) ([]TunnelState, error) {
	var out struct {
		Tunnels []TunnelState `json:"tunnels"`
	}
	if err := c.get(ctx, "/api/v1/tunnels/state", &out); err != nil {
		return nil, err
	}
	return out.Tunnels, nil
}

// Groups — GET /api/v1/groups.
func (c *Client) Groups(ctx context.Context) ([]GroupBrief, error) {
	var out struct {
		Groups []GroupBrief `json:"groups"`
	}
	if err := c.get(ctx, "/api/v1/groups", &out); err != nil {
		return nil, err
	}
	return out.Groups, nil
}

func (c *Client) get(ctx context.Context, path string, out any) error {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, "http://unix"+path, nil)
	if err != nil {
		return err
	}
	req.Header.Set("Accept", "application/json")
	resp, err := c.http.Do(req)
	if err != nil {
		return fmt.Errorf("firc %s: %w", path, err)
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 8<<20))
	if err != nil {
		return fmt.Errorf("firc %s: %w", path, err)
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return fmt.Errorf("firc %s: HTTP %d: %s", path, resp.StatusCode, clip(strings.TrimSpace(string(raw)), 256))
	}
	if err := json.Unmarshal(raw, out); err != nil {
		return fmt.Errorf("firc %s: %w", path, err)
	}
	return nil
}
