<!-- «DNS группы»: у кого узнавать адреса её сайтов. -->
<script lang="ts">
	import DnsServerDrawer from '$lib/components/routing/DnsServerDrawer.svelte';
	import DnsServersFields from '$lib/components/routing/DnsServersFields.svelte';
	import { shownServer } from '$lib/components/routing/dnsServers';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Checkbox, Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatDuration } from '$lib/utils/format';
	import type { GroupEdit } from './groupsApi';
	import type { Group } from './groupTypes';
	import { same } from './groupEdit';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { dnsModeOf, GROUP_DNS_WAYS, MAX_DNS, serversOf, serverText, withDnsMode, type DnsMode } from './resolveChoice';
	import { kindOf, takesCloudflare, takesFallback } from './targetChoice';

	interface Props {
		/** С правками. */
		group: Group;
		saved: Group;
		/** Часы роутера, мс. */
		now: number;
		readonly: boolean;
		problem?: string;
		onedit: (change: GroupEdit) => void;
	}

	let { group, saved, now, readonly, problem, onedit }: Props = $props();

	const MODES: [DnsMode, () => string][] = [
		['auto', m.m_firc_dns_auto],
		['own', m.m_firc_dns_own],
		['off', m.m_firc_dns_off],
	];

	const kind = $derived(kindOf(group));
	const mode = $derived(kind === 'dns' ? 'own' : dnsModeOf(group.resolve));
	const servers = $derived(serversOf(group.resolve?.server));
	const setServers = (list: string[]) => onedit({ resolve: { ...group.resolve, tunnel: true, server: serverText(list) } });

	/** О несохранённом `fircd` ещё ничего не сказал. */
	const live = $derived(saved.enable && same('resolve', group.resolve, saved.resolve) && same('interface', group.interface, saved.interface) ? saved.resolver : undefined);
	const picked = $derived.by(() => {
		if (!live || mode !== 'auto') return '';
		if (live.servers.length) return m.m_firc_dns_now({ servers: serversOf(live.servers.join()).map((s) => shownServer(s).address).join(', ') });
		return live.source === 'none' && group.resolve?.fallback !== false ? m.m_firc_dns_now_none() : '';
	});
	const trouble = $derived.by(() => {
		const h = live?.health;
		if (h?.resting) {
			const time = formatDuration(Math.max(0, now / 1000 - h.since));
			return (group.resolve?.fallback === false ? m.m_firc_dns_resting_strict : m.m_firc_dns_resting)({ time });
		}
		return h?.fallbacks ? m.m_firc_dns_failing({ failed: h.fallbacks, total: h.total }) : '';
	});

	/** Свой сервер в окне; `null` — новый. */
	let opened = $state.raw<{ index: number | null } | null>(null);
</script>

<PageCard id="dns" title={m.m_firc_card_dns()} {problem}>
	{#if trouble}<Notice tone="warn">{trouble}</Notice>{/if}
	<div class="fields">
		{#if kind === 'tunnels'}
			<Dropdown
				label={m.m_firc_dns_mode()}
				value={mode}
				options={MODES.map(([value, label]) => ({ value, label: label() }))}
				hint={picked || undefined}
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
				checked={group.resolve?.fallback ?? true}
				disabled={readonly}
				onchange={(fallback) => onedit({ resolve: { ...group.resolve, fallback } })}
			/>
		{/if}
		{#if takesCloudflare(kind)}
			<Checkbox label={m.m_firc_dns_cloudflare()} checked={group.cloudflare ?? false} disabled={readonly} onchange={(cloudflare) => onedit({ cloudflare })} />
		{/if}
	</div>
</PageCard>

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

<style>
	.fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
		margin-top: 14px;
	}
</style>
