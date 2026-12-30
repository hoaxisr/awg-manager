// Форма карточки туннеля ядра: запись → поля, поля → тело `PUT`, свежая запись поверх ввода.
// Значения — только простые (строки, числа, флаги): поле сравнивается с пришедшим одним `!==`.
import type { CheckSettings, Tunnel, TunnelEdit, WanEntry, WanRef } from '$lib/api/tunnels';
import type { DropdownOption } from '$lib/components/ui';
import { m } from '$lib/i18n';
import { editTunnelSchema, listOf } from '$lib/schemas/tunnel';

export function formOf(t: Tunnel) {
	const { addresses, mtu, dns, awg } = t.interface;
	const c = t.check.settings;
	return {
		name: t.name,
		defaultRoute: t.defaultRoute,
		wan: wanValue(t.wan),
		ipv4: addresses.filter((a) => !a.includes(':')).join(', '),
		ipv6: addresses.filter((a) => a.includes(':')).join(', '),
		mtu,
		dns: dns.join(', '),
		/** Из ядра не приходит: пусто — прежний. */
		privateKey: '',
		endpoint: t.peer.endpoint,
		allowedIPs: t.peer.allowedIps.join(', '),
		persistentKeepalive: t.peer.persistentKeepalive ?? '',
		presharedKey: '',
		pskRemove: false,
		jc: awg.jc,
		jmin: awg.jmin,
		jmax: awg.jmax,
		s1: awg.s1,
		s2: awg.s2,
		s3: awg.s3,
		s4: awg.s4,
		h1: awg.h1,
		h2: awg.h2,
		h3: awg.h3,
		h4: awg.h4,
		i1: awg.i1 ?? '',
		i2: awg.i2 ?? '',
		i3: awg.i3 ?? '',
		i4: awg.i4 ?? '',
		i5: awg.i5 ?? '',
		headerProtectionKey: awg.headerProtectionKey ?? '',
		contentPaddingAddition: awg.contentPaddingAddition ?? '',
		rekeyAfterTime: awg.rekeyAfterTime ?? '',
		rekeyTimeout: awg.rekeyTimeout ?? '',
		rejectAfterTime: awg.rejectAfterTime ?? '',
		keepaliveTimeout: awg.keepaliveTimeout ?? '',
		maxHandshakeAttempts: awg.maxHandshakeAttempts ?? '',
		// Только из импортированного .conf, здесь не правятся.
		randomTrailers: awg.randomTrailers ?? false,
		disableCookies: awg.disableCookies ?? false,
		checkEnabled: c.enabled,
		checkMethod: c.method,
		checkTarget: c.target,
		checkInterval: c.intervalSec,
		checkThreshold: c.failThreshold,
		excludeColos: c.excludeColos.join(', '),
	};
}

/** Числовое поле: пустое — `null`, как у `bind:value` на `type="number"`. */
export const numberOf = (v: string) => (v === '' ? null : Number(v)) as number;

export type TunnelForm = ReturnType<typeof formOf>;
export type TunnelFormErrors = Partial<Record<string, string[]>>;

type Key = keyof TunnelForm;

const AWG_NUMBERS = ['jc', 'jmin', 'jmax', 's1', 's2', 's3', 's4'] as const;
const AWG_TEXTS = ['h1', 'h2', 'h3', 'h4'] as const;
/** Пустые в запись не пишутся. */
const AWG_OPTIONAL = [
	'i1',
	'i2',
	'i3',
	'i4',
	'i5',
	'headerProtectionKey',
	'contentPaddingAddition',
	'rekeyAfterTime',
	'rekeyTimeout',
	'rejectAfterTime',
	'keepaliveTimeout',
	'maxHandshakeAttempts',
] as const;
const INTERFACE: Key[] = ['ipv4', 'ipv6', 'mtu', 'dns', 'privateKey', ...AWG_NUMBERS, ...AWG_TEXTS, ...AWG_OPTIONAL];
const PEER: Key[] = ['endpoint', 'allowedIPs', 'persistentKeepalive', 'presharedKey', 'pskRemove'];

export const wanValue = (w: WanRef) => (w === 'auto' ? 'auto' : 'iface' in w ? `iface:${w.iface}` : `tunnel:${w.tunnel}`);

export function wanRef(v: string): WanRef {
	const id = v.slice(v.indexOf(':') + 1);
	if (v.startsWith('iface:')) return { iface: id };
	return v.startsWith('tunnel:') ? { tunnel: id } : 'auto';
}

/** Через что вести туннель: «авто», подключения роутера и туннели. Значения — для `wanRef`. */
export function wanOptions(wans: WanEntry[], parents: { id: string; name: string }[]): DropdownOption[] {
	return [
		{ value: 'auto', label: m.tunnel_detail_isp_auto() },
		...wans.map((w) => ({
			value: `iface:${w.id}`,
			label: w.up ? `${w.label} (${w.id})` : m.tunnel_detail_isp_down({ label: w.label, name: w.id }),
		})),
		...parents.map((t) => ({ value: `tunnel:${t.id}`, label: t.name, group: m.tunnel_detail_isp_via_tunnel_group() })),
	];
}

export function isDirty<T extends object>(form: T, base: T): boolean {
	return (Object.keys(base) as (keyof T)[]).some((k) => form[k] !== base[k]);
}

/** Пришла свежая запись: тронутые поля остаются за человеком, прочие обновляются. */
export function mergeForm<T extends object>(form: T, base: T, next: T): void {
	for (const k of Object.keys(next) as (keyof T)[]) {
		if (form[k] === base[k]) form[k] = next[k];
		base[k] = next[k];
	}
}

/** Только изменённое: имя не должно тянуть за собой интерфейс (R074 — правка не включает туннель). */
export function editBody(form: TunnelForm, base: TunnelForm, t: Tunnel): TunnelEdit {
	const changed = (...keys: Key[]) => keys.some((k) => form[k] !== base[k]);
	const body: TunnelEdit = {};
	if (changed('name')) body.name = form.name;
	if (changed('defaultRoute')) body.defaultRoute = form.defaultRoute;
	if (changed('wan')) body.wan = wanRef(form.wan);
	if (changed(...INTERFACE)) {
		const awg = { ...t.interface.awg };
		for (const k of AWG_NUMBERS) awg[k] = Number(form[k]) || 0;
		for (const k of AWG_TEXTS) awg[k] = form[k];
		for (const k of AWG_OPTIONAL) awg[k] = form[k] || undefined;
		const privateKey = form.privateKey.trim();
		body.interface = {
			addresses: [...listOf(form.ipv4), ...listOf(form.ipv6)],
			mtu: Number(form.mtu),
			dns: listOf(form.dns),
			awg,
			...(privateKey && { privateKey }),
		};
	}
	if (changed(...PEER)) {
		const keepalive = form.persistentKeepalive.trim();
		const psk = form.presharedKey.trim();
		body.peer = {
			publicKey: t.peer.publicKey,
			endpoint: form.endpoint.trim(),
			allowedIps: listOf(form.allowedIPs),
			...(keepalive && { persistentKeepalive: keepalive }),
			...(form.pskRemove ? { presharedKey: '' } : psk && { presharedKey: psk }),
		};
	}
	const check: Partial<CheckSettings> = {};
	if (changed('checkEnabled')) check.enabled = form.checkEnabled;
	if (changed('checkMethod')) check.method = form.checkMethod;
	if (changed('checkTarget')) check.target = form.checkTarget.trim();
	if (changed('checkInterval')) check.intervalSec = Number(form.checkInterval);
	if (changed('checkThreshold')) check.failThreshold = Number(form.checkThreshold);
	if (changed('excludeColos')) check.excludeColos = listOf(form.excludeColos.toUpperCase());
	if (Object.keys(check).length) body.check = check;
	return body;
}

/** Поля, от которых зависит проверка чужого поля: ошибка появляется и от их правки. */
const DEPENDS: Record<string, Key[]> = {
	headerProtectionKey: ['headerProtectionKey', 's1', 's2', 's3', 's4'],
	i1: ['i1', 'i2', 'i3', 'i4', 'i5'],
};

/** Ошибки тронутых полей: пришедшее с туннелем сохранять не мешает. */
export function formErrors(form: TunnelForm, base: TunnelForm): TunnelFormErrors {
	const result = editTunnelSchema.safeParse(form);
	if (result.success) return {};
	const errors: TunnelFormErrors = {};
	for (const issue of result.error.issues) {
		const field = String(issue.path[0]) as Key;
		if (!(DEPENDS[field] ?? [field]).some((f) => form[f] !== base[f])) continue;
		(errors[field] ??= []).push(issue.message);
	}
	return errors;
}

export type CardTab = 'basic' | 'obfuscation' | 'routing' | 'check';

const BASIC = new Set(['name', 'ipv4', 'ipv6', 'mtu', 'dns', 'privateKey', 'endpoint', 'allowedIPs', 'persistentKeepalive', 'presharedKey']);
const CHECK = new Set(['checkTarget', 'checkInterval', 'checkThreshold', 'excludeColos']);

/** Вкладка, на которой видна первая ошибка. */
export function errorTab(errors: TunnelFormErrors): CardTab {
	const fields = Object.keys(errors);
	if (fields.some((f) => BASIC.has(f))) return 'basic';
	return fields.every((f) => CHECK.has(f)) ? 'check' : 'obfuscation';
}

/** Сам туннель и все, кто идёт через него: выбрать их подключением — замкнуть цепочку. */
function selfAndChildren(list: Tunnel[], id: string): Set<string> {
	const out = new Set([id]);
	// Список растёт внутри обхода: дети детей попадают следующими шагами.
	for (const parent of out) {
		for (const t of list) if (wanValue(t.wan) === `tunnel:${parent}`) out.add(t.id);
	}
	return out;
}

/** Туннели, через которые можно вести `t`. У `nativewg` — только `nativewg`: другого ядро не примет. */
export function parentsFor(list: Tunnel[], t: Tunnel): Tunnel[] {
	const excluded = selfAndChildren(list, t.id);
	return list.filter((p) => !excluded.has(p.id) && (t.backend !== 'nativewg' || p.backend === 'nativewg'));
}
