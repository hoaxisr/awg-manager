<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { subscribeTunnelMobileLayout } from '$lib/constants/singboxLayout';
	import { api } from '$lib/api/client';
	import { Button, Tabs } from '$lib/components/ui';
	import { PageHeader } from '$lib/components/layout';
	import { m } from '$lib/i18n';
	import { bandwidthCheck, bandwidthKbps, bandwidthSupported, checkBandwidth, stopBandwidthChecks } from '$lib/stores/memberBandwidth.svelte';
	import { notifications } from '$lib/stores/notifications';
	import { singboxDelayHistory } from '$lib/stores/singbox';
	import { singboxProxies } from '$lib/stores/singboxProxies';
	import { subscriptionMembersTableSort as sort } from '$lib/stores/tunnelTableSort';
	import type { SubscriptionGroup, SubscriptionMember } from '$lib/types';
	import { runWithConcurrency } from '$lib/utils/runWithConcurrency';
	import { errText } from '$lib/utils/errorMessage';
	import SubscriptionMemberList from './SubscriptionMemberList.svelte';
	import { filterAndSortMembers } from './memberSelectors';

	let { group, details }: { group: SubscriptionGroup; details: Map<string, SubscriptionMember> } = $props();
	let tab = $state('members');
	let mobile = $state(false);
	onMount(() => subscribeTunnelMobileLayout(value => (mobile = value)));
	let query = $state('');
	let switching = $state<string | null>(null);
	let probe = $state.raw<AbortController | null>(null);
	let done = $state(0);
	let total = $state(0);
	let checked = $state.raw(new Map<string, number[]>());
	onDestroy(() => probe?.abort());
	const live = $derived(group.enabled && !$singboxProxies.error ? $singboxProxies.data?.find(g => g.tag === group.tag) : undefined);
	const members = $derived.by(() => {
		const runtime = new Map(live?.members.map(m => [m.tag, m.type]));
		return group.members.map(m => details.get(m.tag) ?? {
			tag: m.tag, label: m.label, server: '', port: 0, protocol: runtime.get(m.tag) ?? '',
		});
	});
	const delays = $derived.by(() => {
		const result = new Map(checked);
		for (const member of live?.members ?? []) {
			if (member.lastDelay && !result.has(member.tag)) result.set(member.tag, [member.lastDelay]);
		}
		for (const [tag, history] of $singboxDelayHistory) result.set(tag, history);
		return result;
	});
	const visible = $derived(filterAndSortMembers(members, {
		searchQuery: query, excludedProtocols: new Set(), sortBy: $sort.sortBy ?? 'server',
		asc: $sort.sortAsc, activeMember: live?.now ?? null, getDelayHistory: () => delays,
		getSpeed: bandwidthKbps,
	}));
	let ownsBandwidthBatch = $state(false);
	onDestroy(() => { if (ownsBandwidthBatch) stopBandwidthChecks(); });
	async function measure() {
		if (!live || bandwidthCheck.tag) return;
		const tags = visible.map(member => member.tag);
		const active = live.now;
		ownsBandwidthBatch = true;
		try {
			await checkBandwidth(tags.includes(active) ? [active, ...tags.filter(tag => tag !== active)] : tags);
		} finally {
			ownsBandwidthBatch = false;
		}
	}
	async function select(tag: string) {
		if (!live || switching || live.now === tag) return;
		switching = tag;
		try {
			await api.singboxRouterSelectProxy({ group: group.tag, member: tag });
			singboxProxies.invalidate();
		} catch (e) {
			notifications.error(m.fakeip_outbounds_select_failed({ message: errText(e) }));
		} finally {
			switching = null;
		}
	}
	async function test() {
		if (!live || probe) return;
		const tags = visible.map(member => member.tag);
		const run = new AbortController();
		probe = run;
		total = tags.length;
		done = 0;
		try {
			await runWithConcurrency(tags, 4, async tag => {
				if (run.signal.aborted) return;
				let delay = 0;
				try {
					const result = await api.singboxDelayCheck(tag, run.signal);
					delay = result.delay;
				} catch {
					// The engine also returns an error for an unreachable member.
				}
				if (run.signal.aborted) return;
				checked = new Map(checked).set(tag, [delay]);
				done++;
			});
		} finally {
			probe = null;
		}
	}
</script>

<PageHeader title={group.label} backTo="/?tab=subscriptions" />
<Tabs tabs={[{ id: 'members', label: m.subscriptions_page_tab_servers({ count: members.length }) }]} active={tab} onchange={(id) => (tab = id)} />
<div class="toolbar">
	{#if probe}
		<span role="status">{m.subscriptions_members_testing_progress({ done, total })}</span>
		<Button onclick={() => probe?.abort()}>{m.common_stop()}</Button>
	{:else}
		<Button disabled={!live || !visible.length} onclick={test}>{m.subscriptions_bandwidth_check_delays()}</Button>
	{/if}
	{#if ownsBandwidthBatch}
		<Button onclick={stopBandwidthChecks}>
			{m.subscriptions_bandwidth_stop({ done: bandwidthCheck.done, total: bandwidthCheck.total })}
		</Button>
	{:else if $bandwidthSupported}
		<Button
			disabled={!live || !!bandwidthCheck.tag || !visible.length}
			title={m.subscriptions_bandwidth_manual_hint()}
			onclick={measure}
		>
			{m.subscriptions_bandwidth_check()}
		</Button>
	{/if}
</div>
{#if group.enabled && $singboxProxies.status === 'loading' && !live}
	<p>{m.common_loading()}</p>
{:else if !live}
	<p>{m.subscriptions_groups_runtime_unavailable()}</p>
{/if}
<SubscriptionMemberList members={visible} totalCount={members.length} {delays}
	effectiveActiveMember={live?.now ?? null} {switching} layout={mobile ? 'compact' : 'list'}
	onpick={live?.type === 'selector' && group.mode === 'selector' ? select : undefined}
	searchQuery={query} onSearchChange={(value) => (query = value)} onResetFilters={() => (query = '')}
	sortKey={$sort.sortBy ?? 'server'} sortAsc={$sort.sortAsc}
	onSortSelect={(key) => sort.setSortBy(key)} onSortDirToggle={() => sort.toggleDir()}
	onSortToggle={(key) => {
		if (!$sort.sortBy && key === 'server') sort.setSortBy(key);
		sort.toggleSort(key);
	}}
/>

<style>
	.toolbar { display: flex; align-items: center; flex-wrap: wrap; gap: 1rem; margin-bottom: 1rem; }
</style>
