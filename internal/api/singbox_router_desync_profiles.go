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
)

// Вывод `desync profiles` с цепочками — около 250 КБ.
const desyncProfilesLimit = 2 << 20

// desyncProfileCache — урезанный список профилей; ключ — файл бинаря.
type desyncProfileCache struct {
	mu   sync.Mutex
	key  string
	list []SingboxRouterDesyncProfile
}

func (c *desyncProfileCache) get(ctx context.Context) ([]SingboxRouterDesyncProfile, error) {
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
	cmd := exec.CommandContext(ctx, bin, "--disable-color", "desync", "profiles")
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
		return nil, fmt.Errorf("desync profiles: output over %d bytes", desyncProfilesLimit)
	case waitErr != nil:
		return nil, fmt.Errorf("desync profiles: %s", probeErrorText(stderr.String(), waitErr))
	case readErr != nil:
		return nil, readErr
	}
	list := []SingboxRouterDesyncProfile{}
	if err := json.Unmarshal(out, &list); err != nil {
		return nil, fmt.Errorf("desync profiles: %w", err)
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
	list, err := h.profiles.get(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, list)
}
