<script lang="ts">
	import { untrack } from 'svelte';
	import { page } from '$app/stores';
	import { subscriptionGroupsStore, subscriptionsStore } from '$lib/stores/subscriptions';
	import { subscriptionsAvailable } from '$lib/stores/subscriptionsAvailability';
	import { triggerDelayCheck } from '$lib/stores/singbox';
	import { PageContainer, PageHeader, EmptyState, LoadingSpinner } from '$lib/components/layout';
	import { Input, TrafficChartModal } from '$lib/components/ui';
	import { SingboxInstallBanner } from '$lib/components/singbox';
	import AddTunnelWizard from '$lib/components/subscriptions/AddTunnelWizard.svelte';
	import SubscriptionsSection from '$lib/components/subscriptions/table/SubscriptionsSection.svelte';
	import ServerGroupsSection from '$lib/components/subscriptions/table/ServerGroupsSection.svelte';
	import { matchingGroups, matchingSubscriptions } from '$lib/components/subscriptions/table/subscriptionRows';
	import { resolveSubscriptionMemberTag } from '$lib/utils/subscriptionMember';
	import { liveActiveIds, watchLiveActives } from '$lib/utils/subscriptionLiveActives';
	import { isAutoSelectMode } from '$lib/utils/subscriptionMode';
	import { m } from '$lib/i18n';

	const STAGGER_MS = 180;
	// Сколько волна ждёт первого живого активного у подписок в авторежиме.
	const LIVE_WAIT_MS = 3000;

	const subsSnap = $derived($subscriptionsStore);
	const subscriptions = $derived(subsSnap.data ?? []);
	const initialLoading = $derived(subsSnap.data === null && (subsSnap.status === 'idle' || subsSnap.status === 'loading'));
	const fetchFailed = $derived(subsSnap.data === null && subsSnap.status === 'error');
	const ready = $derived($subscriptionsAvailable === 'available' && subsSnap.data !== null);

	let liveActives = $state<Record<string, string>>({});
	// Пришёл первый ответ опроса по подпискам в авторежиме (или ждать надоело).
	let liveReady = $state(false);
	const liveIds = $derived(liveActiveIds(subscriptions));
	$effect(() => {
		const ids = liveIds;
		return watchLiveActives(ids, (actives) => {
			liveActives = actives;
			if (ids !== '') liveReady = true;
		});
	});

	const activeTag = (id: string) => {
		const sub = subscriptions.find((s) => s.id === id);
		return sub ? resolveSubscriptionMemberTag(sub, liveActives[sub.id]) : '';
	};

	// --- поиск по обоим разделам ---
	let query = $state('');
	const nothingFound = $derived(
		query.trim() !== '' &&
			matchingSubscriptions(subscriptions, query).length + matchingGroups($subscriptionGroupsStore.data ?? [], query).length === 0,
	);

	// --- волна задержек: один раз после загрузки списка — активные серверы
	// включённых подписок, разбежка 180 мс. Поиск и раскрытие её не повторяют.
	// Есть подписки в авторежиме — ждём их живой активный (не дольше LIVE_WAIT_MS),
	// иначе мерили бы сохранённый activeMember вместо выбранного sing-box.
	let waveStarted = $state(false);
	const waveTimers: ReturnType<typeof setTimeout>[] = [];
	$effect(() => () => waveTimers.forEach(clearTimeout));
	$effect(() => {
		if (!ready || untrack(() => waveStarted)) return;
		const needsLive = untrack(() => subscriptions.some((s) => s.enabled && isAutoSelectMode(s.mode)));
		if (needsLive && !liveReady) {
			const timer = setTimeout(() => (liveReady = true), LIVE_WAIT_MS);
			return () => clearTimeout(timer);
		}
		waveStarted = true;
		const tags = untrack(() =>
			subscriptions.filter((s) => s.enabled && (s.members?.length ?? 0) > 0).map((s) => activeTag(s.id)),
		);
		[...new Set(tags.filter(Boolean))].forEach((tag, i) =>
			waveTimers.push(setTimeout(() => void triggerDelayCheck(tag), i * STAGGER_MS)),
		);
	});

	// --- мастер добавления и окно графика (?sbDetail=<тег активного сервера>) ---
	let wizardOpen = $state(false);
	let detailTag = $state<string | null>(null);
	$effect(() => {
		detailTag = $page.url.searchParams.get('sbDetail') || null;
	});
	const detailSub = $derived(detailTag ? subscriptions.find((s) => activeTag(s.id) === detailTag) : undefined);

	function setDetail(tag: string | null): void {
		detailTag = tag;
		const url = new URL(window.location.href);
		if (tag) url.searchParams.set('sbDetail', tag);
		else url.searchParams.delete('sbDetail');
		history.replaceState(history.state, '', url);
	}
</script>

<svelte:head>
	<title>{m.nav_item_subscriptions()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_subscriptions()} description={m.subscriptions_page_desc()} />
	{#if $subscriptionsAvailable === 'firc'}
		<EmptyState title={m.subscriptions_page_unavailable_firc()} />
	{:else if $subscriptionsAvailable === 'not-installed'}
		<SingboxInstallBanner />
		<EmptyState title={m.subscriptions_page_unavailable_singbox()} />
	{:else if $subscriptionsAvailable === 'loading' || initialLoading}
		<div class="loading-centered">
			<LoadingSpinner size="md" message={m.subscriptions_tab_loading()} />
		</div>
	{:else if fetchFailed}
		<EmptyState title={m.subscriptions_tab_load_failed()} description={subsSnap.error ?? m.subscriptions_tab_load_failed_desc()} />
	{:else}
		<div class="subs-search">
			<Input type="search" bind:value={query} placeholder={m.tunnels_search_label()} ariaLabel={m.tunnels_search_label()} />
		</div>
		{#if query.trim() === ''}
			<SingboxInstallBanner />
		{/if}
		<SubscriptionsSection
			{subscriptions}
			{query}
			{liveActives}
			onadd={() => (wizardOpen = true)}
			ondetail={setDetail}
		/>
		<ServerGroupsSection {subscriptions} {query} />
		{#if nothingFound}
			<EmptyState title={m.tunnels_search_nothing()} />
		{/if}
	{/if}
</PageContainer>

<AddTunnelWizard bind:open={wizardOpen} preselect="url" />

{#if detailTag}
	<TrafficChartModal
		open={true}
		tunnelId={detailTag}
		tunnelName={detailSub?.label ?? detailTag}
		ifaceName={detailSub && detailSub.proxyIndex >= 0 ? `Proxy${detailSub.proxyIndex}` : ''}
		onclose={() => setDetail(null)}
	/>
{/if}

<style>
	.subs-search {
		max-width: 360px;
		margin-bottom: 16px;
	}
</style>
