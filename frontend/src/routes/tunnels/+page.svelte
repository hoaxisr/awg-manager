<script lang="ts">
	import { untrack } from 'svelte';
	import { page } from '$app/stores';
	import { tunnels } from '$lib/stores/tunnels';
	import { systemInfo as systemInfoStore } from '$lib/stores/system';
	import { singboxDelayHistory, singboxStatus, singboxTraffic, singboxTunnels, triggerDelayCheck } from '$lib/stores/singbox';
	import { subscriptionsStore } from '$lib/stores/subscriptions';
	import { fircOwnsRouting, fircStatus, watchFircStatus } from '$lib/stores/firc';
	import { singboxRouter } from '$lib/stores/singboxRouter';
	import { tunnelsSkeletonCount, clampSkeletonCount } from '$lib/stores/skeletonCounts';
	import { awgTunnelTableSort, singboxSubscriptionTableSort, singboxTunnelTableSort } from '$lib/stores/tunnelTableSort';
	import { PageContainer, PageHeader, EmptyState } from '$lib/components/layout';
	import { Input } from '$lib/components/ui';
	import { AwgSection, SystemSection, ExternalSection } from '$lib/components/tunnels';
	import SingboxSection from '$lib/components/tunnels/sections/SingboxSection.svelte';
	import FircRouteSection from '$lib/components/tunnels/sections/FircRouteSection.svelte';
	import TunnelPageModals from '$lib/components/tunnels/TunnelPageModals.svelte';
	import { SingboxInstallBanner } from '$lib/components/singbox';
	import SubscriptionsTabSection from '$lib/components/subscriptions/SubscriptionsTabSection.svelte';
	import {
		buildSingboxDelayMap,
		computeSubscriptionsTrafficStats,
		sortFilterAwgList,
		sortFilterExternalList,
		sortFilterSingboxTunnels,
		sortFilterSubscriptionsActiveCards,
		sortFilterSubscriptionsListRows,
		sortFilterSystemList,
	} from '$lib/components/tunnels/tunnelPageSelectors';
	import {
		parseSingboxLayoutMode,
		readTunnelMobileLayout,
		subscribeTunnelMobileLayout,
		type SingboxLayoutMode,
	} from '$lib/constants/singboxLayout';
	import { tunnelEngineVisibility, shouldShowSingboxListTab } from '$lib/utils/tunnelTabVisibility';
	import { TriangleAlert } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { TunnelsPageState } from './tunnelsPageState.svelte';

	const STAGGER_MS = 180;
	const SUBS_LAYOUT_KEY = 'singbox_subscriptions_layout_mode';

	$effect(() => watchFircStatus());

	const sysInfo = $derived($systemInfoStore.data);
	const tunnelSnap = $derived($tunnels);
	const awgList = $derived(tunnelSnap.data?.tunnels ?? []);
	const externalList = $derived(tunnelSnap.data?.external ?? []);
	const connectivityStore = tunnels.connectivityMap;
	const singboxTunnelsList = $derived($singboxTunnels.data ?? []);
	const subscriptionsList = $derived($subscriptionsStore.data ?? []);

	const s = new TunnelsPageState({
		awgList: () => awgList,
		systemList: () => tunnelSnap.data?.system ?? [],
		externalList: () => externalList,
		singboxTunnelsList: () => singboxTunnelsList,
		subscriptionsList: () => subscriptionsList,
		connectivity: () => $connectivityStore,
		sysInfo: () => sysInfo,
	});

	$effect(() => s.syncFromUrl($page.url));

	// Ждём и системную информацию, и первый снимок туннелей — иначе мигает пустой список.
	const loading = $derived(!sysInfo || tunnelSnap.status === 'idle' || tunnelSnap.status === 'loading');
	const showUnsupportedBlock = $derived(
		sysInfo !== null && !sysInfo.kernelModuleExists && !sysInfo.kernelModuleLoaded && !sysInfo.backendAvailability?.nativewg,
	);

	// Память формы скелетона: число туннелей прошлого визита.
	$effect(() => {
		if (awgList.length > 0) tunnelsSkeletonCount.set(clampSkeletonCount(awgList.length, 3));
	});

	// --- видимость разделов ---
	const sbRouterSettings = singboxRouter.settings;
	const engines = $derived(
		tunnelEngineVisibility({
			fircSelected: fircOwnsRouting($fircStatus, $sbRouterSettings?.routingEngine),
			singboxRunning: Boolean($singboxStatus.data?.running),
		}),
	);
	const singboxInstalled = $derived($singboxStatus.data?.installed ?? false);
	const singboxStatusLoading = $derived(
		$singboxStatus.lastFetchedAt === 0 && ($singboxStatus.status === 'idle' || $singboxStatus.status === 'loading'),
	);
	const listLoading = (st: { data: unknown; status: string }) => st.data === null && (st.status === 'idle' || st.status === 'loading');
	const showSingbox = (loadingList: boolean, savedCount: number) =>
		shouldShowSingboxListTab({
			showSingboxTabs: engines.singbox,
			singboxInstalledOrLoading: engines.singbox && (singboxStatusLoading || singboxInstalled),
			listLoading: loadingList,
			savedCount,
		});
	const singboxVisible = $derived(showSingbox(listLoading($singboxTunnels), singboxTunnelsList.length));
	const subscriptionsVisible = $derived(showSingbox(listLoading($subscriptionsStore), subscriptionsList.length));
	const fircVisible = $derived(engines.firc && $fircStatus?.state === 'ready');
	// ?tab=subscriptions — подписки (выбор узла, настройки, удаление есть только там); иначе — список.
	const view = $derived(
		$page.url.searchParams.get('tab') === 'subscriptions' && subscriptionsVisible ? 'subscriptions' : 'list',
	);

	// --- поиск по всем разделам ---
	let query = $state('');
	let fircMatches = $state(0);
	const searching = $derived(query.trim() !== '');
	const awgRows = $derived(sortFilterAwgList(awgList, query, $awgTunnelTableSort.sortBy, $awgTunnelTableSort.sortAsc));
	const systemRows = $derived(sortFilterSystemList(s.visibleSystemList, query, $awgTunnelTableSort.sortBy, $awgTunnelTableSort.sortAsc));
	const externalRows = $derived(sortFilterExternalList(externalList, query, $awgTunnelTableSort.sortBy, $awgTunnelTableSort.sortAsc));
	const singboxRows = $derived(
		sortFilterSingboxTunnels(
			singboxTunnelsList,
			query,
			$singboxTunnelTableSort.sortBy,
			$singboxTunnelTableSort.sortAsc,
			() => buildSingboxDelayMap(singboxTunnelsList, $singboxDelayHistory),
			() => $singboxTraffic,
		),
	);
	const activeCardRows = $derived(
		sortFilterSubscriptionsActiveCards(s.subscriptionsActiveCards, query, null, true, () => $singboxTraffic, () => $singboxDelayHistory),
	);
	const showAwg = $derived(!searching || awgRows.length > 0);
	const showSb = $derived(singboxVisible && (!searching || singboxRows.length + activeCardRows.length > 0));
	const nothingFound = $derived(
		searching && !showAwg && !showSb && systemRows.length + externalRows.length === 0 && (!fircVisible || fircMatches === 0),
	);

	// --- автопроверки: связь AWG при открытии списка (разбежка 180 мс), задержки
	// sing-box — только после запуска всех AWG-проверок, чтобы не грузить роутер двумя волнами.
	const onList = $derived($page.url.pathname === '/tunnels' && view === 'list' && !loading);
	const awgCheckIds = $derived(
		awgList
			.filter((t) => t.enabled && (t.status === 'running' || t.status === 'broken') && (t.connectivityCheck?.method ?? 'http') !== 'disabled')
			.map((t) => t.id)
			.sort()
			.join(','),
	);
	let awgLaunched = $state(false);
	let delayCheckNonce = $state(0);
	$effect(() => {
		const ids = awgCheckIds ? awgCheckIds.split(',') : [];
		if (!onList) {
			awgLaunched = false;
			return;
		}
		const timers = ids.map((id, i) => setTimeout(() => s.autoCheck(id), i * STAGGER_MS));
		timers.push(setTimeout(() => (awgLaunched = true), Math.max(0, ids.length - 1) * STAGGER_MS));
		return () => timers.forEach(clearTimeout);
	});
	const delayTags = $derived(
		[
			...(view === 'list' ? singboxTunnelsList.filter((t) => t.running === true).map((t) => t.tag) : []),
			...s.subscriptionsActiveCards.map((c) => c.activeMember.tag).filter(Boolean),
		]
			.sort()
			.join(','),
	);
	// Волну задержек списка ведёт страница, а не раздел: раздел перемонтируется,
	// когда поиск прячет и возвращает его, и видит только отфильтрованные выходы.
	$effect(() => {
		const tags = delayTags ? delayTags.split(',') : [];
		// Раздел Sing-box скрыт (маршрутизацией владеет firc) — выходы не трогаем.
		if (view !== 'list' || !singboxVisible || !awgLaunched) return;
		const timers = tags.map((tag, i) => setTimeout(() => void triggerDelayCheck(tag), i * STAGGER_MS));
		return () => timers.forEach(clearTimeout);
	});
	const onSubscriptions = $derived($page.url.pathname === '/tunnels' && view === 'subscriptions');
	$effect(() => {
		if (!onSubscriptions || !delayTags) return;
		untrack(() => (delayCheckNonce += 1));
	});

	// --- вид подписок ---
	let subsQuery = $state('');
	let subsLayout = $state<SingboxLayoutMode>(parseSingboxLayoutMode(localStorage.getItem(SUBS_LAYOUT_KEY)) ?? 'compact');
	let isMobile = $state(readTunnelMobileLayout());
	$effect(() => subscribeTunnelMobileLayout((mobile) => (isMobile = mobile)));
	$effect(() => localStorage.setItem(SUBS_LAYOUT_KEY, subsLayout));
	const subsRenderMode = $derived(subsLayout === 'list' ? (isMobile ? 'list-card' : 'table') : subsLayout);
	const subsActive = $derived(
		sortFilterSubscriptionsActiveCards(
			s.subscriptionsActiveCards,
			subsQuery,
			$singboxSubscriptionTableSort.sortBy,
			$singboxSubscriptionTableSort.sortAsc,
			() => $singboxTraffic,
			() => $singboxDelayHistory,
		),
	);
	const subsRows = $derived(
		sortFilterSubscriptionsListRows(
			s.subscriptionsListRows,
			subsQuery,
			$singboxSubscriptionTableSort.sortBy,
			$singboxSubscriptionTableSort.sortAsc,
			s.liveActives,
			() => $singboxTraffic,
			() => $singboxDelayHistory,
		),
	);
	const subsStats = $derived.by(() => {
		void s.trafficTick;
		return computeSubscriptionsTrafficStats(
			subscriptionsList,
			s.subscriptionsActiveCards,
			s.subscriptionsListRows,
			s.liveActives,
			$singboxTraffic,
			$singboxDelayHistory,
		);
	});
</script>

<svelte:head>
	<title>{m.tunnels_page_title()}</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.tunnels_page_heading()} description={view === 'list' ? m.tunnels_page_desc() : undefined} />
	{#if loading}
		<div class="skel-table" aria-hidden="true">
			{#each Array.from({ length: $tunnelsSkeletonCount }) as _, i (i)}
				<div class="skel-row">
					{#each ['28%', '18%', '14%', '12%', '10%'] as w, ci (ci)}
						<span class="skeleton" style="height: 0.75rem; width: {w}"></span>
					{/each}
				</div>
			{/each}
		</div>
	{:else if tunnelSnap.status === 'error' && !tunnelSnap.data}
		<EmptyState title={m.tunnels_load_error_title()} description={tunnelSnap.error ?? m.tunnels_load_error_desc()} />
	{:else if view === 'subscriptions'}
		<SubscriptionsTabSection
			{loading}
			subscriptionsInitialLoading={listLoading($subscriptionsStore)}
			subscriptionsFetchFailed={$subscriptionsStore.data === null && $subscriptionsStore.status === 'error'}
			subscriptionsError={$subscriptionsStore.error ?? null}
			{subscriptionsList}
			subscriptionsActiveCards={s.subscriptionsActiveCards}
			sortedFilteredSubscriptionsActiveCards={subsActive}
			sortedFilteredSubscriptionsListRows={subsRows}
			singboxSubscriptionsTrafficStats={subsStats}
			singboxSubscriptionsSourceRowCount={s.subscriptionsActiveCards.length + s.subscriptionsListRows.length}
			singboxSubscriptionsSearchEmpty={subsQuery.trim() !== '' && subsActive.length + subsRows.length === 0}
			{singboxInstalled}
			{singboxStatusLoading}
			singboxAutoDelayCheckNonce={delayCheckNonce}
			effectiveSingboxSubscriptionsEffectiveLayout={subsLayout}
			effectiveSingboxSubscriptionsRenderMode={subsRenderMode}
			liveActives={s.liveActives}
			bind:singboxSubscriptionsSearchQuery={subsQuery}
			bind:singboxSubscriptionsLayoutMode={subsLayout}
			handleSubscriptionSortChange={(key) => singboxSubscriptionTableSort.toggleSort(key)}
			openSingboxDetail={s.openSingboxDetail}
			openWizard={s.openWizard}
			requestSubscriptionDelete={s.requestSubscriptionDelete}
		/>
	{:else}
		<div class="tunnels-search">
			<Input type="search" bind:value={query} placeholder={m.tunnels_search_label()} ariaLabel={m.tunnels_search_label()} />
		</div>
		{#if showAwg}
			<AwgSection
				list={awgRows}
				handlers={s}
				view={s.rowView}
				externals={externalList}
				{sysInfo}
				nativewgHint={s.nativewgHint}
				bind:selectedBackend={s.selectedBackend}
				dragOver={s.dragOver}
				importing={s.importing}
				exporting={s.exporting}
			/>
		{/if}
		{#if singboxVisible && !searching}
			<SingboxInstallBanner />
		{/if}
		{#if showSb}
			<SingboxSection
				tunnels={singboxRows}
				activeCards={activeCardRows}
				ondetail={s.openSingboxDetail}
				openWizard={s.openWizard}
				onsort={(key) => singboxTunnelTableSort.toggleSort(key)}
			/>
		{/if}
		{#if fircVisible}
			<FircRouteSection {query} bind:matches={fircMatches} />
		{/if}
		{#if s.visibleSystemList.length > 0}
			<SystemSection list={systemRows} pollList={s.visibleSystemList} handlers={s} view={s.rowView} />
		{/if}
		{#if externalRows.length > 0}
			<ExternalSection list={externalRows} handlers={s} view={s.rowView} />
		{/if}
		{#if nothingFound}
			<EmptyState title={m.tunnels_search_nothing()} />
		{/if}
	{/if}
</PageContainer>

<TunnelPageModals ctx={s} />

{#if showUnsupportedBlock}
	<div class="unsupported-overlay">
		<div class="unsupported-card">
			<div class="unsupported-icon">
				<TriangleAlert size={48} strokeWidth={1.5} aria-hidden="true" />
			</div>
			<h2 class="unsupported-title">{m.tunnels_unsupported_title()}</h2>
			<p class="unsupported-text">
				{m.tunnels_unsupported_model_lead()} <strong>{sysInfo?.kernelModuleModel || m.tunnels_unsupported_model_unknown()}</strong> {m.tunnels_unsupported_model_tail()}
			</p>
			<div class="unsupported-actions">
				<a href="https://t.me/awgmanager" target="_blank" rel="noopener" class="unsupported-link unsupported-link-primary">
					{m.tunnels_unsupported_contact()}
				</a>
				<a href="https://gitlab.com/AmneziaVPN/amneziawg/amneziawg-linux-kernel-module" target="_blank" rel="noopener" class="unsupported-link">
					{m.tunnels_unsupported_manual()}
				</a>
			</div>
		</div>
	</div>
{/if}

<style>
	.tunnels-search {
		max-width: 360px;
		margin-bottom: 16px;
	}

	/* "Kernel module unavailable" full-screen overlay — page-specific */
	.unsupported-overlay {
		position: fixed;
		inset: 0;
		z-index: var(--z-full-overlay);
		background: rgba(0, 0, 0, 0.85);
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 1rem;
	}

	.unsupported-card {
		background: var(--color-bg-primary);
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		padding: 2rem;
		max-width: 420px;
		width: 100%;
		text-align: center;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 1rem;
	}

	.unsupported-icon {
		color: var(--color-warning);
	}

	.unsupported-title {
		font-size: 1.25rem;
		font-weight: 600;
		margin: 0;
	}

	.unsupported-text {
		font-size: 0.875rem;
		color: var(--color-text-secondary);
		line-height: 1.6;
		margin: 0;
	}

	.unsupported-text strong {
		color: var(--color-text-primary);
	}

	.unsupported-actions {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		width: 100%;
		margin-top: 0.5rem;
	}

	.unsupported-link {
		display: block;
		padding: 0.625rem 1rem;
		border-radius: var(--radius-sm);
		font-size: 0.875rem;
		font-weight: 500;
		text-decoration: none;
		text-align: center;
		transition: opacity var(--t-fast) ease;
		border: 1px solid var(--color-border);
		color: var(--color-text-secondary);
		background: var(--color-bg-secondary);
	}

	.unsupported-link:hover {
		opacity: 0.85;
	}

	.unsupported-link-primary {
		background: var(--color-accent);
		color: #fff;
		border-color: var(--color-accent);
	}

	.skel-table {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding: 8px 4px;
	}

	.skel-row {
		display: flex;
		gap: 16px;
		align-items: center;
	}
</style>
