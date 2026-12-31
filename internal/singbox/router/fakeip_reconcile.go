package router

import (
	"context"
	"fmt"
	"net/netip"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// maxRemoteCIDRRoutes — предел подсетей remote-наборов, уходящих статическими
// маршрутами в NDMS. Каждая — отдельный POST (замерено ~12 в секунду, F770) и
// строка конфигурации роутера: 5000 ставятся около 7 минут, а набор вроде
// rknasnblock (53 734) грузил бы роутер больше часа (F947).
const maxRemoteCIDRRoutes = 5000

// reconcileFakeIPTun is the fakeip-tun arm of Reconcile (called from the
// dispatch at the top of Reconcile). fakeip-tun installs no iptables, so the
// tproxy switch's installed-check is meaningless here; this routine drives the
// fakeip path by its own liveness signals.
//
// It closes the gap left by enableFakeIPTun's idempotency guard: that guard is
// a pure no-op when already-provisioned + live, so it neither restarts a dead
// sing-box nor heals drifted routes/DNS. This routine does that DRIFT-HEAL.
//
// Decision tree:
//   - !Enabled                       → Disable (dispatches to disableFakeIPTun).
//   - Enabled, not-provisioned/gone   → Enable (re-provision; Enable's guard
//     handles the already-provisioned case, allocateFakeIPIndex reuses a freed
//     index so there is no leak).
//   - Enabled, provisioned + live     → DRIFT-HEAL: best-effort, log + continue
//     per step (mirrors reconcileInstalled). Restart a dead sing-box and re-add
//     the pool routes idempotently. Never re-allocates an index or re-creates the
//     iface, and never hard-fails the reconcile on a single drifted step.
func (s *ServiceImpl) reconcileFakeIPTun(ctx context.Context, sr storage.SingboxRouterSettings) error {
	settings, err := s.deps.Settings.Load()
	if err != nil {
		return err
	}
	st, _ := opkgTunOwned(settings, stateFakeIPTun)

	if !sr.Enabled {
		// Teardown нужен только когда что-то реально поднято. Безусловный
		// Disable здесь писал ложное «выключение движка» в журнал на каждом
		// boot-reconcile при выключенном fakeip (ревью #523) — журнал терял
		// диагностическую ценность, ради которой запись добавлялась.
		provisioned := st != nil && st.Provisioned
		slotActive := s.deps.Orch != nil && s.routerSlotEnabled()
		if !provisioned && !slotActive {
			return nil
		}
		return s.disable(ctx)
	}

	// Первотиковый свип чужого netfilter (зеркало policytun_reconcile.go и
	// reconcileInstalled): после рестарта демона могли выжить AWGM-цепочки
	// прежнего tproxy-режима — в fakeip они заворачивают policy-трафик в порт
	// без слушателя, и не лечит их никто, потому что fakeip своего netfilter
	// не ставит вовсе. Uninstall best-effort и ошибки не возвращает (F79),
	// поэтому провал шага внутри Disable не наблюдаем — свип здесь нужен.
	//
	// Собственные ingress-ресурсы fakeip свип не задевает: у них свои теги
	// (AWGM-FAKEIP-INGRESS), таблица 700 и приоритет 29000, а Uninstall
	// снимает цепочки перехвата, теги DNS-RESCUE/NOPOLICY/INGRESS и table 100.
	// Плюс ensureFakeIPIngress идёт в этом же тике ПОСЛЕ — реассерт.
	if s.deps.IPTables != nil {
		s.mu.Lock()
		force := !s.netfilterStateKnown
		s.mu.Unlock()
		if force {
			s.deps.IPTables.Uninstall(ctx)
			// То же для v6-слоя прежнего tproxy-режима: его цепочки и хук в
			// fakeip не сверяет никто.
			s.sweepV6(ctx)
			s.mu.Lock()
			s.netfilterStateKnown = true
			s.mu.Unlock()
		}
	}

	// LiveOpkgTunIndices probes which opkgtun ifaces actually exist on the box.
	// Capture the error (Fix B4): a TRANSIENT probe failure (NDMS glitch mid-reload)
	// must NOT be read as "the iface is gone" — that would trigger a full Enable
	// re-provision on every flaky tick. Mirror tproxy's "probe error → unknown →
	// don't do the heavy thing": only treat the iface as gone when the probe
	// SUCCEEDED and the index is absent. On a probe error we fall through to the
	// idempotent, best-effort drift-heal, which no-ops harmlessly if the iface
	// really is gone (AddStaticRoute/restart just log on failure).
	var live map[int]bool
	var probeErr error
	if s.deps.OpkgTunIndices != nil {
		live, probeErr = s.deps.OpkgTunIndices.LiveOpkgTunIndices(ctx)
	}

	if s.needsReprovision(ctx, st, live, probeErr, fakeIPTunDescription) {
		// Not provisioned, or the iface vanished (crash / manual removal) →
		// (re-)provision. Enable's idempotency guard short-circuits the
		// already-provisioned+live case, so this is safe to call unconditionally.
		// Drift-heal, NOT user-initiated: must honour a prior master-Stop, so do
		// not clear the sticky intent (clearManualStop=false).
		return s.enableLocked(ctx, false)
	}

	// ---- DRIFT-HEAL (provisioned + live) ---------------------------------
	// Best-effort: each step logs + continues so one drifted resource cannot
	// abort the heal of the others. NEVER re-allocate an index or re-create the
	// iface here — that is Enable's job, gated on the liveness check above.
	iface := tunIfaceName(st.Index)   // kernel name: /proc route probe, log labels
	ndmsName := tunNDMSName(st.Index) // NDMS RCI name: static-route Interface

	// Запаркованный слот 21 — дрейф НЕЗАВИСИМО от жизни процесса (ревью #523):
	// раньше слот чинился только при мёртвом sing-box, а при живом (крутит
	// подписки/device-proxy) merged-конфиг оставался без tun-in навсегда —
	// enableFakeIPTun no-op'ится на provisioned+live и слот не трогает.
	// Рестарт мёртвого процесса — по-прежнему только watchdog (Operator.
	// Reconcile); fail-closed при мёртвом движке присущ fakeip: маршруты пула
	// указывают в OpkgTun без читателя, трафик дропается, не утекает.
	// SetEnabled — только при фактически запаркованном слоте, иначе каждый
	// тик взводил бы debounced reload.
	if s.deps.Orch != nil {
		if st, ok := s.slotSnapshot(orchestrator.SlotFakeIP); !ok || !st.Enabled {
			if e := s.deps.Orch.SetEnabled(orchestrator.SlotFakeIP, true); e != nil {
				s.appLog.Warn("fakeip-reconcile", iface, "enable slot: "+e.Error())
			} else {
				s.appLog.Info("fakeip-reconcile", iface,
					"слот 21-fakeip был запаркован — возвращён в конфиг (drift-heal)")
				// Слот вернулся в merged-конфиг — device-proxy должен
				// восстановить композитные ссылки (ветка reprovision покрыта
				// через enableLocked, эта — нет).
				s.notifyRoutingSlotsChanged()
			}
		}
	}

	// Движок может быть жив, а его стек отцепиться от tun — это состояние не
	// лечит никто другой, см. healDetachedTun. Слот он проверяет сам.
	s.healDetachedTun(iface, "fakeip-reconcile", orchestrator.SlotFakeIP)
	// Гейт probeErr == nil — см. reconcilePolicyTun.
	if probeErr == nil {
		s.healTunAddress(ctx, sr, iface, ndmsName, "fakeip-reconcile")
	}

	// Разовая миграция слота на форму sing-box 1.14 (см. reconcileInstalled) —
	// для 21-fakeip.json. В устоявшемся состоянии это одно чтение файла,
	// бюджет тика (30 с) не страдает.
	s.heal1140SlotMigration(ctx, orchestrator.SlotFakeIP)

	// Смена udpTimeout/udpNatMax через UpdateSettings — tun-in fakeip строится
	// только на enable, поэтому без heal'а изменение не доезжало до живого
	// режима (F114). После миграции слота — актуальный tun-in уже в форме 1.14.
	if s.healTunSettings(ctx, orchestrator.SlotFakeIP, sr) {
		s.completeExternalFlip(ctx, sr, iface, ndmsName, "fakeip-reconcile")
	}

	// Гейт probeErr == nil: живость интерфейса подтверждена — иначе permit
	// создал бы список, bind упал бы, и осиротевший unreferenced-список
	// (auto-delete не взведён) навсегда сохранился бы в конфиг. Гейт v6 по
	// адресу: без v6 разрешать нечего.
	if s.deps.OpkgTun != nil && probeErr == nil {
		s.assertPermitACL(ctx, "fakeip-reconcile", iface, ndmsName, false, &s.fakeipACLNextAssert)
		if s.resolveFakeIPParams(sr).TunAddr6 != "" {
			s.assertPermitACL(ctx, "fakeip-reconcile", iface, ndmsName, true, &s.fakeipACLv6NextAssert)
		}
	}

	// Re-add the pool routes ONLY on real drift (Fix B1): probe the v4 pool route
	// with the same fakeIPPoolRoutePresent seam GetStatus uses; an AddStaticRoute
	// fires only when the route is ABSENT. In steady state the route is present, so
	// this produces ZERO route POSTs per tick. Derive net/mask from the persisted
	// ranges exactly as Enable does (Masked first).
	var inet4Range, inet6Range string
	if st.FakeIP != nil {
		inet4Range, inet6Range = st.FakeIP.Inet4Range, st.FakeIP.Inet6Range
	}
	if s.deps.StaticRoutes != nil {
		if prefix, perr := netip.ParsePrefix(inet4Range); perr == nil {
			if poolNet4, poolMask4, derr := poolV4NetMask(inet4Range); derr == nil {
				// Probe v4 presence (same seam GetStatus uses); only re-add when absent.
				if !fakeIPPoolRoutePresent(iface, prefix.Masked()) {
					if e := s.deps.StaticRoutes.AddStaticRoute(ctx, StaticRouteSpec{
						Network: poolNet4, Mask: poolMask4, Interface: ndmsName, Comment: fakeIPPoolRouteComment,
					}); e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "re-add pool route v4: "+e.Error())
					} else {
						// Успешный drift-heal: маршрут пула пропадал (утечка
						// трафика мимо туннеля) и был восстановлен — событие,
						// а не рутинная проверка.
						s.appLog.Info("fakeip-reconcile", iface, "pool route v4 was absent, re-added (drift-heal)")
					}
				}
			} else {
				s.appLog.Warn("fakeip-reconcile", iface, "derive pool v4 mask: "+derr.Error())
			}
		} else if inet4Range != "" {
			s.appLog.Warn("fakeip-reconcile", iface, "parse pool v4 range: "+perr.Error())
		}

		// Пул v6 — СВОЯ проба (/proc/net/ipv6_route), как у v6-циклов CIDR ниже.
		// Прежде re-add v6 висел на сигнале отсутствия v4: маршруты ставятся
		// вместе на Enable, поэтому «v4 есть ⇒ v6 есть» считалось достаточной
		// v1-эвристикой. Она давала fail-OPEN там, где у v4 fail-closed: одиноко
		// пропавший fc00::/18 не лечился, пока стоит v4, и v6-трафик пула уходил
		// в WAN мимо туннеля. Steady state по-прежнему ноль POST'ов — проба
		// гейтит так же, как v4.
		if inet6Range != "" {
			if pfx6, perr6 := netip.ParsePrefix(inet6Range); perr6 != nil {
				s.appLog.Warn("fakeip-reconcile", iface, "parse pool v6 range: "+perr6.Error())
			} else if !fakeIPPoolRoute6Present(iface, pfx6.Masked()) {
				if e := s.deps.StaticRoutes.AddStaticRoute(ctx, StaticRouteSpec{
					V6: true, Network: inet6Range, Interface: ndmsName,
				}); e != nil {
					s.appLog.Warn("fakeip-reconcile", iface, "re-add pool route v6: "+e.Error())
				} else {
					s.appLog.Info("fakeip-reconcile", iface, "pool route v6 was absent, re-added (drift-heal)")
				}
			}
		}
	}

	// CIDR drift-heal (Tier-1 + Tier-2) shares a SINGLE config load+restore per tick.
	// Both tiers consume the same materialized config; loading it once avoids 2 disk
	// reads + 2 materializer passes per 30s tick (design §6 reconcile-cost). On a
	// load error BOTH tiers skip (best-effort, as before).
	if s.deps.StaticRoutes != nil {
		if cfg, cerr := s.loadFakeIPConfig(); cerr == nil {
			cfg = s.ruleSetMaterializer().restoreConfig(cfg)
			// Одно подтверждение tun на весь тик и только если маршрут нужен
			// (steady state — ноль чтений списка, F546). Отказ — одна строка
			// журнала на цикл, не на префикс.
			routes := s.cidrRoutes(ctx, ndmsName)

			// Маршруты tun — одним чтением /proc на тик, а не по чтению на каждый
			// CIDR (у декомпилированного .srs их сотни). Ошибка чтения — все
			// «нет», и Tier 1/2 переставят их: NDMS принимает повтор (fail-closed,
			// как у проб пула).
			onTun := map[netip.Prefix]bool{}
			if live, lerr := fakeIPTunRoutes(iface); lerr == nil {
				for _, p := range live {
					onTun[p.Masked()] = true
				}
			}
			absent := func(c string) bool {
				pfx, perr := netip.ParsePrefix(c)
				return perr == nil && !onTun[pfx.Masked()]
			}
			// Поставленный стоит: CIDR и в Tier 1, и в Tier 2 иначе ушёл бы дважды.
			installed := func(c string) {
				if pfx, perr := netip.ParsePrefix(c); perr == nil {
					onTun[pfx.Masked()] = true
				}
			}

			// Tier 1: re-assert specific CIDR routes (drift-heal, defense-in-depth).
			// Routes are NDMS-native and durable across reload; this backstops manual
			// removal / crash. Probe presence with the same seam the pool uses → zero
			// POSTs in steady state.
			dV4, dV6 := desiredTunCIDRs(cfg)
			for _, c := range dV4 {
				if absent(c) {
					rt, e := routes()
					if e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "cidr routes: "+e.Error())
						break
					}
					if e := s.addCIDRRoute(ctx, rt, ndmsName, c, false); e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "re-add cidr route "+c+": "+e.Error())
					} else {
						installed(c)
						s.appLog.Info("fakeip-reconcile", iface, "cidr route "+c+" was absent, re-added (drift-heal)")
					}
				}
			}
			// v6 CIDR routes are gated on a real v6 route-present probe (against
			// /proc/net/ipv6_route), exactly like the v4 loop. This re-adds only when
			// the route is ABSENT (zero steady-state POSTs) AND self-heals a v6-only
			// config (one with v6 CIDRs but no v4) — the old v4-drift heuristic never
			// gave such a config a heal signal.
			for _, c := range dV6 {
				if absent(c) {
					rt, e := routes()
					if e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "cidr routes: "+e.Error())
						break
					}
					if e := s.addCIDRRoute(ctx, rt, ndmsName, c, true); e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "re-add cidr route v6 "+c+": "+e.Error())
					} else {
						installed(c)
						s.appLog.Info("fakeip-reconcile", iface, "cidr route v6 "+c+" was absent, re-added (drift-heal)")
					}
				}
			}

			// Tier 2: remote rule-set CIDRs (network + decompile) — only reachable in the
			// periodic reconcile (the .srs may not be downloaded at edit time, so the
			// edit-time Tier-1 diff cannot see them). Best-effort: add any remote CIDR not
			// yet present. Снимает их тоже reconcile — ниже, по полному набору (F756):
			// diff при правке маршрутов remote-наборов не видит.
			// Потиковой сводки «remote cidrs: v4=N v6=M» здесь больше нет: она
			// писалась на КАЖДОМ 30-секундном тике при живых наборах и держалась
			// только на коалесценции журнала (F28). Логируем ФАКТ постановки
			// маршрутов, а не наличие набора (F29).
			//
			// Строка одна на тик, а не на префикс: remote-CIDR ставит ТОЛЬКО
			// reconcile (enable кладёт лишь desiredTunCIDRs), поэтому на первом
			// же тике после включения отсутствуют ВСЕ префиксы набора — у
			// декомпилированного .srs их сотни, и пер-префиксный Info выдавил
			// бы из кольцевого журнала всю прочую диагностику. По той же причине
			// не пишем «was absent, re-added»: для первичной установки это
			// неправда, а отличить её от лечения дрейфа тут нечем.
			rV4, rV6, remoteComplete := s.remoteTunCIDRs(ctx, cfg)
			// Сверх предела новые не ставятся; стоящие не снимаются — в
			// staleTunCIDRs ниже идёт полный набор. Строка на каждом тике
			// одна и та же: журнал складывает повторы в одну запись.
			add4, add6 := rV4, rV6
			if n := len(rV4) + len(rV6); n > maxRemoteCIDRRoutes {
				add4, add6 = nil, nil
				s.appLog.Warn("fakeip-reconcile", iface, fmt.Sprintf(
					"список подсетей слишком велик для FakeIP: %d, предел %d; новые маршруты по IP не ставятся",
					n, maxRemoteCIDRRoutes))
			}
			added := 0
			for _, c := range add4 {
				if absent(c) {
					rt, e := routes()
					if e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "remote cidr routes: "+e.Error())
						break
					}
					if e := s.addCIDRRoute(ctx, rt, ndmsName, c, false); e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "add remote cidr "+c+": "+e.Error())
					} else {
						installed(c)
						added++
					}
				}
			}
			// Remote v6 is gated on the same v6 route-present probe as Tier-1 v6 —
			// per-CIDR, re-add only when absent. This closes the prior limitation that
			// a remote set with v6 CIDRs but no v4 never self-healed its v6 routes.
			for _, c := range add6 {
				if absent(c) {
					rt, e := routes()
					if e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "remote cidr routes: "+e.Error())
						break
					}
					if e := s.addCIDRRoute(ctx, rt, ndmsName, c, true); e != nil {
						s.appLog.Warn("fakeip-reconcile", iface, "add remote cidr v6 "+c+": "+e.Error())
					} else {
						installed(c)
						added++
					}
				}
			}
			if added > 0 {
				s.appLog.Info("fakeip-reconcile", iface, fmt.Sprintf("remote cidr routes installed: %d", added))
			}

			// Лишнее на tun — снять (F756). Только по полному набору (недокачанный
			// remote-набор или непрочитанный локальный выглядели бы удалёнными), на
			// подтверждённом интерфейсе (probeErr: до сих пор drift-heal на ошибке
			// пробы лишь добавлял) и при известном пуле — 198.18.0.0/15 не private,
			// excludedAddr его не бережёт. Что снимать — под fakeipCfgMu по свежему
			// конфигу: правка, прошедшая, пока качались наборы, уже поставила свои
			// маршруты. Снимаем после отпускания: тысячи RCI-снятий под замком
			// держали бы правки слота минутами. Окно между ними узкое (правка,
			// вернувшая именно снимаемый префикс), и следующий тик вернёт маршрут.
			if remoteComplete && probeErr == nil && inet4Range != "" {
				p := s.resolveFakeIPParams(sr)
				var stale []netip.Prefix
				s.fakeipCfgMu.Lock()
				live, lerr := fakeIPTunRoutes(iface)
				fresh, ferr := s.loadFakeIPConfig()
				if lerr == nil && ferr == nil {
					fresh = s.ruleSetMaterializer().restoreConfig(fresh)
					if !restoreFailedAny(fresh) {
						fV4, fV6 := desiredTunCIDRs(fresh)
						stale = staleTunCIDRs(live, prefixSet(
							[]string{inet4Range, inet6Range, p.TunAddr4, p.TunAddr6}, fV4, fV6, rV4, rV6))
					}
				}
				s.fakeipCfgMu.Unlock()
				if lerr != nil {
					s.appLog.Warn("fakeip-reconcile", iface, "list tun routes: "+lerr.Error())
				}
				s.removeStaleTunCIDRRoutes(ctx, routes, iface, ndmsName, stale)
			}
		}
	}

	// Ingress-заворот (issue #678): и drift-heal после сброса firewall NDMS, и
	// применение смены состава ingress-интерфейсов — UpdateSettings завершается
	// Reconcile'ом, поэтому галка у сервера отрабатывает сразу, а не через тик.
	s.ensureFakeIPIngress(ctx, s.fakeIPIngressSpecFor(ctx, st, sr))

	s.healFakeIPSecurityLevel(ctx, iface, ndmsName)

	// Source-preserve (#1160): при `ip nat` сегмента sing-box видит вместо
	// клиента адрес tun, и source_ip_cidr не срабатывает. Механизм общий с
	// policy-tun; применение — только здесь: UpdateSettings и так завершается
	// Reconcile'ом, а enable не должен менять NAT до готовности режима.
	s.restoreRevokedPolicyTunNAT(ctx, sr, st, iface)
	s.reconcilePolicyTunNAT(ctx, sr, st, iface)

	return nil
}

// healFakeIPSecurityLevel переводит tun прежних версий на fakeIPTunSecurityLevel:
// enable на живом интерфейсе не доходит до provisionOpkgTun, а без этого LAN
// остался бы отрезан от tun. Решение — по свежему чтению: кэш running-config
// не видит правку мимо нас. Конфиг молчит или блока нет — ничего не шлём.
func (s *ServiceImpl) healFakeIPSecurityLevel(ctx context.Context, iface, ndmsName string) {
	if s.deps.RunningConfig == nil || s.deps.OpkgTun == nil {
		return
	}
	const stale = "security-level private"
	lines, err := s.deps.RunningConfig.Lines(ctx)
	if err != nil || !ifaceBlockHas(lines, ndmsName, stale) {
		return
	}
	if lines, err = s.deps.RunningConfig.Fetch(ctx); err != nil || !ifaceBlockHas(lines, ndmsName, stale) {
		return
	}
	if e := s.deps.OpkgTun.SetSecurityLevel(ctx, ndmsName, fakeIPTunSecurityLevel); e != nil {
		s.appLog.Warn("fakeip-reconcile", iface, "security-level: "+e.Error())
		return
	}
	s.appLog.Info("fakeip-reconcile", iface, "tun переведён на security-level "+fakeIPTunSecurityLevel)
}
