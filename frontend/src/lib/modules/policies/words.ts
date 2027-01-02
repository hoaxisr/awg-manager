// Как называть устройства, подключения и политики человеку.
import type { StatusDotVariant } from '$lib/components/ui/StatusDot.svelte';
import { locale, m } from '$lib/i18n';
import type { Connection, Device, Exit, Policy, State } from './types';

export const deviceTitle = (state: State, mac: string) => state.devices.find((d) => d.mac === mac)?.name || mac;

/** Что под именем устройства: адрес или «не в сети» (список не прочитан — неизвестно), затем уточнения. */
export function deviceNote(state: State, d: Device, ...more: string[]): string {
	const offline = state.devicesReason ? '' : m.m_policies_offline();
	return [d.online ? d.address : offline, ...more].filter(Boolean).join(' · ');
}

export const policyTitle = (state: State, name: string) => state.policies.find((p) => p.name === name)?.title ?? name;

export const connectionOf = (state: State, id: string) => state.connections.find((c) => c.interface === id);
export const exitTitle = (state: State, id: string) => connectionOf(state, id)?.title || id;

export function exitDot(c: Connection | undefined, held: boolean): StatusDotVariant {
	if (held) return 'error';
	if (c?.up) return 'success';
	return c?.owner.kind === 'module' ? 'error' : 'muted';
}

/** Подпись выхода в политике. */
export function exitNote(c: Connection | undefined, exit: Exit): string {
	if (exit.held) return m.m_policies_exit_held();
	if (c?.owner.kind === 'tunnel') return c.up ? m.m_policies_exit_tunnel() : m.m_policies_exit_tunnel_off();
	if (c?.owner.kind === 'module') return m.m_policies_exit_module({ title: c.owner.title[locale.current] });
	return m.m_policies_exit_router({ interface: exit.interface });
}

export const count = (n: number) => (n > 0 ? m.audience_devices({ count: n }) : m.m_policies_no_devices());

export const segmentNames = (state: State, policy: Policy) => policy.segments.map((id) => `«${state.segments[id] || id}»`);

/** Движки, чьи правила называют политику. */
export const engines = (state: State, name: string) => (state.inRules[name] ?? []).map((e) => (e === 'firc' ? 'FIRC' : e)).join(', ');
