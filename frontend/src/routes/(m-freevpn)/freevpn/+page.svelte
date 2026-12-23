<script lang="ts">
	import { AlertTriangle } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { LoadError, PageContainer, PageHeader } from '$lib/components/layout';
	import { createFreeVpnWarpState } from '$lib/modules/freevpn';
	import WarpAccountSection from '$lib/modules/freevpn/components/WarpAccountSection.svelte';
	import WarpObfuscationSection from '$lib/modules/freevpn/components/WarpObfuscationSection.svelte';
	import WarpTunnelsSection from '$lib/modules/freevpn/components/WarpTunnelsSection.svelte';

	const st = createFreeVpnWarpState();

	$effect(() => st.start());

	const data = $derived(st.data);
</script>

<svelte:head>
	<title>{m.nav_item_freevpn()}</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_freevpn()} description={m.m_freevpn_page_desc()} />

	<div class="freevpn-page">
		{#if st.loadError}
			<LoadError
				title={data ? m.freevpn_stale() : m.failure_not_loaded()}
				error={st.loadError}
				onretry={() => st.reload()}
			/>
		{/if}

		{#if data && !data.fetchAvailable}
			<div class="banner warn" role="alert">
				<AlertTriangle size={15} />
				<span>{m.m_freevpn_fetch_unavailable()}</span>
			</div>
		{/if}

		{#if data && st.targetsError}
			<LoadError title={m.freevpn_targets_failed()} error={st.targetsError} onretry={() => st.reloadTargets()} />
		{/if}

		{#if !data}
			{#if !st.loadError}
				<p class="loading-note">{m.common_loading()}</p>
			{/if}
		{:else}
			<div class="sections-grid">
				<WarpAccountSection {st} />
				<WarpObfuscationSection {st} />
			</div>
			<WarpTunnelsSection {st} />
		{/if}
	</div>
</PageContainer>

<style>
	.freevpn-page {
		display: flex;
		flex-direction: column;
		gap: 0.9rem;
	}
	.sections-grid {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0.9rem;
		align-items: start;
	}
	.banner {
		display: flex;
		align-items: flex-start;
		gap: 0.55rem;
		padding: 0.6rem 0.85rem;
		border-radius: var(--radius-sm);
		font-size: 0.82rem;
		color: var(--color-text-primary);
	}
	.banner.warn {
		background: var(--color-warning-tint);
		border: 1px solid var(--color-warning-border);
	}
	.banner :global(svg) {
		flex-shrink: 0;
		margin-top: 0.1rem;
	}
	.loading-note {
		margin: 0;
		font-size: 0.85rem;
		color: var(--color-text-secondary);
	}
	@media (max-width: 960px) {
		.sections-grid {
			grid-template-columns: 1fr;
		}
	}
	@media (max-width: 760px) {
		.freevpn-page {
			padding-bottom: 3.75rem;
		}
	}
</style>
