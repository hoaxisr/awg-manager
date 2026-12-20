package fircpkg

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"regexp"
	"strconv"
	"strings"
	"time"
)

// clientTimeout — потолок одного запроса читателя: зависший демон не должен
// держать страницу панели.
const clientTimeout = 5 * time.Second

// Client ходит в публичное API демона firc через его unix-сокет. Чтение и
// три точечные записи (правило группы, синхронизация списков) — те же
// запросы, что шлёт интерфейс firc; всё остальное идёт через прозрачный
// прокси /api/firc/v1/.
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
	// Sources — откуда туннель берёт узлы. Ссылка узла и адрес подписки
	// несут учётные данные и намеренно не разбираются: чего нет в структуре,
	// то не утечёт дальше.
	Sources []TunnelSource `json:"sources"`
}

// TunnelSource — источник узлов туннеля без его адреса.
type TunnelSource struct {
	Kind string `json:"kind"` // link | subscription
}

// TunnelState — состояние туннеля по данным демона.
type TunnelState struct {
	ID       string `json:"id"`
	Device   string `json:"device"`
	Status   string `json:"status"`
	UplinkOk bool   `json:"uplinkOk"`
	// Groups — id групп, которые ходят через туннель.
	Groups        []string             `json:"groups"`
	Nodes         []TunnelNodeState    `json:"nodes"`
	Subscriptions []TunnelSubscription `json:"subscriptions"`
	RxBps         float64              `json:"rxBps"`
	TxBps         float64              `json:"txBps"`
}

// TunnelNodeState — узел туннеля и его роль сейчас.
type TunnelNodeState struct {
	Name  string `json:"name"`
	State string `json:"state"` // active | down | reserve | excluded | skipped
}

// TunnelSubscription — подписка туннеля по данным демона. Error — текст
// последней ошибки загрузки; в нём может быть адрес подписки целиком.
type TunnelSubscription struct {
	Name   string `json:"name"`
	Nodes  int    `json:"nodes"`
	LastOk int64  `json:"lastOk"` // unix-секунды, 0 — ни разу
	Error  string `json:"error"`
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

// GroupRule — правило группы.
type GroupRule struct {
	ID string `json:"id"`
	// Enable отсутствует у правила, включённого по умолчанию.
	Enable  *bool  `json:"enable"`
	Rule    string `json:"rule"`
	Type    string `json:"type"` // namespace | wildcard | regex | domain | subnet | subnet6
	Proto   string `json:"proto"`
	Ports   string `json:"ports"`
	Comment string `json:"comment"`
}

// GroupList — подписанный список правил группы. Его правила демон в группе
// не отдаёт, только их число.
type GroupList struct {
	ID         string `json:"id"`
	URL        string `json:"url"`
	RulesTotal int    `json:"rulesTotal"`
	LastUpdate int64  `json:"lastUpdate"`
	Sync       struct {
		State string `json:"state"` // idle | queued | fetching | error
	} `json:"sync"`
}

// GroupDetail — группа вместе с правилами (GET /groups?with_rules=true).
//
// Enable и Resolve.Tunnel — указатели: отсутствующее поле значит «включено»
// (firc-ui types.ts: GroupSchema.enable и DEFAULT_RESOLVE — оба true), а
// обычный bool прочитал бы его как «выключено».
type GroupDetail struct {
	Block      string     `json:"block,omitempty"`
	Cloudflare bool       `json:"cloudflare,omitempty"`
	ID         string     `json:"id"`
	Name       string     `json:"name"`
	Enable     *bool      `json:"enable"`
	Interface  stringList `json:"interface"`
	Devices    struct {
		Allow []string `json:"allow"`
		Deny  []string `json:"deny"`
	} `json:"devices"`
	Rules   []GroupRule `json:"rules"`
	Lists   []GroupList `json:"lists"`
	Resolve struct {
		Tunnel *bool `json:"tunnel"`
		// Server — от одного до четырёх серверов через запятую: адреса и
		// https://…/dns-query вперемешку.
		Server string `json:"server"`
	} `json:"resolve"`
}

// Enabled — включена ли группа; отсутствующее поле значит «да».
func (g *GroupDetail) Enabled() bool { return g.Enable == nil || *g.Enable }

// ResolvesViaTunnel — резолвятся ли имена группы через её туннель;
// отсутствующее поле значит «да».
func (g *GroupDetail) ResolvesViaTunnel() bool { return g.Resolve.Tunnel == nil || *g.Resolve.Tunnel }

// GroupsWithRules — GET /api/v1/groups?with_rules=true.
func (c *Client) GroupsWithRules(ctx context.Context) ([]GroupDetail, error) {
	var out struct {
		Groups []GroupDetail `json:"groups"`
	}
	if err := c.get(ctx, "/api/v1/groups?with_rules=true", &out); err != nil {
		return nil, err
	}
	return out.Groups, nil
}

// Event — запись журнала демона. Kind: dns — решение по DNS-запросу,
// bypass — соединение мимо правил, log — строка журнала. Текст строки
// журнала намеренно не разбирается: он произвольный и может цитировать адреса
// подписок.
type Event struct {
	Fake string `json:"fake,omitempty"`
	Seq  int64  `json:"seq"`
	At   int64  `json:"at"` // unix-секунды
	Kind string `json:"kind"`

	Client string `json:"client"`
	Name   string `json:"name"`
	Group  *struct {
		ID   string `json:"id"`
		Name string `json:"name"`
	} `json:"group"`

	// dns
	QType    string   `json:"qtype"`
	RCode    string   `json:"rcode"`
	Decision string   `json:"decision"`
	Resolver string   `json:"resolver"`
	Reals    []string `json:"reals"`

	// bypass
	Dst     string `json:"dst"`
	Port    int    `json:"port"`
	Proto   string `json:"proto"`
	How     string `json:"how"`
	Repeats int    `json:"repeats"`
}

// EventsPage — страница журнала. Next — курсор следующей страницы; Dropped —
// сколько записей кольцо затёрло до запроса; Boot меняется с перезапуском
// демона, и курсор прежнего запуска после этого недействителен.
type EventsPage struct {
	Events  []Event `json:"events"`
	Next    int64   `json:"next"`
	Dropped int64   `json:"dropped"`
	Boot    string  `json:"boot"`
}

// EventsPageSize — сколько записей демон отдаёт за один запрос; страница
// короче означает конец журнала.
const EventsPageSize = 1024

// Events — GET /api/v1/system/events?since=N. since=0 — с самой старой
// записи, которую демон ещё держит.
func (c *Client) Events(ctx context.Context, since int64) (EventsPage, error) {
	var out EventsPage
	err := c.get(ctx, "/api/v1/system/events?since="+strconv.FormatInt(since, 10), &out)
	return out, err
}

// maxResponseBytes — потолок одного ответа демона, который панель читает в
// память.
const maxResponseBytes = 8 << 20

// ErrResponseTooLarge — ответ демона длиннее maxResponseBytes.
var ErrResponseTooLarge = errors.New("response is larger than 8 MiB")

// StatusError — демон ответил не 2xx. Detail — текст ошибки демона
// ({"error":"…"}); заполняется только у методов переноса правил NDMS (там
// оператору нужна причина отказа). У остальных записей он пуст: текст
// демона может повторять запрос.
type StatusError struct {
	Path   string
	Code   int
	Detail string
}

func (e *StatusError) Error() string {
	if e.Detail == "" {
		return fmt.Sprintf("firc %s: HTTP %d", e.Path, e.Code)
	}
	return fmt.Sprintf("firc %s: HTTP %d: %s", e.Path, e.Code, e.Detail)
}

// errorDetail достаёт текст ошибки из поля error ответа демона; тело, не
// похожее на {"error":…}, в ошибку не попадает.
func errorDetail(raw []byte) string {
	var e struct {
		Error string `json:"error"`
	}
	if json.Unmarshal(raw, &e) == nil {
		return clip(e.Error, 256)
	}
	return ""
}

// idShape — идентификатор группы, правила или списка у демона (firc-ui
// types.ts: восемь шестнадцатеричных знаков). Проверяется до подстановки в путь.
var idShape = regexp.MustCompile(`^[0-9a-f]{8}$`)

// ErrBadID — идентификатор не того вида; запрос демону не ушёл.
var ErrBadID = errors.New("firc: malformed id")

// ValidID — годится ли строка как идентификатор в пути запроса.
func ValidID(id string) bool { return idShape.MatchString(id) }

// NewRule — тело POST /groups/{id}/rules, как его шлёт firc-ui
// (modules/logs/BypassTable.svelte). Идентификатор назначает демон.
type NewRule struct {
	Type    string `json:"type"`
	Rule    string `json:"rule"`
	Enable  bool   `json:"enable"`
	Proto   string `json:"proto,omitempty"`
	Ports   string `json:"ports,omitempty"`
	Comment string `json:"comment,omitempty"`
}

// AddGroupRule добавляет группе одно правило и сохраняет конфигурацию
// (save=true). Ответ демона не разбирается: итог читают заново.
func (c *Client) AddGroupRule(ctx context.Context, groupID string, rule NewRule) error {
	if !ValidID(groupID) {
		return ErrBadID
	}
	return c.send(ctx, http.MethodPost, "/api/v1/groups/"+groupID+"/rules?save=true", rule)
}

// DeleteGroupRule удаляет одно собственное правило группы и сохраняет
// конфигурацию (firc-ui modules/logs/UnopenedTab.svelte).
func (c *Client) DeleteGroupRule(ctx context.Context, groupID, ruleID string) error {
	if !ValidID(groupID) || !ValidID(ruleID) {
		return ErrBadID
	}
	return c.send(ctx, http.MethodDelete, "/api/v1/groups/"+groupID+"/rules/"+ruleID+"?save=true", nil)
}

// SyncGroup ставит списки группы в очередь на загрузку (firc-ui
// modules/groups/lists.svelte.ts, syncGroup). Загрузка идёт после ответа.
func (c *Client) SyncGroup(ctx context.Context, groupID string) error {
	if !ValidID(groupID) {
		return ErrBadID
	}
	return c.send(ctx, http.MethodPost, "/api/v1/groups/"+groupID+"/sync", struct{}{})
}

// Iface — выход, который знает демон (GET /api/v1/system/interfaces).
type Iface struct {
	ID       string `json:"id"`
	NDMSName string `json:"ndmsName"`
}

// Interfaces — GET /api/v1/system/interfaces.
func (c *Client) Interfaces(ctx context.Context) ([]Iface, error) {
	var out struct {
		Interfaces []Iface `json:"interfaces"`
	}
	if err := c.get(ctx, "/api/v1/system/interfaces", &out); err != nil {
		return nil, err
	}
	return out.Interfaces, nil
}

// NewList — подписанный список в теле создания группы.
type NewList struct {
	URL      string `json:"url"`
	Interval int    `json:"interval,omitempty"`
}

// NewGroup — тело POST /groups.
type NewGroup struct {
	Name      string    `json:"name"`
	Enable    bool      `json:"enable"`
	Interface []string  `json:"interface"`
	Rules     []NewRule `json:"rules"`
	Lists     []NewList `json:"lists"`
}

// CreateGroup создаёт группу и сохраняет конфигурацию (save=true). Возвращает
// id, который назначил демон.
func (c *Client) CreateGroup(ctx context.Context, g NewGroup) (string, error) {
	raw, err := c.sendRead(ctx, http.MethodPost, "/api/v1/groups?save=true", g, true)
	if err != nil {
		return "", err
	}
	var out struct {
		ID string `json:"id"`
	}
	if err := json.Unmarshal(raw, &out); err != nil || !ValidID(out.ID) {
		return "", fmt.Errorf("firc /api/v1/groups: no group id in response")
	}
	return out.ID, nil
}

// AddGroupRuleNoSave добавляет правило без сохранения конфигурации: для
// пакетной догрузки, после которой один раз зовётся SaveConfig.
func (c *Client) AddGroupRuleNoSave(ctx context.Context, groupID string, rule NewRule) error {
	if !ValidID(groupID) {
		return ErrBadID
	}
	_, err := c.sendRead(ctx, http.MethodPost, "/api/v1/groups/"+groupID+"/rules", rule, true)
	return err
}

// SaveConfig — POST /api/v1/system/config/save.
func (c *Client) SaveConfig(ctx context.Context) error {
	_, err := c.sendRead(ctx, http.MethodPost, "/api/v1/system/config/save", struct{}{}, true)
	return err
}

// DeleteGroup удаляет группу и сохраняет конфигурацию.
func (c *Client) DeleteGroup(ctx context.Context, groupID string) error {
	if !ValidID(groupID) {
		return ErrBadID
	}
	_, err := c.sendRead(ctx, http.MethodDelete, "/api/v1/groups/"+groupID+"?save=true", nil, true)
	return err
}

// send — запрос с телом JSON (nil — без тела); тело ответа отбрасывается.
func (c *Client) send(ctx context.Context, method, path string, body any) error {
	_, err := c.sendRead(ctx, method, path, body, false)
	return err
}

// sendRead — как send, но возвращает тело ответа 2xx; withDetail кладёт текст
// отказа демона в StatusError.Detail.
func (c *Client) sendRead(ctx context.Context, method, path string, body any, withDetail bool) ([]byte, error) {
	var payload io.Reader
	if body != nil {
		raw, err := json.Marshal(body)
		if err != nil {
			return nil, err
		}
		payload = bytes.NewReader(raw)
	}
	req, err := http.NewRequestWithContext(ctx, method, "http://unix"+path, payload)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Accept", "application/json")
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := c.http.Do(req)
	if err != nil {
		return nil, fmt.Errorf("firc %s: %w", path, err)
	}
	defer resp.Body.Close()
	// Читаем до лимита: это и возвращает соединение в пул, и даёт текст отказа.
	raw, _ := io.ReadAll(io.LimitReader(resp.Body, maxResponseBytes))
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		se := &StatusError{Path: path, Code: resp.StatusCode}
		if withDetail {
			se.Detail = errorDetail(raw)
		}
		return nil, se
	}
	return raw, nil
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
	raw, err := io.ReadAll(io.LimitReader(resp.Body, maxResponseBytes+1))
	if err != nil {
		return fmt.Errorf("firc %s: %w", path, err)
	}
	// Обрезанный ответ не разобрался бы как JSON и выглядел бы как сбой
	// демона, хотя демон здоров.
	if len(raw) > maxResponseBytes {
		return fmt.Errorf("firc %s: %w", path, ErrResponseTooLarge)
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return fmt.Errorf("firc %s: HTTP %d: %s", path, resp.StatusCode, clip(strings.TrimSpace(string(raw)), 256))
	}
	if err := json.Unmarshal(raw, out); err != nil {
		return fmt.Errorf("firc %s: %w", path, err)
	}
	return nil
}

func (c *Client) Pools(ctx context.Context) ([]string, error) {
	var out struct {
		Settings struct {
			V4 string `json:"app.addressPool.v4.pool"`
			V6 string `json:"app.addressPool.v6.pool"`
		} `json:"settings"`
	}
	if err := c.get(ctx, "/api/v1/system/settings", &out); err != nil {
		return nil, err
	}
	return []string{out.Settings.V4, out.Settings.V6}, nil
}
