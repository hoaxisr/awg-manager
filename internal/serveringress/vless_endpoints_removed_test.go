package serveringress

import (
	"testing"

	"github.com/hoaxisr/awg-manager/internal/vlessserver"
)

func vlessInput(host string, on bool) vlessserver.EndpointConfig {
	return vlessserver.EndpointConfig{ID: "ep-" + host, Name: host, Enabled: on, ConnectionWay: "direct",
		PublicDomain: host + ".example.com", PublicPort: 443, Path: "/cdn-bridge"}
}

// removeVlessInputs присылает пустой список входов, как форма после удаления последнего.
func (r *realIngress) removeVlessInputs() {
	r.t.Helper()
	r.vlessInputs([]vlessserver.EndpointConfig{}...)
}

func (r *realIngress) wantVless(step, domain string, inputs int) {
	r.t.Helper()
	if c := r.vless.GetConfig(); c.PublicDomain != domain || len(c.Endpoints) != inputs {
		r.t.Errorf("%s: public_domain %q, входов %d; ждали %q и %d", step, c.PublicDomain, len(c.Endpoints), domain, inputs)
	}
}

// #1499: удалённый последний вход не возвращается, и домен закрыт снаружи.
// Правка: в ApplyXrayConfig звать NormalizeEndpoints только при непустом списке.
func TestVlessLastInputRemoved(t *testing.T) {
	t.Parallel()
	for name, on := range map[string]bool{"включён": true, "выключен": false} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			r := newRealIngress(t)
			r.saveVless(true, "v.example.com")
			r.vlessInputs(vlessInput("v", on))
			r.removeVlessInputs()
			r.wantVless("удалён", "", 0)
			r.wantOpen("удалён", "v:")
			r.restartDaemon()
			r.wantVless("перезапуск", "", 0)
			r.wantOpen("перезапуск", "v:")
			r.startVless(false)
			r.startVless(true)
			r.wantOpen("стоп и запуск", "v:")
			r.wizardVless("n.example.com")
			r.wantOpen("мастер", "v: n:v")
			r.removeVlessInputs()
			r.vlessInputs(vlessInput("v", true))
			r.wantOpen("добавлен снова", "v:v n:")
		})
	}
}

// Все входы выключены переключателем — домен закрыт и после перезапуска.
// Правка: в NormalizeEndpoints оставлять в PublicDomain домены выключенных входов.
func TestVlessInputsAllDisabled(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	r.vlessInputs(vlessInput("v", true))
	r.wantOpen("включён", "v:v")
	r.vlessInputs(vlessInput("v", false))
	r.wantVless("выключен", "", 1)
	r.wantOpen("выключен", "v:")
	r.restartDaemon()
	r.wantOpen("перезапуск", "v:")
	r.vlessInputs(vlessInput("v", true))
	r.wantOpen("включён снова", "v:v")
}

// Домен общий с Telegram: с удалением входа уходит только VLESS, и у стоящего прокси тоже.
// Правка: в applyLocked не снимать RouteXray при пустом списке входов.
func TestVlessLastInputRemoved_SharedDomain(t *testing.T) {
	t.Parallel()
	for name, tgOn := range map[string]bool{"прокси работает": true, "прокси стоит": false} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			r := newRealIngress(t)
			r.saveVless(true, "a.example.com")
			r.vlessInputs(vlessInput("a", true))
			r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
			r.startTg(true)
			r.wantOpen("оба", "a:vt b:t")
			r.startTg(tgOn)
			r.removeVlessInputs()
			r.startTg(true)
			r.wantOpen("удалён", "a:t b:t")
			if got := r.tg.GetInternalConfig().PublicHostname; got != "a.example.com,b.example.com" {
				t.Errorf("public_hostname %q", got)
			}
			r.restartDaemon()
			r.wantOpen("перезапуск", "a:t b:t")
		})
	}
}
