<!-- «DNS группы»: у кого узнавать адреса её сайтов. -->
<script lang="ts">
	import { shownServer } from '$lib/components/routing/dnsServers';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Checkbox } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatDuration } from '$lib/utils/format';
	import type { GroupEdit } from './groupsApi';
	import type { Group } from './groupTypes';
	import { same } from './groupEdit';
	import GroupDnsFields from './GroupDnsFields.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { dnsModeOf, serversOf } from './resolveChoice';
	import { kindOf, takesCloudflare } from './targetChoice';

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

	const kind = $derived(kindOf(group));
	const mode = $derived(kind === 'dns' ? 'own' : dnsModeOf(group.resolve));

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
</script>

<PageCard id="dns" title={m.m_firc_card_dns()} {problem}>
	{#if trouble}<Notice tone="warn">{trouble}</Notice>{/if}
	<div class="fields">
		<GroupDnsFields {group} {saved} hint={picked || undefined} {readonly} {onedit} />
		{#if takesCloudflare(kind)}
			<Checkbox label={m.m_firc_dns_cloudflare()} help={m.m_firc_dns_cloudflare_help()} checked={group.cloudflare ?? false} disabled={readonly} onchange={(cloudflare) => onedit({ cloudflare })} />
		{/if}
	</div>
</PageCard>

<style>
	.fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
		margin-top: 14px;
	}
</style>
