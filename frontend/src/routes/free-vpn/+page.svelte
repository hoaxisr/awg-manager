<script lang="ts">
	import { page } from '$app/stores';
	import { AlertTriangle, RefreshCcw } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Card, Tabs } from '$lib/components/ui';
	import type { Tab } from '$lib/components/ui/tabs-model';
	import RichText from '$lib/components/ui/RichText.svelte';
	import type { WarpRouteRef } from '$lib/types/warpscout';
	import WarpAccountSection from '$lib/components/warpscout/sections/WarpAccountSection.svelte';
	import WarpObfuscationSection from '$lib/components/warpscout/sections/WarpObfuscationSection.svelte';
	import WarpSearchSection from '$lib/components/warpscout/sections/WarpSearchSection.svelte';
	import WarpProfilesSection from '$lib/components/warpscout/sections/WarpProfilesSection.svelte';
	import WarpSwapHistorySection from '$lib/components/warpscout/sections/WarpSwapHistorySection.svelte';
	import ProtonCard from '$lib/components/warpscout/ProtonCard.svelte';
	import { createFreeVpnState } from '$lib/components/warpscout/freeVpnState.svelte';
	import { routeDisplayLabel } from '$lib/components/warpscout/warpscoutUi';

	type TabId = 'search' | 'autopilot' | 'proton';
	const TAB_IDS: readonly TabId[] = ['search', 'autopilot', 'proton'];

	const st = createFreeVpnState();

	$effect(() => st.start());

	const ws = $derived(st.ws);
	const routes = $derived<WarpRouteRef[]>(ws?.routes ?? []);
	const defaultWan = $derived(ws?.defaultWan ?? '');
	const scanIface = $derived((ws?.config.scanInterface ?? '').trim());
	const routeSummary = $derived(routeDisplayLabel(routes, defaultWan, scanIface));

	const fromUrl = $page.url.searchParams.get('tab');
	let activeTab = $state<TabId>(TAB_IDS.find((t) => t === fromUrl) ?? 'search');
	const scanHitsCount = $derived(ws?.scan?.hits?.length ?? 0);
	const activeProfilesCount = $derived((ws?.config?.profiles ?? []).filter((p) => p.enabled).length);
	const tabs = $derived<Tab[]>([
		{ id: 'search', label: m.freevpn_tab_search(), badge: scanHitsCount || undefined },
		{ id: 'autopilot', label: m.freevpn_tab_autopilot(), badge: activeProfilesCount || undefined },
		{ id: 'proton', label: 'ProtonVPN' },
	]);
</script>

<svelte:head>
	<title>{m.nav_item_freevpn()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_freevpn()} description={m.freevpn_page_desc()} />

	{#if ws}
		{#if !ws.engine.available}
			<div class="banner warn">
				<AlertTriangle size={15} />
				<div>
					<b>{m.warpscout_err_engine_missing()}</b>
					<div class="muted">
						<RichText
							text={m.warpscout_engine_expected_at({
								path: ws.engine.path || '/opt/sbin/awgm-warpscout',
							})}
						/>
					</div>
				</div>
			</div>
		{/if}
		{#if st.loadError}
			<div class="banner err">
				<AlertTriangle size={15} />
				<span>{m.warpscout_conn_lost({ err: st.loadError })}</span>
			</div>
		{/if}
		{#if ws.accountUnreadable}
			<div class="banner err">
				<AlertTriangle size={15} />
				<span>{m.warpscout_acct_unreadable()}</span>
			</div>
		{/if}
	{/if}

	<Tabs {tabs} active={activeTab} onchange={(id) => (activeTab = id as TabId)} urlParam="tab" defaultTab="search" />

	<div class="free-vpn">
		{#if st.loadError && !ws}
			<Card padding="sm">
				<div class="error-box">
					<AlertTriangle size={16} />
					<span>{m.warpscout_load_failed({ err: st.loadError })}</span>
					<Button size="sm" onclick={() => st.reload()}>
						{#snippet iconBefore()}<RefreshCcw size={14} />{/snippet}
						{m.common_retry()}
					</Button>
				</div>
			</Card>
		{:else if !ws}
			<Card padding="sm"><p class="note">{m.common_loading()}</p></Card>
		{:else if activeTab === 'search'}
			<WarpAccountSection {st} />

			<WarpObfuscationSection {st} />

			<WarpSearchSection {st} />
		{:else if activeTab === 'autopilot'}
			<WarpProfilesSection {st} />

			<WarpSwapHistorySection {st} />
		{:else}
			<ProtonCard
				account={ws.proton ?? null}
				unreadable={ws.protonUnreadable ?? false}
				targets={st.targets}
				{routeSummary}
				onchanged={() => st.reload()}
				ontargetschanged={() => st.reloadTargets()}
			/>
		{/if}
	</div>
</PageContainer>

<style>
	.free-vpn {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		margin-top: 0.55rem;
	}
	.free-vpn :global(.pop-hint) {
		margin: 0;
		font-size: 0.72rem;
		line-height: 1.38;
		color: var(--color-text-muted);
	}
	.banner {
		display: flex;
		align-items: flex-start;
		gap: 0.55rem;
		margin-bottom: 0.6rem;
		padding: 0.55rem 0.8rem;
		border-radius: var(--radius-sm);
		font-size: 0.78rem;
		color: var(--color-text-primary);
	}
	.banner.warn {
		background: var(--color-warning-tint);
		border: 1px solid var(--color-warning-border);
	}
	.banner.err {
		background: var(--color-error-tint);
		border: 1px solid var(--color-error-border);
	}
	.error-box {
		display: flex;
		align-items: center;
		gap: 0.6rem;
		color: var(--color-error);
		font-size: 0.8125rem;
		flex-wrap: wrap;
	}
	.note {
		margin: 0;
		font-size: 0.78rem;
		color: var(--color-text-secondary);
	}
	.muted {
		color: var(--color-text-muted);
	}

	@media (max-width: 768px) {
		.free-vpn {
			padding-bottom: 3.75rem;
		}
	}
</style>
