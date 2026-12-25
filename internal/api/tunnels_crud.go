package api

import (
	"archive/zip"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"mime"
	"net/http"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/signature"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/osdetect"
	"github.com/hoaxisr/awg-manager/internal/traffic"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/config"
	"github.com/hoaxisr/awg-manager/internal/tunnel/netutil"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

// List returns all tunnels.
//
//	@Summary		List tunnels
//	@Tags			tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	TunnelListResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/list [get]
func (h *TunnelsHandler) List(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}

	items, err := h.listItems(r.Context())
	if err != nil {
		response.Error(w, err.Error(), "LIST_FAILED")
		return
	}

	response.Success(w, items)
}

// GetAll returns the composite tunnels snapshot ({tunnels, external,
// system}) the frontend polls instead of listening to a legacy
// snapshot SSE event.
// GET /api/tunnels/all
//
//	@Summary		Composite tunnels snapshot
//	@Tags			tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	TunnelsAllResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/all [get]
func (h *TunnelsHandler) GetAll(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	h.writeAll(w, r)
}

// parseTrafficPeriod maps the period query value to a duration.
func parseTrafficPeriod(raw string) (time.Duration, bool) {
	switch raw {
	case "5m":
		return 5 * time.Minute, true
	case "10m":
		return 10 * time.Minute, true
	case "30m":
		return 30 * time.Minute, true
	case "1h":
		return time.Hour, true
	case "3h":
		return 3 * time.Hour, true
	case "6h":
		return 6 * time.Hour, true
	case "12h":
		return 12 * time.Hour, true
	case "24h":
		return 24 * time.Hour, true
	default:
		return 0, false
	}
}

// Traffic returns rate history + aggregates for a single tunnel.
// GET /api/tunnels/traffic?id=<tunnelID>&period=5m|10m|30m|1h|3h|6h|12h|24h
//
// Only a fixed set of short/long-range presets is accepted — anything
// else returns 400. 1h is what the card chart fetches on mount to
// backfill before SSE takes over; the detail modal can request any of
// the supported presets.
//
// data.stats.volumeRx and data.stats.volumeTx are byte estimates for the
// selected window from raw in-memory samples (zero if fewer than two samples).
//
//	@Summary		Tunnel traffic history
//	@Tags			tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		query	string	true	"Tunnel id"
//	@Param			period	query	string	true	"5m, 10m, 30m, 1h, 3h, 6h, 12h, or 24h"
//	@Success		200	{object}	TunnelTrafficResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/traffic [get]
func (h *TunnelsHandler) Traffic(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}

	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	// Read-only handler reading an in-memory map: tolerate non-AWG ids
	// (singbox subscription tags include emoji/spaces). Sanity-check still
	// rejects binary garbage and oversized ids. Unknown id → 200 + empty.
	if len(id) > 256 || !utf8.ValidString(id) || strings.ContainsFunc(id, func(r rune) bool { return r < 0x20 }) {
		response.Error(w, "invalid tunnel ID", "INVALID_ID")
		return
	}

	since, ok := parseTrafficPeriod(r.URL.Query().Get("period"))
	if !ok {
		response.Error(w, "period must be one of: 5m, 10m, 30m, 1h, 3h, 6h, 12h, 24h", "INVALID_PERIOD")
		return
	}

	const maxPoints = 360

	resp := map[string]any{
		"points": []traffic.Point{},
		"stats":  traffic.Stats{},
	}
	if h.traffic != nil {
		pts := h.traffic.Get(id, since, maxPoints)
		if pts == nil {
			pts = []traffic.Point{}
		}
		resp["points"] = pts
		resp["stats"] = h.traffic.Stats(id, since)
	}
	response.Success(w, resp)
}

// Get returns a single tunnel by ID.
//
//	@Summary		Get tunnel
//	@Tags			tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	query	string	true	"Tunnel id"
//	@Success		200	{object}	TunnelDetailResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/get [get]
func (h *TunnelsHandler) Get(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}

	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	if !isValidTunnelID(id) {
		response.Error(w, "invalid tunnel ID", "INVALID_ID")
		return
	}

	resp, err := BuildTunnelResponse(r, h.svc, h.store, id, h.quiescentFor(id))
	if err != nil {
		response.Error(w, err.Error(), "NOT_FOUND")
		return
	}
	if h.warpAutopilot != nil {
		backend, _ := resp["backend"].(string)
		if wa := lookupManagedWarpAutopilot(h.warpAutopilot(), backend, id); wa != nil {
			resp["warpAutopilot"] = wa
		}
	}
	response.Success(w, resp)
}

// awg3ErrorCode отделяет отказы по сигнатуре от прочих отказов гейта
// config.ValidateObfuscation: карточка показывает их на полях I1-I5.
func awg3ErrorCode(err error) string {
	switch {
	case errors.Is(err, signature.ErrPacketsTooLarge):
		return "SIGNATURE_TOO_LARGE"
	case errors.Is(err, signature.ErrInvalidPacketTag):
		return "SIGNATURE_INVALID_TAG"
	default:
		return "INVALID_AWG3"
	}
}

// Update updates an existing tunnel.
//
//	@Summary		Update tunnel
//	@Description	Поле startError в ответе: правка сохранена, но перезапуск туннеля ради неё не удался — причина.
//	@Tags			tunnels
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	query	string	true	"Tunnel id"
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		403	{object}	APIErrorEnvelope
//	@Failure		409	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/update [post]
func (h *TunnelsHandler) Update(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	if !isValidTunnelID(id) {
		response.Error(w, "invalid tunnel ID", "INVALID_ID")
		return
	}
	req, ok := parseJSON[storage.AWGTunnel](w, r, http.MethodPost)
	if !ok {
		return
	}

	edited, err := h.EditTunnel(r.Context(), id, req)
	if err != nil {
		var editErr *TunnelEditError
		if errors.As(err, &editErr) {
			response.ErrorWithStatus(w, editErr.Status, editErr.Message, editErr.Code)
			return
		}
		response.Error(w, err.Error(), "UPDATE_FAILED")
		return
	}
	resp, err := BuildTunnelResponse(r, h.svc, h.store, id, h.quiescentFor(id))
	if err != nil {
		response.Error(w, err.Error(), "UPDATE_FAILED")
		return
	}
	if len(edited.Warnings) > 0 {
		resp["warnings"] = edited.Warnings
	}
	if edited.NeedsRestart {
		resp["needsRestart"] = true
	}
	if edited.StartError != "" {
		resp["startError"] = edited.StartError
	}
	response.Success(w, resp)
}

// TunnelEditError — отказ правки туннеля: HTTP-статус и код API, с
// которыми его отвечает REST. MCP берёт из него текст.
type TunnelEditError struct {
	Status  int
	Code    string
	Message string
}

func (e *TunnelEditError) Error() string { return e.Message }

// editRefused — отказ со статусом 400, как response.Error.
func editRefused(message, code string) error {
	return &TunnelEditError{Status: http.StatusBadRequest, Code: code, Message: message}
}

func chainParentNotFound(parentID string) error {
	return editRefused("туннель "+parentID+" не найден", "TUNNEL_CHAIN_PARENT_NOT_FOUND")
}

// validateTunnelChain проверяет «подключение через туннель» (F806); isp — в
// том виде, в каком ляжет в запись. На OS4 маршрутами до endpoint
// kernel-туннеля оператор не управляет — выбор молча ничего бы не сделал;
// NativeWG ведёт прошивка, его этот отказ не касается. Цикл A→B→A не поднимет
// ни одного из двух: endpoint каждого уходит в туннель другого. Звено nativewg
// хранит родителя NDMS-именем (`connect via`), а не `tunnel:<id>`, — его
// сопоставляем с туннелями стора. Предел шагов отсекает цикл, записанный до
// этой проверки и не проходящий через id.
func validateTunnelChain(store *storage.AWGTunnelStore, id, isp string) error {
	if isp == "" || isp == tunnel.ISPInterfaceAuto {
		return nil
	}
	if tunnel.IsTunnelRoute(isp) && !osdetect.Is5() {
		return editRefused("подключение через туннель на KeeneticOS 4.x не поддерживается", "TUNNEL_CHAIN_UNSUPPORTED")
	}
	list, err := store.List()
	if err != nil {
		return editRefused(err.Error(), "UPDATE_FAILED")
	}
	byID := make(map[string]*storage.AWGTunnel, len(list))
	byNDMS := make(map[string]string, len(list))
	for i := range list {
		t := &list[i]
		byID[t.ID] = t
		byNDMS[tunnelNDMSName(t)] = t.ID
	}
	cur := isp
	for hops := 0; hops <= 16; hops++ {
		parentID, ok := byNDMS[cur]
		if tunnel.IsTunnelRoute(cur) {
			parentID, ok = tunnel.TunnelRouteID(cur), true
		}
		if !ok {
			return nil
		}
		if parentID == id {
			return editRefused("цепочка туннелей замыкается на себя", "TUNNEL_CHAIN_CYCLE")
		}
		parent := byID[parentID]
		if parent == nil {
			return chainParentNotFound(parentID)
		}
		cur = parent.ISPInterface
	}
	return editRefused("цепочка туннелей замыкается на себя", "TUNNEL_CHAIN_CYCLE")
}

// bringUpLimit — предел подъёма туннеля, отвязанного от запроса: ожидание
// замка, остановка и запуск. Зависший роутер не должен держать замок вечно.
const bringUpLimit = 2 * time.Minute

// BringUpContext — контекст подъёма туннеля, который остановили мы сами.
// Отмену запроса он не слушает: оркестратор на отменённом контексте бросает
// очередь между действиями (#426), и закрытая вкладка оставила бы туннель
// остановленным (F520).
func BringUpContext(ctx context.Context) (context.Context, context.CancelFunc) {
	return context.WithTimeout(context.WithoutCancel(ctx), bringUpLimit)
}

// EditedTunnel — итог EditTunnel. Warnings — конфликты адресов после правки и
// то, что применится не сразу. NeedsRestart — правка убрала параметр
// из .conf работающего kernel-туннеля: ядро держит прежнее значение до
// перезапуска (#1210). StartError — правка сохранена, но перезапуск ради неё
// не удался: причина (F1082).
type EditedTunnel struct {
	Warnings     []string
	NeedsRestart bool
	StartError   string
}

// EditTunnel применяет правку req к туннелю id — всё, что делает POST
// /tunnels/update, кроме разбора запроса и сборки ответа: проверки, правку
// работающего интерфейса, запись, ping-check, перезапуск при смене
// WAN-подключения и публикацию списка. req — частичная правка в форме
// storage.AWGTunnel (см. applyTunnelUpdate). Вынесено из обработчика,
// чтобы MCP правил туннель тем же путём, что и веб-интерфейс.
func (h *TunnelsHandler) EditTunnel(ctx context.Context, id string, req storage.AWGTunnel) (EditedTunnel, error) {
	return h.EditTunnelWith(ctx, id, func(storage.AWGTunnel) (storage.AWGTunnel, error) { return req, nil })
}

// EditTunnelWith — EditTunnel, правку для которого строит build по записи,
// которую читает сама правка. Блок интерфейса и пира applyTunnelUpdate
// берёт целиком, и вызывающему, меняющему одно поле, нужен весь блок:
// собранный из записи, прочитанной раньше, он перезаписал бы правку из
// веб-интерфейса, легшую между тем чтением и этим. Отказ build возвращается
// как есть, до всякого побочного действия.
func (h *TunnelsHandler) EditTunnelWith(ctx context.Context, id string, build func(existing storage.AWGTunnel) (storage.AWGTunnel, error)) (EditedTunnel, error) {
	// Get existing tunnel
	existing, err := h.store.Get(id)
	if err != nil {
		return EditedTunnel{}, editRefused("tunnel not found", "NOT_FOUND")
	}

	// Защита (#818) отвергает правку до всякого побочного действия: и до
	// ветки зеркальной записи, которая пишет сама, и до svc.Update.
	if existing.Locked {
		return EditedTunnel{}, &TunnelEditError{Status: http.StatusForbidden, Code: "TUNNEL_LOCKED", Message: tunnelLockedMessage}
	}

	req, err := build(*existing)
	if err != nil {
		return EditedTunnel{}, err
	}

	// Detect changes before applying the patch.
	oldPingCheckEnabled := existing.PingCheck != nil && existing.PingCheck.Enabled
	oldISPInterface := existing.ISPInterface
	sentISPInterface := req.ISPInterface

	// NativeWG: convert ISPInterface to NDMS name for "connect via".
	// Frontend sends kernel names (from WAN model), but NDMS needs NDMS IDs.
	// Конверсия идёт ДО применения правки: она ходит в стор и в WAN-модель, а
	// внутри мутатора стора это запрещено контрактом (dir-lock нерекурсивен).
	// "auto" — сентинел очистки, конвертировать в нём нечего.
	if existing.Backend == "nativewg" && req.ISPInterface != "" && req.ISPInterface != tunnel.ISPInterfaceAuto {
		if tunnel.IsTunnelRoute(req.ISPInterface) {
			// Tunnel chaining: resolve parent tunnel's NDMS interface name.
			parentID := tunnel.TunnelRouteID(req.ISPInterface)
			parent, err := h.store.Get(parentID)
			switch {
			case err == nil:
				req.ISPInterface = tunnelNDMSName(parent)
			case req.ISPInterface == existing.ISPInterface:
				// В записи уже лежит tunnel:<id> без родителя (старая ошибка):
				// привязку не меняют, правка другого поля не должна застрять.
			case errors.Is(err, storage.ErrNotFound):
				return EditedTunnel{}, chainParentNotFound(parentID)
			default:
				return EditedTunnel{}, editRefused(err.Error(), "UPDATE_FAILED")
			}
		} else if ndmsID := h.svc.WANModel().IDFor(req.ISPInterface); ndmsID != "" {
			req.ISPInterface = ndmsID
		}
	}

	// Неизменную привязку не проверяем: сохранённый раньше круг не должен
	// мешать правке других полей. У NativeWG сравниваются оба вида — присланный
	// и переведённый в имя NDMS.
	if sentISPInterface != existing.ISPInterface && req.ISPInterface != existing.ISPInterface {
		if err := validateTunnelChain(h.store, id, req.ISPInterface); err != nil {
			return EditedTunnel{}, err
		}
	}

	// Правка ложится на копию снимка — по ней идут валидации и diff для RCI.
	// На СВЕЖУЮ запись та же функция ляжет внутри транзакции стора ниже.
	merged := *existing
	applyTunnelUpdate(&merged, &req)
	newPingCheckEnabled := merged.PingCheck != nil && merged.PingCheck.Enabled

	if err := config.ValidateKeepalive(merged.Peer.PersistentKeepalive); err != nil {
		return EditedTunnel{}, editRefused(err.Error(), "INVALID_KEEPALIVE")
	}
	// Запрет нулевой нижней границы — только на ПРИСЛАННОМ значении: на слитой
	// записи он запер бы туннель, сохранённый с "0-80" до запрета. Признак
	// «блок пира прислали» — тот же, по которому его применяет mergedPeer.
	if req.Peer.PublicKey != "" {
		if err := config.ValidateKeepaliveSubmitted(req.Peer.PersistentKeepalive); err != nil {
			return EditedTunnel{}, editRefused(err.Error(), "INVALID_KEEPALIVE")
		}
	}
	if err := config.ValidateObfuscation(&merged.Interface.AWGObfuscation); err != nil {
		return EditedTunnel{}, editRefused(err.Error(), awg3ErrorCode(err))
	}
	if err := obfuscator.Validate(merged.Obfuscator); err != nil {
		return EditedTunnel{}, editRefused(err.Error(), "INVALID_OBFUSCATOR")
	}
	// UI этого не шлёт (endpoint disabled, вкладка «Обфускация» скрыта), а
	// MCP/curl — может: чужой endpoint увёл бы WG мимо релея, а AWG-параметры
	// легли бы ASC-обфускацией поверх обфускации релея.
	if existing.Obfuscator != nil {
		if merged.Peer.Endpoint != existing.Peer.Endpoint {
			return EditedTunnel{}, editRefused("endpoint обфусцированного туннеля не правится", "INVALID_OBFUSCATOR")
		}
		// Сравнение с записью, а не абсолютное состояние: импорт Phobos не
		// проверяет AWG-параметры .conf, и такой туннель иначе стал бы вечно
		// нередактируемым.
		if config.IsAWGObfuscated(&merged.Interface) &&
			merged.Interface.AWGObfuscation != existing.Interface.AWGObfuscation {
			return EditedTunnel{}, editRefused("параметры AWG несовместимы с обфускатором", "INVALID_OBFUSCATOR")
		}
	}

	// Validate endpoint resolves (only if changed)
	if merged.Peer.Endpoint != existing.Peer.Endpoint {
		if _, _, err := netutil.ResolveEndpoint(merged.Peer.Endpoint); err != nil {
			return EditedTunnel{}, editRefused("endpoint не резолвится: "+err.Error(), "INVALID_ENDPOINT")
		}
	}

	// «Работал» — до правки: у пира, поставленного ею заново, рукопожатия ещё
	// нет, и после svc.Update туннель выглядит поднимающимся.
	stateBefore := h.svc.GetState(ctx, id)
	wasRunning := stateBefore.State == tunnel.StateRunning

	// Service handles runtime RCI based on the diff between existing
	// (pre-patch snapshot) and merged (post-patch state). Storage save
	// happens AFTER service runs. Fail-closed: if the service can't apply
	// the change to the running interface, we don't persist it either,
	// otherwise on-disk state would diverge from the live state.
	err = h.svc.Update(ctx, existing, &merged)
	deferred := errors.Is(err, tunnel.ErrApplyDeferred)
	if err != nil && !deferred {
		if errors.Is(err, tunnel.ErrOperationInProgress) {
			// Занятый per-tunnel замок — ретраибельный конфликт, а не отказ
			// правки: карточка цела, туннель просто занят своим действием
			// (WAN-up, рестарт по ping-check). Тот же контракт, что у
			// delete выше и у start/stop/restart в control.go.
			return EditedTunnel{}, &TunnelEditError{Status: http.StatusConflict, Code: "OPERATION_IN_PROGRESS", Message: err.Error()}
		}
		if errors.Is(err, tunnel.ErrPathSwitchNotRunning) {
			// Карточка цела, повтор после подключения пройдёт (F658).
			return EditedTunnel{}, &TunnelEditError{Status: http.StatusConflict, Code: "PATH_SWITCH_NOT_RUNNING", Message: err.Error()}
		}
		h.log.Warn("update", merged.Name, "Service update failed: "+err.Error())
		return EditedTunnel{}, editRefused(err.Error(), "UPDATE_FAILED")
	}

	// svc.Update выше — секунды RCI-обменов; за это время запись могли
	// переписать оркестратор, pingcheck. Транзакция читает её
	// заново под локом, и та же функция кладёт на неё ТОЛЬКО присланные
	// поля — всё остальное остаётся таким, каким его оставил сосед.
	var saved storage.AWGTunnel
	if err := h.store.Update(id, func(t *storage.AWGTunnel) error {
		applyTunnelUpdate(t, &req)
		// svc.Update, настраивая маршрут до нового endpoint'а, попутно
		// резолвит его адрес и кладёт в merged. Это РЕЗУЛЬТАТ сервиса, а не
		// поле запроса, поэтому applyTunnelUpdate его не переносит: без этой
		// строки свежерезолвленный IP не доехал бы до записи, и ближайшему
		// Delete пришлось бы резолвить заново (F55).
		if merged.ResolvedEndpointIP != "" && merged.ResolvedEndpointIP != existing.ResolvedEndpointIP {
			t.ResolvedEndpointIP = merged.ResolvedEndpointIP
		}
		saved = *t
		return nil
	}); err != nil {
		h.log.Warn("update", merged.Name, "Failed to update tunnel: "+err.Error())
		if errors.Is(err, storage.ErrNotFound) {
			// Туннель удалили, пока шёл RCI-обмен svc.Update.
			return EditedTunnel{}, editRefused("tunnel not found", "NOT_FOUND")
		}
		return EditedTunnel{}, editRefused(err.Error(), "UPDATE_FAILED")
	}

	// Правка в записи: остальное — перезапуск, DNS выходов — доводится, даже
	// если клиент ушёл.
	ctx, cancel := BringUpContext(ctx)
	defer cancel()

	// Sync orchestrator's in-memory cache with the new storage state
	// before we hit StopMonitoring / RestartEvent etc. — decide() reads
	// the cache, and a stale PingCheck flag here causes later events to
	// emit phantom ActionRemovePingCheck that warns NDMS.
	if h.orch != nil {
		h.orch.RefreshTunnelState(id)
	}

	// Остановленный, пока шла правка, работающим уже не считается: перезапуск
	// включил бы его обратно.
	wasRunning = wasRunning && saved.Enabled == existing.Enabled

	// Handle pingCheck changes
	if h.pingCheck != nil {
		if oldPingCheckEnabled != newPingCheckEnabled {
			// Toggle: start or stop monitoring
			if newPingCheckEnabled && wasRunning {
				h.pingCheck.StartMonitoring(id, merged.Name)
			} else if !newPingCheckEnabled {
				h.pingCheck.StopMonitoring(id)
			}
		}
		// Settings-only changes (method, interval, threshold) are picked up
		// automatically by the monitor loop on each tick via getCheckConfig().
	}

	// Handle primary connection / ISP interface route changes for running tunnels.
	// Routing is only applied during Start, so restart the tunnel to pick up changes.
	//
	// NativeWG — и поднимающийся, и сломанный: другой WAN выбирают как раз
	// туннелю, который через прежний не поднимается, а svc.Update одну привязку
	// роутеру не шлёт. Kernel маршрут уже перенёс (applyDiffKernel).
	// Выключенного в панели, но поднятого мимо неё, перезапуск включил бы.
	coming := existing.Backend == "nativewg" && saved.Enabled &&
		service.ShouldSyncRuntime(stateBefore)
	routeChanged := merged.ISPInterface != oldISPInterface
	restarted, startError := false, ""
	if routeChanged && (wasRunning || coming) {
		err := h.orch.HandleEvent(ctx, orchestrator.Event{
			Type: orchestrator.EventRestart, Tunnel: id,
		})
		if err != nil {
			h.log.Warn("update", merged.Name, "Restart for routing changes failed: "+err.Error())
			startError = err.Error()
		} else {
			restarted = true
			h.log.Info("update", merged.Name, "Tunnel restarted to apply routing changes")
		}
	}

	h.log.Info("update", merged.Name, "Tunnel updated")
	h.publishTunnelList(ctx)

	// Работающий kernel-туннель получил правку через `awg setconf`, а тот не
	// сбрасывает параметры, убранные из .conf. Перезапуск выше пересоздал
	// устройство — тогда расхождения нет.
	needsRestart := existing.Backend != "nativewg" && !restarted &&
		config.InterfaceKeysDropped(existing, &merged) &&
		h.svc.GetState(ctx, id).State == tunnel.StateRunning

	warnings := h.svc.CheckAddressConflicts(ctx, id)
	if deferred {
		warnings = append(warnings, "Изменения сохранены и применятся, когда появится связь: адрес сервера сейчас не узнать")
	}
	// D3: DNS туннеля — адрес серверов dns-<tag> у выходов AWG на его
	// интерфейсе; синхронизация перечитывает запись сама (R2). Карточка уже
	// сохранена, поэтому сбой — предупреждение.
	if h.awgDNSSync != nil && saved.Interface.DNS != existing.Interface.DNS {
		if err := h.awgDNSSync(ctx, id); err != nil {
			h.log.Warn("update", merged.Name, "DNS выходов AWG не обновлён: "+err.Error())
			warnings = append(warnings, "DNS выходов AWG на этом туннеле не обновлён: "+err.Error())
		}
	}

	return EditedTunnel{Warnings: warnings, NeedsRestart: needsRestart, StartError: startError}, nil
}

// tunnelLockedMessage — текст 403 у всех шести защищённых операций (#818).
// Один на всех, чтобы пользователь везде читал одну и ту же подсказку.
const tunnelLockedMessage = "туннель защищён от изменений — снимите защиту на карточке"

// SetLock включает и снимает защиту туннеля от изменений (#818).
//
//	@Summary		Set tunnel lock
//	@Description	Включает или снимает защиту туннеля от изменений: у защищённого туннеля Stop, ToggleEnabled,
//	@Description	ToggleDefaultRoute, Update, Delete и Replace отвечают 403.
//	@Tags			tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id		query	string	true	"Tunnel id"
//	@Param			locked	query	bool	true	"Включить (true) или снять (false) защиту"
//	@Success		200	{object}	TunnelLockResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/lock [post]
func (h *TunnelsHandler) SetLock(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	if !isValidTunnelID(id) {
		response.Error(w, "invalid tunnel ID", "INVALID_ID")
		return
	}
	// Желаемое состояние приходит явно, а не переключением: две вкладки,
	// нажавшие замок одновременно, придут к одному и тому же результату,
	// а не к взаимной отмене.
	locked, err := strconv.ParseBool(r.URL.Query().Get("locked"))
	if err != nil {
		response.Error(w, "параметр locked должен быть true или false", "INVALID_LOCKED")
		return
	}
	// Повторный запрос того же значения не переписывает файл: ErrNoChange
	// гасит запись внутри Update, ответ остаётся успешным.
	if err := h.store.Update(id, func(t *storage.AWGTunnel) error {
		if t.Locked == locked {
			return storage.ErrNoChange
		}
		t.Locked = locked
		return nil
	}); err != nil {
		if errors.Is(err, storage.ErrNotFound) {
			response.Error(w, "tunnel not found", "NOT_FOUND")
			return
		}
		response.Error(w, err.Error(), "UPDATE_FAILED")
		return
	}
	h.publishTunnelList(r.Context())
	response.Success(w, TunnelLockResultData{ID: id, Locked: locked})
}

// Delete deletes a tunnel.
//
//	@Summary		Delete tunnel
//	@Description	409 tunnel_referenced (тело TunnelReferencedResponse) — туннель кем-то используется.
//	@Tags			tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	query	string	true	"Tunnel id"
//	@Success		200	{object}	TunnelDeleteResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		403	{object}	APIErrorEnvelope
//	@Failure		409	{object}	TunnelReferencedResponse
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/delete [post]
func (h *TunnelsHandler) Delete(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}

	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	if !isValidTunnelID(id) {
		response.Error(w, "invalid tunnel ID", "INVALID_ID")
		return
	}

	// Защита (#818) отвергает удаление до всякого побочного действия.
	if stored, err := h.store.Get(id); err == nil && stored != nil && stored.Locked {
		response.ErrorWithStatus(w, http.StatusForbidden, tunnelLockedMessage, "TUNNEL_LOCKED")
		return
	}

	// Get tunnel name for logging before delete
	var tunnelName string
	if t, err := h.svc.Get(r.Context(), id); err == nil {
		tunnelName = t.Name
	}

	// Route through svc.Delete so the refuse-on-delete check fires
	// (returns ErrTunnelReferenced while an AWG outbound in 15-awg.json is
	// bound to the tunnel interface).
	if err := h.svc.Delete(r.Context(), id); err != nil {
		var refErr service.ErrTunnelReferenced
		if errors.As(err, &refErr) {
			h.log.Info("delete", tunnelName, "Refused: "+refErr.Error())
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusConflict)
			json.NewEncoder(w).Encode(TunnelReferencedResponse{
				Error: "tunnel_referenced",
				Details: TunnelReferencedDetails{
					TunnelID:    refErr.TunnelID,
					DeviceProxy: refErr.DeviceProxy,
					RouterRules: refErr.RouterRules,
					RouterOther: refErr.RouterOther,
				},
			})
			return
		}
		if errors.Is(err, tunnel.ErrOperationInProgress) {
			// Занятый замок — ретраибельный конфликт, не отказ удаления.
			// Тот же контракт, что у start/stop/restart в control.go.
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "OPERATION_IN_PROGRESS")
			return
		}
		h.log.Warn("delete", tunnelName, "Failed to delete tunnel: "+err.Error())
		response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "DELETE_FAILED")
		return
	}

	// Clear traffic history for deleted tunnel
	if h.traffic != nil {
		h.traffic.Clear(id)
	}

	h.log.Info("delete", tunnelName, "Tunnel deleted")
	h.publishTunnelList(r.Context())

	response.Success(w, map[string]interface{}{
		"success":  true,
		"tunnelId": id,
		"verified": true,
	})
}

// Export returns a single tunnel config as a downloadable .conf file.
//
//	@Summary		Export tunnel config
//	@Tags			tunnels
//	@Produce		plain
//	@Security		CookieAuth
//	@Param			id	query	string	true	"Tunnel id"
//	@Success		200	{file}	binary
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/export [get]
func (h *TunnelsHandler) Export(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}

	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	if !isValidTunnelID(id) {
		response.Error(w, "invalid tunnel ID", "INVALID_ID")
		return
	}

	stored, err := h.store.Get(id)
	if err != nil {
		response.Error(w, "tunnel not found", "NOT_FOUND")
		return
	}

	content := exportContent(stored)
	w.Header().Set("Content-Type", "text/plain; charset=utf-8")
	// Имя — свободная строка: кавычку экранирует, кириллицу кодирует по
	// RFC 2231 (filename*=utf-8'') stdlib, а не склейка строк (F646).
	w.Header().Set("Content-Disposition", mime.FormatMediaType("attachment",
		map[string]string{"filename": exportFileName(stored.Name)}))
	w.Write([]byte(content))
}

// exportContent — .conf экспорта: у обфусцированного туннеля с секцией
// [instance], без неё Endpoint указывает на локальный порт релея без
// параметров обфускатора. Одна функция на оба экспорта (F662).
func exportContent(stored *storage.AWGTunnel) string {
	content := config.GenerateForExport(stored)
	if stored.Obfuscator != nil {
		content += "\n" + obfuscator.RenderInstance(stored.Obfuscator)
	}
	return content
}

// exportFileName — имя файла .conf из имени туннеля без разделителей пути:
// имя `../../x` в архиве — zip-slip у неосторожного распаковщика, `/` —
// лишние каталоги (F647).
func exportFileName(name string) string {
	return strings.NewReplacer("/", "_", "\\", "_").Replace(name) + ".conf"
}

// ExportAll returns all tunnel configs as a downloadable ZIP archive.
//
//	@Summary		Export all tunnels (zip)
//	@Tags			tunnels
//	@Produce		application/zip
//	@Security		CookieAuth
//	@Success		200	{file}	binary
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/export-all [get]
func (h *TunnelsHandler) ExportAll(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}

	tunnels, err := h.store.List()
	if err != nil {
		response.Error(w, "failed to list tunnels", "LIST_FAILED")
		return
	}

	if len(tunnels) == 0 {
		response.Error(w, "no tunnels to export", "NO_TUNNELS")
		return
	}

	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)

	// Одинаковые имена туннелей — разные записи архива: иначе распаковщик
	// перезаписал бы одну другой (F647).
	used := map[string]bool{}
	for _, t := range tunnels {
		stored, err := h.store.Get(t.ID)
		if err != nil {
			continue
		}
		content := exportContent(stored)
		entry := exportFileName(stored.Name)
		for i := 2; used[entry]; i++ {
			entry = exportFileName(fmt.Sprintf("%s (%d)", stored.Name, i))
		}
		used[entry] = true
		fw, err := zw.Create(entry)
		if err != nil {
			continue
		}
		fw.Write([]byte(content))
	}

	zw.Close()

	w.Header().Set("Content-Type", "application/zip")
	w.Header().Set("Content-Disposition", "attachment; filename=\"awg-tunnels.zip\"")
	w.Write(buf.Bytes())
}

// ReplaceConf replaces a tunnel's configuration from a new .conf file.
// If the tunnel is running, it is stopped before replacement and restarted after.
//
//	@Summary		Replace tunnel from conf
//	@Description	Поле startError в ответе: конфигурация заменена, но работавший туннель не запустился — причина.
//	@Description	Оно же в data при отказе: конфигурация прежняя, но и с ней туннель запустить не удалось.
//	@Tags			tunnels
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			id	query	string	true	"Tunnel id"
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		403	{object}	APIErrorEnvelope
//	@Failure		409	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/tunnels/replace [post]
func (h *TunnelsHandler) ReplaceConf(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	id, ok := requireQueryID(w, r)
	if !ok {
		return
	}
	if !isValidTunnelID(id) {
		response.Error(w, "invalid tunnel ID", "INVALID_ID")
		return
	}
	req, ok := parseJSON[struct {
		Content string `json:"content"`
		Name    string `json:"name"`
	}](w, r, http.MethodPost)
	if !ok {
		return
	}

	if req.Content == "" {
		response.BadRequest(w, "missing config content")
		return
	}

	// Check tunnel exists
	stored, err := h.store.Get(id)
	if err != nil {
		response.ErrorWithStatus(w, http.StatusNotFound, "tunnel not found", "NOT_FOUND")
		return
	}
	// Тот же предел проверяет ReplaceConfig, но уже после Stop ниже: отказ там
	// оставил бы работающий туннель выключенным. Как и там — только при смене
	// имени.
	if req.Name != "" && req.Name != stored.Name {
		if err := tunnel.ValidateName(req.Name); err != nil {
			response.BadRequest(w, err.Error())
			return
		}
	}

	// Защита (#818) отвергает замену конфига до всякого побочного действия:
	// и до svc.Stop, и до самой записи конфига.
	if stored.Locked {
		response.ErrorWithStatus(w, http.StatusForbidden, tunnelLockedMessage, "TUNNEL_LOCKED")
		return
	}

	// Повторный старт откатывает НАШ Stop ниже, а не исполняет новую команду
	// пользователя: Stop уже снял Enabled, и закрытая вкладка оставила бы
	// туннель выключенным и после ребута (F520). Срок — у каждой попытки свой.
	// Не запустился (адрес занят, F1046) — автозапуск, снятый Stop, возвращается:
	// пользователь туннель не выключал.
	startError := ""
	var warnings []string
	bringUp := func(after string, up func(context.Context, string) error) {
		ctx, cancel := BringUpContext(r.Context())
		defer cancel()
		err := up(ctx, id)
		if err == nil {
			return
		}
		h.log.Warn("replace", stored.Name, "Bring-up after "+after+" failed: "+err.Error())
		startError = err.Error()
		if !stored.Enabled {
			return
		}
		if err := h.svc.SetEnabled(context.WithoutCancel(r.Context()), id, true); err != nil {
			h.log.Warn("replace", stored.Name, "Restore autostart failed: "+err.Error())
			warnings = append(warnings, "Автозапуск туннеля не восстановлен, после перезагрузки роутера он сам не поднимется: "+err.Error())
		}
	}
	// Отказ после нашего Stop: не поднялся прежний туннель — причина едет
	// вместе с отказом, иначе человек не узнает, что туннель лежит.
	refuse := func(status int, message, code string) {
		if startError == "" {
			response.ErrorWithStatus(w, status, message, code)
			return
		}
		h.publishTunnelList(context.WithoutCancel(r.Context()))
		data := map[string]any{"startError": startError}
		if len(warnings) > 0 {
			data["warnings"] = warnings
		}
		response.ErrorWithData(w, status, message, code, data)
	}

	// Check if running — need to stop before replacing config. Туннель без
	// связи (Starting, Broken) — тоже: замена .conf его и чинит (#702).
	wasRunning := service.ShouldSyncRuntime(h.svc.GetState(r.Context(), id))

	if wasRunning {
		if err := h.svc.Stop(r.Context(), id); err != nil {
			if errors.Is(err, tunnel.ErrOperationInProgress) {
				// Замок занят — конфиг не тронут, повтор через несколько
				// секунд пройдёт. Ветка ловит только случай «туннель виден
				// поднятым»: если залипшая операция уже уронила видимое
				// состояние, Stop пропускается и замена идёт мимо замка
				// оркестратора — отдельная дыра, не эта.
				response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "OPERATION_IN_PROGRESS")
				return
			}
			// Отказ одного из действий остановки оркестратор проглатывает и
			// всё равно пишет Enabled=false (ActionPersistStopped последний):
			// без подъёма работавший туннель лежал бы и после ребута (F649).
			// Второй путь сюда — запрос отменён до первого действия: туннель
			// цел, и Restart лишь коротко его передёрнет — цена принята.
			// Именно Restart, а не Start: если упало само действие остановки,
			// кэш оркестратора по-прежнему считает туннель работающим, и
			// Start был бы пустым; Restart в обоих состояниях поднимает
			// туннель и пишет Enabled=true. Конфиг не тронут — прежний.
			bringUp("failed stop", h.svc.Restart)
			refuse(http.StatusInternalServerError, "failed to stop tunnel before config replace: "+err.Error(), "INTERNAL_ERROR")
			return
		}
	}

	// Replace config
	if err := h.svc.ReplaceConfig(r.Context(), id, req.Content, req.Name); err != nil {
		// Туннель уже остановлен выше: без повторного старта отказ замены
		// оставил бы работавший туннель выключенным (F520). Конфиг при отказе
		// прежний — поднимается то, что работало.
		if wasRunning {
			bringUp("refused config", h.svc.Start)
		}
		switch {
		case errors.Is(err, tunnel.ErrNotFound):
			refuse(http.StatusNotFound, err.Error(), "NOT_FOUND")
		case errors.Is(err, tunnel.ErrParseConf):
			refuse(http.StatusBadRequest, err.Error(), "BAD_REQUEST")
		case errors.Is(err, tunnel.ErrValidateConf):
			refuse(http.StatusBadRequest, err.Error(), awg3ErrorCode(err))
		default:
			refuse(http.StatusInternalServerError, err.Error(), "INTERNAL_ERROR")
		}
		return
	}

	// Restart if was running
	if wasRunning {
		bringUp("config replace", h.svc.Start)
	}

	h.publishTunnelList(r.Context())

	resp, err := BuildTunnelResponse(r, h.svc, h.store, id, h.quiescentFor(id))
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	warnings = append(warnings, h.svc.CheckAddressConflicts(r.Context(), id)...)
	if len(warnings) > 0 {
		resp["warnings"] = warnings
	}
	if startError != "" {
		resp["startError"] = startError
	}
	response.Success(w, resp)
}

// applyTunnelUpdate накладывает декодированное тело PATCH req на запись t.
//
// ЕДИНСТВЕННОЕ место, определяющее, что правится через /api/tunnels/update:
// поле без присваивания здесь этим handler'ом не правится вовсе. Новое поле
// AWGTunnel по умолчанию неправимо — отказ фейлится закрыто («моё поле не
// сохраняется»), а не молчаливой потерей чужих данных. Классификацию всех
// полей пинит TestTunnelUpdate_FieldInventoryComplete.
//
// Чистая: req не мутирует и в его указуемые объекты не пишет — функция
// применяется дважды (к копии снимка для валидаций и diff, и к свежей записи
// внутри мутатора стора, где по контракту K10 §1.1 позволены только
// присваивания заранее вычисленных значений).
func applyTunnelUpdate(t *storage.AWGTunnel, req *storage.AWGTunnel) {
	if req.Name != "" {
		// "" — и «ключ не прислали», и явная пустая строка: оба значат
		// «имя не менять», различить их в этом контракте нечем.
		t.Name = req.Name
	}
	t.Interface = mergedInterface(t.Interface, req.Interface)
	if req.Peer.PublicKey != "" && req.Peer.Endpoint != t.Peer.Endpoint {
		// Кэш резолва валиден только для endpoint'а, под которым получен:
		// перенос через смену endpoint'а подставлял бы DNS-фолбэкам адрес
		// ПРЕЖНЕГО имени. Сравнение — с endpoint'ом самой записи t.
		t.ResolvedEndpointIP = ""
	}
	t.Peer = mergedPeer(t.Peer, req.Peer)
	// Пометка о снятом обфускаторе живёт до первого сохранения карточки:
	// пользователь её увидел. Из тела не берётся.
	t.ObfuscatorRemoved = ""
	if req.DefaultRouteSet {
		// DefaultRouteSet — компаньон «поле прислали»: модалки эхо-шлют
		// defaultRoute из GET-ответа, где компаньона нет, и без гарда
		// протухшее эхо перебивало бы тумблер.
		t.DefaultRoute, t.DefaultRouteSet = req.DefaultRoute, true
	}
	switch {
	case req.ISPInterface == tunnel.ISPInterfaceAuto:
		// Страница маршрутизации так шлёт «авто» — это очистка, не «не прислали».
		t.ISPInterface, t.ISPInterfaceLabel = "", ""
	case req.ISPInterface != "":
		t.ISPInterface, t.ISPInterfaceLabel = req.ISPInterface, req.ISPInterfaceLabel
	}
	// Обфускатор: только пользовательские поля и только у туннеля, который
	// уже обфусцирован (Q26: обычный туннель в обфусцированный не превращается;
	// Flavor и LocalPort — не пользовательские).
	if req.Obfuscator != nil && t.Obfuscator != nil {
		merged := mergedObfuscator(*t.Obfuscator, *req.Obfuscator)
		t.Obfuscator = &merged
	}
	if req.PingCheck != nil {
		t.PingCheck = req.PingCheck
	}
	if req.ConnectivityCheck != nil && req.ConnectivityCheck.Method != "" {
		t.ConnectivityCheck = req.ConnectivityCheck
	}
}

// mergedInterface applies the edit-form whitelist of req on top of base.
// Address, MTU, DNS, and the AmneziaWG obfuscation block (Qlen, Jc, Jmin,
// Jmax, S1-S4, H1-H4, I1-I5) are taken from req; PrivateKey is taken from req
// only when non-empty so a save without a fresh key keeps the existing one.
//
// Partial-update safety net: when req.Address is empty the entire Interface is
// treated as missing (routing-page calls that only touch ispInterface) and
// base is returned untouched. Callers that send Address MUST send the rest of
// the interface body too, otherwise the empty fields will overwrite existing
// values — the frontend's buildUpdatePayload spreads ...tunnel.interface for
// that reason.
func mergedInterface(base, req storage.AWGInterface) storage.AWGInterface {
	if req.Address == "" {
		return base
	}
	base.Address = req.Address
	base.MTU = req.MTU
	base.DNS = req.DNS
	if req.PrivateKey != "" {
		base.PrivateKey = req.PrivateKey
	}
	// AWG obfuscation block (issue #131): editable in the full edit form,
	// so req is the source of truth — including explicit clears (i1 -> "").
	base.AWGObfuscation = req.AWGObfuscation
	return base
}

// mergedObfuscator накладывает пользовательские поля req на base; Flavor и
// LocalPort остаются от base. Пустой Target = «не прислали».
func mergedObfuscator(base, req storage.Obfuscator) storage.Obfuscator {
	if req.Target == "" {
		return base
	}
	base.Target = req.Target
	if req.Key != "" {
		base.Key = req.Key
	}
	base.Masking = req.Masking
	base.MaxDummy = req.MaxDummy
	base.IdleTimeout = req.IdleTimeout
	base.ObfuscateBytes = req.ObfuscateBytes
	return base
}

// mergedPeer applies the edit-form whitelist of req on top of base. Five
// fields (PublicKey, PresharedKey, Endpoint, AllowedIPs, PersistentKeepalive)
// are taken from req when PublicKey is non-empty; otherwise the entire Peer
// preserves from base (partial update without peer).
func mergedPeer(base, req storage.AWGPeer) storage.AWGPeer {
	if req.PublicKey == "" {
		return base
	}
	base.PublicKey = req.PublicKey
	if req.PresharedKey != "" {
		// Пусто = «оставить прежний», как у PrivateKey в mergedInterface: GET
		// больше не отдаёт PSK, и эхо трёх модалок шлёт пустоту. ОСОЗНАННАЯ
		// ПОТЕРЯ (решение владельца, F70): очистить PSK через API теперь
		// нельзя — нужен явный контракт (компаньон-флаг вроде DefaultRouteSet
		// или отдельная ручка), если очистка когда-нибудь понадобится.
		base.PresharedKey = req.PresharedKey
	}
	base.Endpoint = req.Endpoint
	base.AllowedIPs = req.AllowedIPs
	base.PersistentKeepalive = req.PersistentKeepalive
	return base
}
