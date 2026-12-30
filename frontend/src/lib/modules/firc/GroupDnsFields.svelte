<!-- Где узнавать адреса сайтов: выбор, свои серверы и запасной общий DNS. Без обёртки — поля встают в столбец хозяина. -->
<script lang="ts">
	import DnsServerDrawer from '$lib/components/routing/DnsServerDrawer.svelte';
	import DnsServersFields from '$lib/components/routing/DnsServersFields.svelte';
	import { Checkbox, Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { GroupEdit } from './groupsApi';
	import type { Group } from './groupTypes';
	import { dnsModeOf, GROUP_DNS_WAYS, MAX_DNS, serversOf, serverText, withDnsMode, type DnsMode } from './resolveChoice';
	import { kindOf, takesFallback } from './targetChoice';

	interface Props {
		/** С правками. */
		group: Group;
		saved: Group;
		/** Что действует сейчас. */
		hint?: string;
		readonly?: boolean;
		onedit: (change: GroupEdit) => void;
	}

	let { group, saved, hint, readonly = false, onedit }: Props = $props();

	const MODES: [DnsMode, () => string][] = [
		['auto', m.m_firc_dns_auto],
		['own', m.m_firc_dns_own],
		['off', m.m_firc_dns_off],
	];

	const kind = $derived(kindOf(group));
	const mode = $derived(kind === 'dns' ? 'own' : dnsModeOf(group.resolve));
	const servers = $derived(serversOf(group.resolve?.server));
	const setServers = (list: string[]) => onedit({ resolve: { ...group.resolve, tunnel: true, server: serverText(list) } });

	/** Свой сервер в окне; `null` — новый. */
	let opened = $state.raw<{ index: number | null } | null>(null);
</script>

{#if kind === 'tunnels'}
	<Dropdown
		label={m.m_firc_dns_mode()}
		help={m.m_firc_dns_mode_help()}
		value={mode}
		options={MODES.map(([value, label]) => ({ value, label: label() }))}
		{hint}
		disabled={readonly}
		onchange={(next) => onedit({ resolve: withDnsMode(next, saved.resolve) })}
		fullWidth
	/>
{/if}
{#if mode === 'own'}
	<div>
		<DnsServersFields {servers} ways={GROUP_DNS_WAYS} max={MAX_DNS} disabled={readonly} onchange={setServers} onopen={(index) => (opened = { index })} />
	</div>
{/if}
{#if takesFallback(kind) && mode !== 'off'}
	<Checkbox
		label={m.m_firc_dns_fallback()}
		help={m.m_firc_dns_fallback_help()}
		checked={group.resolve?.fallback ?? true}
		disabled={readonly}
		onchange={(fallback) => onedit({ resolve: { ...group.resolve, fallback } })}
	/>
{/if}

{#if opened}
	{@const { index } = opened}
	<DnsServerDrawer
		{index}
		{servers}
		ways={GROUP_DNS_WAYS}
		onclose={() => (opened = null)}
		ondone={(server) => {
			setServers(index === null ? [...servers, server] : servers.with(index, server));
			opened = null;
		}}
		ondelete={() => {
			setServers(servers.filter((_, i) => i !== index));
			opened = null;
		}}
	/>
{/if}
