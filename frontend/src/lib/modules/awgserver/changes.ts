// Черновик настроек сервера: запись → поля, поля → тело `PUT`, и какие правки ломают выданные файлы (B15).
import { isIPv4 } from '$lib/utils/cidr';
import { listOf } from '$lib/schemas/tunnel';
import type { ServerSettings, ServerView } from './types';

/** Числа маскировки; прочие её поля — строки и два флага 3.1. */
const NUMBERS = ['qlen', 'jc', 'jmin', 'jmax', 's1', 's2', 's3', 's4'] as const;
const TEXTS = [
	'h1',
	'h2',
	'h3',
	'h4',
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
const FLAGS = ['randomTrailers', 'disableCookies'] as const;

export type AscForm = Record<(typeof NUMBERS)[number], number> &
	Record<(typeof TEXTS)[number], string> &
	Record<(typeof FLAGS)[number], boolean>;

/** Поля маскировки из ответа модуля: пропущенное в JSON — пустое. */
export function ascForm(asc: ServerView['asc']): AscForm {
	return Object.fromEntries([
		...NUMBERS.map((k) => [k, asc[k] ?? 0]),
		...TEXTS.map((k) => [k, asc[k] ?? '']),
		...FLAGS.map((k) => [k, asc[k] ?? false]),
	]) as AscForm;
}

export function formOf(server: ServerView) {
	return {
		...ascForm(server.asc),
		name: server.name,
		net: `${server.address}/${server.prefix}`,
		port: String(server.port),
		mtu: String(server.mtu),
		endpointHost: server.endpointHost ?? '',
		/** DNS клиентам — роутер (список пуст) или свои адреса. */
		dnsOwn: server.dns.length > 0,
		dns: server.dns.join(', '),
		nat: server.nat,
		/** Строкой: поле черновика сравнивается одним `!==`. */
		segments: server.lanSegments.join(' '),
		clientsAccess: server.clientsAccess,
		policy: server.policy ?? '',
	};
}

export type ServerForm = ReturnType<typeof formOf>;

/** «10.8.0.1/24» — адрес и префикс; не разобрать — `null`. */
export function parseNet(text: string): { address: string; prefix: number } | null {
	const [address, prefix, rest] = text.trim().split('/');
	return rest === undefined && isIPv4(address) && /^\d{1,2}$/.test(prefix ?? '') ? { address, prefix: Number(prefix) } : null;
}

export const segmentsOf = (text: string) => text.split(' ').filter(Boolean);

/** Раздел целиком; `null` — адрес сервера не разобран, слать нечего. */
export function settingsOf(form: ServerForm): ServerSettings | null {
	const net = parseNet(form.net);
	if (!net) return null;
	const asc = Object.fromEntries([
		...NUMBERS.map((k) => [k, Number(form[k]) || 0]),
		...[...TEXTS, ...FLAGS].map((k) => [k, form[k]]),
	]);
	const host = form.endpointHost.trim();
	return {
		name: form.name.trim(),
		...net,
		port: Number(form.port),
		mtu: Number(form.mtu),
		asc,
		...(host && { endpointHost: host }),
		dns: form.dnsOwn ? listOf(form.dns) : [],
		nat: form.nat,
		lanSegments: segmentsOf(form.segments),
		clientsAccess: form.clientsAccess,
		...(form.policy && { policy: form.policy }),
	};
}

export type Breaking = 'port' | 'address' | 'asc';

/** После каких правок выданные `.conf` не работают. */
export function breaking(server: ServerView, next: ServerSettings): Breaking[] {
	const was = ascForm(server.asc);
	const now = ascForm(next.asc);
	const fields: Breaking[] = [];
	if (next.port !== server.port) fields.push('port');
	if (next.address !== server.address || next.prefix !== server.prefix) fields.push('address');
	// Пустой ключ — прежний (B14): в ответе модуля его тоже нет.
	if ((Object.keys(was) as (keyof AscForm)[]).some((k) => was[k] !== now[k])) fields.push('asc');
	return fields;
}
