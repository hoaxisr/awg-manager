// Чистые функции раздела ProtonVPN: строки, отбор серверов, что сказать о ключе. Без Svelte и запросов.
import { m } from '$lib/i18n';
import type { WanEntry, WanRef } from '$lib/api/tunnels';
import type { AddressHolder, CoreTunnel, FreevpnState, ScanRoute, TunnelTarget } from './api';
import { errorText } from './errors';
import { countryLabel, placeLabel } from './places';
import type { ProtonAccount, ProtonServer } from './protonApi';
import { longDate, vpnRow, type VpnRow } from './rows';

/** Его Proton даёт всем подключениям, другого не бывает. */
export const PROTON_ADDRESS = '10.2.0.2';

export function protonRows(targets: TunnelTarget[], core: CoreTunnel[], state: FreevpnState): VpnRow[] {
	return targets
		.filter((t) => t.owned && t.isProton)
		.map((t) => ({
			...vpnRow('ProtonVPN', t, core, state),
			country: state.proton?.servers.find((s) => s.endpoint === t.endpoint)?.country,
		}));
}

export const serverPlaceLabel = (s: ProtonServer, locale: string) => placeLabel(s.city ?? '', locale, s.country);

/** Страны списка по алфавиту, с числом серверов. */
export function serverCountries(servers: ProtonServer[], locale: string): { code: string; label: string }[] {
	const count = new Map<string, number>();
	for (const { country } of servers) count.set(country, (count.get(country) ?? 0) + 1);
	return [...count]
		.map(([code, n]) => ({ code, label: `${countryLabel(code, locale)} (${n})` }))
		.sort((a, b) => a.label.localeCompare(b.label, locale));
}

/** Порядок — модуля. Ищем по имени, городу и стране — и по-английски тоже. */
export function findServers(servers: ProtonServer[], query: string, country: string, locale: string): ProtonServer[] {
	const words = query.trim().toLocaleLowerCase();
	return servers.filter((s) => {
		if (country && s.country !== country) return false;
		return [s.name, s.city ?? '', serverPlaceLabel(s, locale)].some((t) => t.toLocaleLowerCase().includes(words));
	});
}

/** В файлах `.conf` загрузки нет: у таких серверов она нулевая. */
export const loadsKnown = (servers: ProtonServer[]): boolean => servers.some((s) => s.load > 0);

/** Кем занят адрес ProtonVPN: имя пусто — неизвестно, `tunnelId` — у туннеля панели; `null` — свободен. */
export function addressTaken(used: string[], by: AddressHolder[]): { name: string; tunnelId?: string } | null {
	const holder = by.find((h) => h.address === PROTON_ADDRESS);
	return holder ?? (used.includes(PROTON_ADDRESS) ? { name: '' } : null);
}

/** Туннели, через которые можно подключить ProtonVPN сразу: другого модуль при создании не примет. */
export function parentTunnels(targets: TunnelTarget[]): TunnelTarget[] {
	return targets.filter((t) => t.owned && t.mode === 'native' && !t.isProton);
}

/** Имя подключения, через которое идёт туннель. */
export function wanLabel(wan: WanRef, wans: WanEntry[], tunnels: CoreTunnel[]): string {
	if (wan === 'auto') return m.tunnel_detail_isp_auto();
	if ('iface' in wan) return wans.find((w) => w.id === wan.iface)?.label ?? wan.iface;
	return tunnels.find((t) => t.id === wan.tunnel)?.name ?? wan.tunnel;
}

/** Через что войти, когда путь `tried` закрыт: первый рабочий туннель, кроме него. */
export const detour = (routes: ScanRoute[], tried: string): string => routes.find((r) => r.kind !== 'wan' && r.up && r.name !== tried)?.name ?? '';

/** Туннель, через который идут запросы; у основного и прочих подключений роутера его нет. */
export const tunnelRoute = (routes: ScanRoute[], ifname: string): ScanRoute | undefined => routes.find((r) => r.name === ifname && r.kind !== 'wan');

/** Отказы, при которых другой путь может помочь. */
const BLOCKED = ['freevpn.proton_spoofed', 'freevpn.proton_upstream_error', 'freevpn.scan_route_unavailable'];
export const pathMatters = (code: string) => BLOCKED.includes(code);

/** Вставленный текст — по одному `.conf` на сервер; без `[Interface]` уходит как есть: ответит модуль. */
export function splitConfs(text: string): string[] {
	const parts = text.split(/^(?=[ \t]*\[Interface\])/im).filter((p) => /\[Interface\]/i.test(p));
	return (parts.length > 0 ? parts : [text]).map((p) => p.trim()).filter(Boolean);
}

export interface KeyNotice {
	tone: 'warn' | 'error';
	title: string;
	text: string;
	/** Чем помочь: `import` — загрузить файлы заново. */
	fix: 'rekey' | 'refresh' | 'import' | null;
	/** Прямой путь к Proton закрыт: предложить туннель для запросов. */
	detour: boolean;
}

type KeyErrors = Pick<FreevpnState, 'protonErrorCode' | 'protonErrorCause' | 'protonMoveErrorCode'>;

/** Что не так с ключом и списком; `null` — всё в порядке. Первым — то, что мешает связи. `tunneled` — запросы к Proton идут через туннель. */
export function keyNotice(p: ProtonAccount, s: KeyErrors, tunneled: boolean): KeyNotice | null {
	const code = s.protonErrorCode;
	const custom = p.source === 'custom';
	const detour = s.protonErrorCause === 'freevpn.proton_spoofed';
	// Туннель могли выбрать уже после отказа: что закрыт и он, утверждать нельзя.
	const spoofed = tunneled ? m.m_freevpn_proton_cause_spoofed_tunnel : m.m_freevpn_proton_cause_spoofed;
	const cause = detour ? spoofed() : s.protonErrorCause ? errorText(s.protonErrorCause) : '';
	const withCause = (text: string) => [cause, text].filter(Boolean).join(' ');
	if (p.needKey || code === 'freevpn.proton_need_key' || p.expired) {
		return {
			tone: 'error',
			title: p.expired && p.certExpiresUnix ? m.m_freevpn_proton_key_expired({ date: longDate(p.certExpiresUnix) }) : m.m_freevpn_proton_key_dead(),
			text: withCause(custom ? m.m_freevpn_proton_key_dead_custom() : m.m_freevpn_proton_key_dead_text()),
			fix: custom ? 'import' : 'rekey',
			detour,
		};
	}
	const refresh = p.hasSession ? 'refresh' : null;
	if (p.oldKeys) {
		const why = s.protonMoveErrorCode;
		return {
			tone: 'warn',
			title: why ? m.m_freevpn_proton_move_failed() : m.m_freevpn_proton_moving(),
			text: why ? withCause(errorText(why)) : m.m_freevpn_proton_moving_text(),
			fix: why ? refresh : null,
			detour: detour && why !== undefined,
		};
	}
	if (code === 'freevpn.proton_renew_failed') {
		return { tone: 'warn', title: m.m_freevpn_err_proton_renew_failed(), text: withCause(m.m_freevpn_proton_renew_text({ date: longDate(p.certExpiresUnix) })), fix: refresh, detour };
	}
	if (code) return { tone: 'warn', title: errorText(code), text: cause, fix: refresh, detour };
	if (p.servers.length === 0) return { tone: 'warn', title: m.m_freevpn_proton_no_servers(), text: '', fix: custom ? 'import' : refresh, detour };
	return null;
}
