// «Для кого» из ответов fircd: устройства, политики и выбор группы.
import { normalized, type Audience, type AudienceDevice, type AudiencePolicy } from '$lib/utils/audience';
import type { DeviceSelector, Hosts, Policy } from './groupTypes';

export function devicesOf({ hosts, peers = [] }: Hosts): AudienceDevice[] {
	return [
		...hosts.map((h) => ({ key: h.mac || h.ip, name: h.name, address: h.ip, online: h.active })),
		// На связи ли клиент VPN, fircd не говорит: «не в сети» было бы выдумкой.
		...peers.map((p) => ({ key: p.ip, name: p.name, address: p.ip, online: true })),
	];
}

export const policiesOf = (policies: Policy[]): AudiencePolicy[] =>
	policies.map((p) => ({ name: p.name, title: p.description || p.name, count: p.devices }));

/** `fircd` умеет и «только эти» с исключениями: тогда исключения — в `except`. */
export function audienceOf({ allow = [], deny = [] }: DeviceSelector = {}): { value: Audience; except: string[] } {
	if (allow.length) return { value: { mode: 'only', entries: allow }, except: deny };
	return { value: { mode: deny.length ? 'except' : 'all', entries: deny }, except: [] };
}

/** Обратно: исключения при «только эти» правка из панели не держит. */
export function selectorOf({ mode, entries }: Audience): DeviceSelector {
	if (mode === 'only') return { allow: entries };
	return mode === 'except' ? { deny: entries } : {};
}

/** «Готово» без перемен не должно ничего писать. */
export const sameAudience = (a: Audience, b: Audience) => a.mode === b.mode && a.entries.join() === normalized(b.entries).join();
