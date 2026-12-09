package api

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox"
)

// Вывод `desync profiles` с цепочками — около 250 КБ.
const desyncProfilesLimit = 2 << 20

// desyncProfileCache — урезанный список профилей (лишние поля вывода T
// отбрасывает); ключ — файл бинаря.
type desyncProfileCache[T any] struct {
	mu   sync.Mutex
	key  string
	list []T
}

// get запускает `awgm-box <command> profiles` (desync или desync2).
func (c *desyncProfileCache[T]) get(ctx context.Context, command string) ([]T, error) {
	// Мьютекс держится на время запуска: два процесса ради одного списка не нужны.
	c.mu.Lock()
	defer c.mu.Unlock()
	bin := desyncBinary()
	info, err := os.Stat(bin)
	if err != nil {
		return nil, err
	}
	key := fmt.Sprintf("%s|%d|%d", bin, info.Size(), info.ModTime().UnixNano())
	if key == c.key {
		return c.list, nil
	}
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin, "--disable-color", command, "profiles")
	cmd.WaitDelay = time.Second
	var stderr strings.Builder
	cmd.Stderr = &stderr
	pipe, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	out, readErr := io.ReadAll(io.LimitReader(pipe, desyncProfilesLimit+1))
	if len(out) > desyncProfilesLimit {
		cancel() // остаток никто не прочтёт — процесс иначе повиснет на записи
	}
	waitErr := cmd.Wait()
	switch {
	case len(out) > desyncProfilesLimit:
		return nil, fmt.Errorf("%s profiles: output over %d bytes", command, desyncProfilesLimit)
	case waitErr != nil:
		return nil, fmt.Errorf("%s profiles: %s", command, probeErrorText(stderr.String(), waitErr))
	case readErr != nil:
		return nil, readErr
	}
	list := []T{}
	if err := json.Unmarshal(out, &list); err != nil {
		return nil, fmt.Errorf("%s profiles: %w", command, err)
	}
	c.key, c.list = key, list
	return list, nil
}

// DesyncProfiles lists the Zapret profiles built into awgm-box.
//
//	@Summary		List desync Zapret profiles
//	@Description	Number, name and preset of every profile from `awgm-box desync profiles`. Cached until the binary changes. 500 when the core has no such command or is not installed.
//	@Tags			singbox-router
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxRouterDesyncProfilesResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/router/desync/profiles [get]
func (h *SingboxRouterHandler) DesyncProfiles(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	list, err := h.profiles.get(r.Context(), "desync")
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, list)
}

// Desync2Profiles lists the desync2 presets built into awgm-box.
//
//	@Summary		List desync2 presets
//	@Description	Name and title of every preset from `awgm-box desync2 profiles`. Cached until the binary changes. 412 DESYNC2_UNSUPPORTED when the installed core has no desync2.
//	@Tags			singbox-router
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxRouterDesync2ProfilesResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		412	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/router/desync2/profiles [get]
func (h *SingboxRouterHandler) Desync2Profiles(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	if h.caps == nil || !h.caps.HasCapability(r.Context(), singbox.CapDesync2) {
		writeDesyncCheckError(w, errDesync2Unsupported)
		return
	}
	list, err := h.profiles2.get(r.Context(), "desync2")
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, list)
}
