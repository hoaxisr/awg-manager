package ops

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"regexp"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wg"
)

var confEndpointRe = regexp.MustCompile(`(?m)^Endpoint = (.+):(\d+)$`)

// deliverWithKnownAddr — связь вернулась, а имя сервера всё не узнать
// (applyErr — отказ setconf): отложенная правка уходит в ядро с адресом, который
// у пира уже стоит. Иначе туннель работал бы со старым ключом при новой записи
// до следующего обрыва WAN.
//
// Пометка pendingConf остаётся: адрес — от прежнего имени, и следующее
// возобновление применит .conf как есть.
func deliverWithKnownAddr(ctx context.Context, w wg.Client, log *logging.ScopedLogger, tunnelID, iface, confPath string, applyErr error) {
	if err := setConfKnownAddr(ctx, w, iface, confPath); err != nil {
		log.Warn("resume", tunnelID, "отложенная правка не применена: "+errors.Join(applyErr, err).Error())
		return
	}
	log.Warn("resume", tunnelID, "имя сервера не узнать, отложенная правка применена с прежним адресом: "+applyErr.Error())
}

func setConfKnownAddr(ctx context.Context, w wg.Client, iface, confPath string) error {
	conf, err := os.ReadFile(confPath)
	if err != nil {
		return err
	}
	m := confEndpointRe.FindSubmatchIndex(conf)
	if m == nil || net.ParseIP(string(conf[m[2]:m[3]])) != nil || conf[m[2]] == '[' {
		return errors.New("сервер задан не именем")
	}
	show, err := w.Show(ctx, iface)
	if err != nil {
		return err
	}
	ip, _, err := net.SplitHostPort(show.Endpoint)
	if err != nil {
		return fmt.Errorf("адреса сервера в ядре нет: %w", err)
	}
	endpoint := "Endpoint = " + net.JoinHostPort(ip, string(conf[m[4]:m[5]]))
	conf = append(append(conf[:m[0]:m[0]], endpoint...), conf[m[1]:]...)

	f, err := os.CreateTemp("", "awgm-*.conf") // 0600: внутри ключи
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	_, err = f.Write(conf)
	if err = errors.Join(err, f.Close()); err != nil {
		return err
	}
	return w.SetConf(ctx, iface, f.Name())
}
