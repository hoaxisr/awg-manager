<script lang="ts">
	import { page } from '$app/stores';
	import { AlertTriangle } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { LoadError, PageContainer, PageHeader } from '$lib/components/layout';
	import { Tabs } from '$lib/components/ui';
	import type { Tab } from '$lib/components/ui/tabs-model';
	import RichText from '$lib/components/ui/RichText.svelte';
	import WarpAccountSection from '$lib/components/warpscout/sections/WarpAccountSection.svelte';
	import WarpObfuscationSection from '$lib/components/warpscout/sections/WarpObfuscationSection.svelte';
	import WarpSearchSection from '$lib/components/warpscout/sections/WarpSearchSection.svelte';
	import WarpProfilesSection from '$lib/components/warpscout/sections/WarpProfilesSection.svelte';
	import WarpSwapHistorySection from '$lib/components/warpscout/sections/WarpSwapHistorySection.svelte';
	import ProtonAccountSection from '$lib/components/warpscout/sections/ProtonAccountSection.svelte';
	import ProtonServersSection from '$lib/components/warpscout/sections/ProtonServersSection.svelte';
	import { createFreeVpnState } from '$lib/components/warpscout/freeVpnState.svelte';

	type TabId = 'search' | 'autopilot' | 'proton';
	const TAB_IDS: readonly TabId[] = ['search', 'autopilot', 'proton'];

	const st = createFreeVpnState();

	$effect(() => st.start());

	const ws = $derived(st.ws);
	let protonReplacing = $state(false);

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

<PageContainer width="full">
	<PageHeader description={m.freevpn_page_desc()} />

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
		{#if ws.accountUnreadable}
			<div class="banner err">
				<AlertTriangle size={15} />
				<span>{m.warpscout_acct_unreadable()}</span>
			</div>
		{/if}
	{/if}

	<Tabs {tabs} active={activeTab} onchange={(id) => (activeTab = id as TabId)} urlParam="tab" defaultTab="search" />

	<div class="free-vpn">
		{#if st.loadError}
			<LoadError
				title={ws ? m.freevpn_stale() : m.failure_not_loaded()}
				error={st.loadError}
				onretry={() => st.reload()}
			/>
		{/if}
		{#if ws && st.targetsError}
			<LoadError title={m.freevpn_targets_failed()} error={st.targetsError} onretry={() => st.reloadTargets()} />
		{/if}
		{#if !ws}
			{#if !st.loadError}<p class="note">{m.common_loading()}</p>{/if}
		{:else if activeTab === 'search'}
			<div class="search-top">
				<WarpAccountSection {st} />
				<WarpObfuscationSection {st} />
			</div>

			<WarpSearchSection {st} />
		{:else if activeTab === 'autopilot'}
			<WarpProfilesSection {st} />

			<WarpSwapHistorySection {st} />
		{:else}
			<ProtonAccountSection {st} bind:replacing={protonReplacing} />

			{#if ws.proton && !protonReplacing}
				<ProtonServersSection {st} />
			{/if}
		{/if}
	</div>
</PageContainer>

<style>
	.free-vpn {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		margin-top: 0.55rem;
		container-type: inline-size;
	}
	/* «Аккаунт WARP» и «Маскировка AmneziaWG»: рядом на широкой странице,
	   друг под другом на узкой. Колонки растянуты по высоте, ссылки и кнопки
	   раздела — внизу своей колонки. */
	.search-top {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 0.75rem 32px;
	}
	.search-top > :global(.kv-section) {
		display: flex;
		flex-direction: column;
	}
	.search-top > :global(.kv-section > .kv-links),
	.search-top > :global(.kv-section > .kv-actions) {
		margin-top: auto;
		padding-top: 10px;
	}
	@container (min-width: 900px) {
		.search-top {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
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
	.note {
		margin: 0;
		font-size: 0.78rem;
		color: var(--color-text-secondary);
	}
	.muted {
		color: var(--color-text-muted);
	}

	@media (max-width: 760px) {
		.free-vpn {
			padding-bottom: 3.75rem;
		}
	}
</style>
