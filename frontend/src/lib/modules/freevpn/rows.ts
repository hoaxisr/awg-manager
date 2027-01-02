// Строка подключения: снимок модуля и ядра о туннеле, который создала эта страница. Без Svelte и запросов.
import { formatLocale, m } from '$lib/i18n';
import { formatDate } from '$lib/utils/format';
import type {
	AutoswapRow,
	AwgParams,
	CoreTunnel,
	FreevpnState,
	PublicWarpAccount,
	TargetMode,
	TunnelCheck,
	TunnelMasking,
	TunnelStatus,
	TunnelTarget,
} from './api';

/** Название VPN в текстах. */
export type Vpn = 'WARP' | 'ProtonVPN';

export interface VpnRow {
	vpn: Vpn;
	id: string;
	name: string;
	mode: TargetMode;
	endpoint: string;
	/** Код площадки у WARP, английское название города у ProtonVPN. */
	colo: string;
	/** Страна, если город её не называет: ISO 3166-1. */
	country?: string;
	addressV4: string;
	enabled: boolean;
	status: TunnelStatus;
	reason: string;
	stale: boolean;
	/** Секунды Unix; `null` — рукопожатия не было. */
	handshake: number | null;
	rx: number;
	tx: number;
	/** Нет — ядро о туннеле ещё не ответило. */
	check: TunnelCheck | null;
	/** Нет — модуль свои туннели ещё не прочитал. */
	auto: AutoswapRow | null;
}

export interface WarpRow extends VpnRow {
	account: PublicWarpAccount | null;
	/** Туннель добавил пользователь: своего аккаунта у такого подключения нет. */
	adopted: boolean;
	/** Аккаунт свой, а не основной: действия страницы над аккаунтом его не касаются. */
	ownAccount: boolean;
	/** У подключения своя маскировка, а не подобранная и не та, что в настройках: смена сервера её сотрёт. */
	ownMasking: boolean;
	/** Нынешняя маскировка туннеля; нет — модуль о ней не сказал. */
	masking?: TunnelMasking;
}

/** Нет туннеля в ответе ядра — строка остаётся, без рукопожатия и счётчиков. */
export function vpnRow(vpn: Vpn, t: TunnelTarget, core: CoreTunnel[], state: FreevpnState): VpnRow {
	const c = core.find((x) => x.id === t.id);
	const { reason, stale } = c ?? t;
	return {
		vpn,
		id: t.id,
		name: t.name,
		mode: t.mode,
		endpoint: t.endpoint,
		colo: t.colo ?? '',
		addressV4: t.addressV4 ?? '',
		enabled: c?.enabled ?? (t.state !== 'stopped' && t.state !== 'external'),
		status: t.status,
		reason: reason ?? '',
		stale,
		handshake: c?.handshake ?? null,
		rx: c?.rx ?? 0,
		tx: c?.tx ?? 0,
		check: c?.check ?? null,
		auto: state.autoswap.find((a) => a.tunnelId === t.id) ?? null,
	};
}

const SIGNATURE = ['i1', 'i2', 'i3', 'i4', 'i5', 'contentPadding'] as const;

function sameMasking(a: AwgParams, b: AwgParams): boolean {
	return (
		a.signatureProfile === b.signatureProfile &&
		a.jc === b.jc &&
		// При jc = 0 размеры не действуют: модуль пишет в туннель нули.
		(a.jc === 0 || (a.jmin === b.jmin && a.jmax === b.jmax)) &&
		a.timingJitter === b.timingJitter &&
		a.randomTrailers === b.randomTrailers &&
		a.disableCookies === b.disableCookies &&
		SIGNATURE.every((k) => (a[k] ?? '') === (b[k] ?? ''))
	);
}

/** Свои туннели WARP. */
export function warpRows(
	targets: TunnelTarget[],
	core: CoreTunnel[],
	state: FreevpnState,
	masking: TunnelMasking[],
): WarpRow[] {
	const main = state.account;
	return targets
		.filter((t) => t.owned && t.isWarp)
		.map((t) => {
			// Запись есть у каждого туннеля модуля; основной аккаунт узнаётся по ключу.
			const recorded = state.tunnelAccounts.find((a) => a.tunnelId === t.id)?.account;
			const adopted = t.adopted === true;
			const ownAccount = !adopted && recorded !== undefined && recorded.publicKey !== main?.publicKey;
			const mask = masking.find((x) => x.id === t.id);
			return {
				...vpnRow('WARP', t, core, state),
				account: adopted ? null : ownAccount ? recorded : main,
				adopted,
				ownAccount,
				masking: mask,
				ownMasking: mask !== undefined && !mask.generated && !sameMasking(mask.awg, state.config.awg),
			};
		});
}

/** WARP, добавленный не этой страницей: его сервер она не меняет, пока её не попросят. */
export function foreignWarp(targets: TunnelTarget[]): TunnelTarget[] {
	return targets.filter((t) => t.isWarp && !t.owned && !t.isProton);
}

/** Строка «Тариф»; без аккаунта — пусто. */
export function planText(account: PublicWarpAccount | null | undefined): string {
	if (!account) return '';
	if (account.licenseUnverified) return m.m_freevpn_plan_unverified();
	return account.warpPlus ? 'WARP+' : m.m_freevpn_plan_free();
}

/** «21 декабря 2026 г.» */
export const longDate = (unix: number) => new Date(unix * 1000).toLocaleDateString(formatLocale(), { dateStyle: 'long' });

/** Проверка выключена вместе с подключением или сама: её прежние итоги — не о нынешнем. */
export function unchecked(row: VpnRow): boolean {
	return !row.enabled || row.check?.state === 'off';
}

/** Время последней связи; год — только если он не текущий. */
export function contactText(handshake: number | null): string {
	if (handshake === null) return m.m_freevpn_no_contact();
	const at = new Date(handshake * 1000);
	if (at.getFullYear() === new Date().getFullYear()) return formatDate(at.toISOString());
	return at.toLocaleString(formatLocale(), {
		year: 'numeric',
		month: '2-digit',
		day: '2-digit',
		hour: '2-digit',
		minute: '2-digit',
		second: '2-digit',
	});
}
