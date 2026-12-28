// «Для кого»: устройства, адреса, подсети и политики доступа.
import { m } from '$lib/i18n';
import { isNet } from './cidr';

export interface Audience {
	mode: 'all' | 'only' | 'except';
	/** Как их хранит движок: `mac:…`, `policy:…`, адрес или подсеть. У `all` — пусто. */
	entries: string[];
}

export interface AudienceDevice {
	/** То, чем устройство записывают: MAC или адрес. */
	key: string;
	name: string;
	address: string;
	online: boolean;
}

export interface AudiencePolicy {
	name: string;
	/** Имя, которое видит пользователь. */
	title: string;
	/** Сколько в ней устройств. */
	count: number;
}

const MAC = 'mac:';
const POLICY = 'policy:';

/** Введённое или сохранённое; `value` — в том виде, в каком хранится. */
export function parseEntry(text: string): { kind: 'ip' | 'cidr' | 'mac' | 'policy'; value: string } | null {
	const entry = text.trim();
	if (entry.startsWith(POLICY)) return /^\S/.test(entry.slice(POLICY.length)) ? { kind: 'policy', value: entry } : null;
	const mac = macOf(entry.replace(/^mac:/i, ''));
	if (mac) return { kind: 'mac', value: MAC + mac };
	return isNet(entry) ? { kind: entry.includes('/') ? 'cidr' : 'ip', value: entry } : null;
}

function macOf(text: string): string | null {
	const mac = text.toLowerCase().replaceAll('-', ':');
	return /^[\da-f]{2}([:-])(?:[\da-f]{2}\1){4}[\da-f]{2}$/i.test(text) && mac !== '00:00:00:00:00:00' ? mac : null;
}

/** Одинаковые записи — одной строкой; непонятная остаётся как есть. */
export function normalized(entries: string[]): string[] {
	return [...new Set(entries.map((e) => parseEntry(e)?.value ?? e))];
}

export function entryOfDevice(d: AudienceDevice): string {
	return parseEntry(d.key)?.value ?? d.key;
}

export const entryOfPolicy = (p: AudiencePolicy) => POLICY + p.name;

/** Политика, которую называет запись: движок узнаёт её и по видимому имени, и оно главнее. */
export function policyOf(entry: string, policies: AudiencePolicy[]): AudiencePolicy | undefined {
	if (!entry.startsWith(POLICY)) return undefined;
	const key = entry.slice(POLICY.length);
	return policies.find((p) => p.title === key) ?? policies.find((p) => p.name === key);
}

export const deviceName = (d: AudienceDevice) => d.name || d.address || d.key;

/** Как запись называть пользователю. */
export function entryName(entry: string, devices: AudienceDevice[], policies: AudiencePolicy[] = []): string {
	const device = devices.find((d) => entryOfDevice(d) === entry);
	if (device) return deviceName(device);
	if (entry.startsWith(POLICY)) return m.audience_policy({ name: policyOf(entry, policies)?.title ?? entry.slice(POLICY.length) });
	return entry.replace(MAC, '');
}

/** «Все устройства, кроме двух» и их имена. Подсеть и политика — не одно устройство: с ними только счёт выбранного. */
export function summary(value: Audience, devices: AudienceDevice[], policies: AudiencePolicy[] = []): { title: string; names: string[] } {
	const entries = normalized(value.entries);
	const count = entries.length;
	if (value.mode === 'all' || count === 0) return { title: m.audience_every(), names: [] };
	const single = entries.every((e) => ['mac', 'ip'].includes(parseEntry(e)?.kind ?? ''));
	const [counted, mixed] =
		value.mode === 'only' ? [m.audience_only_count, m.audience_only_mixed] : [m.audience_except_count, m.audience_except_mixed];
	return { title: (single ? counted : mixed)({ count }), names: entries.map((e) => entryName(e, devices, policies)) };
}

/** Подходит ли устройство под поиск; MAC можно искать и через дефис. */
export function matches(d: AudienceDevice, search: string): boolean {
	const word = search.trim().toLowerCase();
	return [d.name, d.address].some((x) => x.toLowerCase().includes(word)) || d.key.toLowerCase().includes(word.replaceAll('-', ':'));
}
