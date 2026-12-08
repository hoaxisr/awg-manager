package traffic

import (
	"context"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/exec"
)

// shakeEvery — как часто поллер читает штамп рукопожатия (F983). Чтение — exec
// на туннель; полный `awg show` на каждый тик уже стоил 4–7% CPU демона, а
// 30 с — прежний шаг опроса /api/tunnels/all, ради которого штамп и читался.
const shakeEvery = 30 * time.Second

// readHandshake — самое свежее рукопожатие среди пиров интерфейса; нулевое
// время — не было, бэкенд без WG или инструмент отказал. Системные nwgN
// понимает только wg из wireguard-tools, наш awg на них — «Not supported».
func readHandshake(backend, iface string) time.Time {
	bin := "/opt/sbin/awg"
	switch backend {
	case "nativewg":
		bin = "/opt/bin/wg"
	case "", "kernel":
	default:
		return time.Time{}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	res, err := exec.Run(ctx, bin, "show", iface, "latest-handshakes")
	if err != nil {
		return time.Time{}
	}
	return parseLatestHandshakes(res.Stdout)
}

// parseLatestHandshakes разбирает строки «<pubkey>\t<unix>» (0 — не было).
func parseLatestHandshakes(out string) time.Time {
	var latest int64
	for _, line := range strings.Split(out, "\n") {
		f := strings.Fields(line)
		if len(f) != 2 {
			continue
		}
		if ts, err := strconv.ParseInt(f[1], 10, 64); err == nil && ts > latest {
			latest = ts
		}
	}
	if latest == 0 {
		return time.Time{}
	}
	return time.Unix(latest, 0)
}
