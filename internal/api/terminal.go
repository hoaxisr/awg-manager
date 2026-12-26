package api

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"strings"
	"time"

	"github.com/coder/websocket"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/terminal"
)

// ── Response DTOs ────────────────────────────────────────────────

// TerminalStartData is the payload returned by POST /terminal/start.
type TerminalStartData struct {
	Port int `json:"port" example:"7681"`
}

// TerminalStartResponse is the envelope for POST /terminal/start.
type TerminalStartResponse struct {
	Success bool              `json:"success" example:"true"`
	Data    TerminalStartData `json:"data"`
}

// terminalPingInterval — период keepalive-ping'ов клиенту WS-прокси.
// Без них промежуточные прокси (KeenDNS-облако и т.п.) рвут idle-соединение,
// и сессия терминала «сама» умирает (#588). vars — для подмены в тестах.
// Пропавший pong (terminalPongTimeout) = мёртвый клиент: сессию закрываем,
// чтобы освободить single-session слот для реконнекта (фронт ретраит дольше,
// чем худшее удержание слота: interval+timeout).
const (
	terminalPingInterval = 30 * time.Second
	terminalPongTimeout  = 10 * time.Second
	// terminalDialTimeout — потолок рукопожатия с ttyd: сеанс на это время уже занят.
	terminalDialTimeout = 10 * time.Second
	// terminalSessionEnded — код закрытия для фронта: оболочка завершилась
	// (exit, отказ входа), переподключаться незачем. Любой другой код и
	// закрытие без кода — обрыв. Парная константа — SESSION_ENDED_CODE в
	// TerminalView.svelte.
	terminalSessionEnded websocket.StatusCode = 4000
)

// TerminalHandler handles terminal API endpoints.
type TerminalHandler struct {
	manager terminal.Manager
	log     logging.AppLogger

	pingInterval, pongTimeout time.Duration
}

// NewTerminalHandler creates a new terminal handler.
func NewTerminalHandler(manager terminal.Manager, log logging.AppLogger) *TerminalHandler {
	return &TerminalHandler{manager: manager, log: log,
		pingInterval: terminalPingInterval, pongTimeout: terminalPongTimeout}
}

// TerminalStatusResponse represents terminal status.
type TerminalStatusResponse struct {
	Installed     bool `json:"installed" example:"true"`
	Running       bool `json:"running" example:"false"`
	SessionActive bool `json:"sessionActive" example:"false"`
}

// TerminalInstallData is the payload of POST /terminal/install.
type TerminalInstallData struct {
	Installed bool `json:"installed" example:"true"`
}

// Status returns the current terminal state.
// GET /api/terminal/status
//
//	@Summary		Terminal status
//	@Tags			terminal
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	APIEnvelope{data=TerminalStatusResponse}
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/terminal/status [get]
func (h *TerminalHandler) Status(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	response.Success(w, TerminalStatusResponse{
		Installed:     h.manager.IsInstalled(r.Context()),
		Running:       h.manager.IsRunning(),
		SessionActive: h.manager.HasActiveSession(),
	})
}

// Install installs ttyd via opkg.
// POST /api/terminal/install
//
//	@Summary		Install terminal (ttyd)
//	@Tags			terminal
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	APIEnvelope{data=TerminalInstallData}
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/terminal/install [post]
func (h *TerminalHandler) Install(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if h.manager.IsInstalled(r.Context()) {
		response.Success(w, map[string]bool{"installed": true})
		return
	}
	h.log.AppLog(logging.LevelInfo, "terminal", "", "install", "ttyd", "install requested via API")
	// Закрытая вкладка не должна убивать opkg посреди транзакции; таймауты — внутри.
	if err := h.manager.Install(context.WithoutCancel(r.Context())); err != nil {
		h.log.AppLog(logging.LevelWarn, "terminal", "", "install", "ttyd", "failed: "+err.Error())
		response.InternalError(w, err.Error())
		return
	}
	h.log.AppLog(logging.LevelInfo, "terminal", "", "install", "ttyd", "installed successfully via API")
	response.Success(w, map[string]bool{"installed": true})
}

// Start launches the ttyd process.
// POST /api/terminal/start
//
//	@Summary		Start terminal
//	@Tags			terminal
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	TerminalStartResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/terminal/start [post]
func (h *TerminalHandler) Start(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if !h.manager.IsInstalled(r.Context()) {
		response.Error(w, "ttyd is not installed", "NOT_INSTALLED")
		return
	}
	h.log.AppLog(logging.LevelInfo, "terminal", "", "start", "ttyd", "start requested via API")
	port, err := h.manager.Start(r.Context())
	if err != nil {
		h.log.AppLog(logging.LevelWarn, "terminal", "", "start", "ttyd", "failed via API: "+err.Error())
		response.InternalError(w, err.Error())
		return
	}
	h.log.AppLog(logging.LevelInfo, "terminal", "", "start", "ttyd", fmt.Sprintf("started on port %d via API", port))
	response.Success(w, map[string]int{"port": port})
}

// Stop kills the ttyd process.
// POST /api/terminal/stop
//
//	@Summary		Stop terminal
//	@Tags			terminal
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/terminal/stop [post]
func (h *TerminalHandler) Stop(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	h.log.AppLog(logging.LevelInfo, "terminal", "", "stop", "ttyd", "stop requested via API")
	if err := h.manager.Stop(r.Context()); err != nil {
		h.log.AppLog(logging.LevelWarn, "terminal", "", "stop", "ttyd", "failed via API: "+err.Error())
		response.InternalError(w, err.Error())
		return
	}
	h.log.AppLog(logging.LevelInfo, "terminal", "", "stop", "ttyd", "stopped via API")
	response.Success(w, map[string]bool{"stopped": true})
}

// WebSocket proxies WebSocket connection to ttyd.
// GET /api/terminal/ws
//
//	@Summary		Terminal WebSocket
//	@Tags			terminal
//	@Produce		plain
//	@Security		CookieAuth
//	@Description	Close code 4000: the shell has exited, do not reconnect. Any other close is a lost connection.
//	@Success		101	{string}	string	"Switching Protocols (WebSocket upgrade)"
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/terminal/ws [get]
func (h *TerminalHandler) WebSocket(w http.ResponseWriter, r *http.Request) {
	// Сеанс занимается до рукопожатия: двум одновременным подключениям не
	// достанется по оболочке.
	release, ok := h.manager.AcquireSession()
	if !ok {
		response.ErrorWithStatus(w, http.StatusConflict, "Terminal already open in another tab", "SESSION_ACTIVE")
		return
	}
	defer release()
	if !h.manager.IsRunning() {
		response.Error(w, "Terminal is not running", "NOT_RUNNING")
		return
	}

	// Accept client WebSocket. Disable compression for transparent binary passthrough.
	clientConn, err := websocket.Accept(w, r, &websocket.AcceptOptions{
		InsecureSkipVerify: true, // same-origin, auth already checked by middleware
		CompressionMode:    websocket.CompressionDisabled,
	})
	if err != nil {
		return // Accept already wrote HTTP error
	}
	defer clientConn.CloseNow()

	// Connect to ttyd WebSocket with required "tty" subprotocol.
	ttydURL := fmt.Sprintf("ws://127.0.0.1:%d/ws", h.manager.Port())
	dialCtx, dialCancel := context.WithTimeout(r.Context(), terminalDialTimeout)
	defer dialCancel()
	ttydConn, _, err := websocket.Dial(dialCtx, ttydURL, &websocket.DialOptions{
		Subprotocols:    []string{"tty"},
		CompressionMode: websocket.CompressionDisabled,
	})
	if err != nil {
		clientConn.Close(websocket.StatusInternalError, "failed to connect to ttyd")
		return
	}
	defer ttydConn.CloseNow()

	// Detached context — HTTP request context may cancel prematurely.
	proxyCtx, proxyCancel := context.WithCancel(context.Background())
	defer proxyCancel()

	// Set read limits for both sides.
	clientConn.SetReadLimit(1024 * 1024)
	ttydConn.SetReadLimit(1024 * 1024)

	// client -> ttyd
	go func() {
		if err := wsCopy(proxyCtx, ttydConn, clientConn); err != nil {
			proxyCancel() // клиент ушёл
			return
		}
		// ttyd не принял данные. Чем кончился сеанс, скажет чтение из него.
		ttydConn.CloseNow()
	}()

	// Keepalive: ping клиенту, чтобы idle-сессию не резали промежуточные
	// прокси. Ping ждёт pong — ошибка означает мёртвое соединение, гасим
	// сессию через proxyCancel.
	go func() {
		ticker := time.NewTicker(h.pingInterval)
		defer ticker.Stop()
		for {
			select {
			case <-proxyCtx.Done():
				return
			case <-ticker.C:
				pingCtx, cancel := context.WithTimeout(proxyCtx, h.pongTimeout)
				err := clientConn.Ping(pingCtx)
				cancel()
				if err != nil {
					if h.log != nil {
						h.log.AppLog(logging.LevelWarn, "terminal", "", "keepalive", "ttyd",
							"client missed pong — closing session to free the slot: "+err.Error())
					}
					proxyCancel()
					return
				}
			}
		}
	}()

	// ttyd -> client. Конец любой стороны завершает и это чтение.
	err = wsCopy(proxyCtx, clientConn, ttydConn)
	// Раньше закрытия: новый сеанс можно начать, как только фронт узнал о конце.
	release()
	if shellEnded(err) {
		clientConn.Close(terminalSessionEnded, "shell exited")
	}
}

// shellEnded — ttyd сам закрыл соединение, потому что оболочка завершилась.
// Умерший или остановленный ttyd обрывает TCP без кадра закрытия.
func shellEnded(err error) bool {
	if err == nil {
		return false
	}
	// При ненулевом коде выхода ttyd 1.7 шлёт 1006 — код, запрещённый в кадре;
	// библиотека отвергает такой кадр ошибкой без типа.
	if strings.Contains(err.Error(), "received invalid close payload") {
		return true
	}
	code := websocket.CloseStatus(err)
	return code != -1 && code != websocket.StatusGoingAway
}

// wsCopy streams complete WebSocket messages from src to dst. Возвращает
// ошибку чтения src; nil — сообщение не принял dst.
//
// Uses the coder/websocket Reader/Writer stream API and io.CopyBuffer
// with a reused 32 KiB scratch buffer. The previous implementation
// called Read, which allocates a fresh []byte holding the whole
// message per call — for large output bursts (xterm log dumps, tail
// -f, etc.) that was a message-sized allocation on every hop.
func wsCopy(ctx context.Context, dst, src *websocket.Conn) error {
	buf := make([]byte, 32*1024)
	for {
		msgType, reader, err := src.Reader(ctx)
		if err != nil {
			return err
		}
		writer, err := dst.Writer(ctx, msgType)
		if err != nil {
			return nil
		}
		if _, err := io.CopyBuffer(writer, reader, buf); err != nil {
			_ = writer.Close()
			return nil
		}
		if err := writer.Close(); err != nil {
			return nil
		}
	}
}
