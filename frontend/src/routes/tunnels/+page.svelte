<script lang="ts">
	import { goto } from '$app/navigation';
	import { tunnels } from '$lib/stores/tunnels';
	import { tunnelsSkeletonCount, clampSkeletonCount } from '$lib/stores/skeletonCounts';
	import { awgTunnelTableSort } from '$lib/stores/tunnelTableSort';
	import { PageContainer, PageHeader, EmptyState, LoadError } from '$lib/components/layout';
	import { Button, ConfirmModal, Input } from '$lib/components/ui';
	import CheckAddress from '$lib/components/tunnels/CheckAddress.svelte';
	import ConfDropZone from '$lib/components/tunnels/ConfDropZone.svelte';
	import NoTunnels from '$lib/components/tunnels/NoTunnels.svelte';
	import AwgSection from '$lib/components/tunnels/sections/AwgSection.svelte';
	import ModuleSection from '$lib/components/tunnels/sections/ModuleSection.svelte';
	import RouterSection from '$lib/components/tunnels/sections/RouterSection.svelte';
	import { sortFilterRouter } from '$lib/components/tunnels/sections/routerRows';
	import { sortFilterModule } from '$lib/components/tunnels/sections/moduleRows';
	import { moduleTunnels } from '$lib/stores/moduleTunnels';
	import { routerTunnels } from '$lib/stores/routerTunnels';
	import { sortFilterTunnels } from '$lib/components/tunnels/sections/awgRows';
	import { m } from '$lib/i18n';
	import { TunnelsPageState } from './tunnelsPageState.svelte';

	const s = new TunnelsPageState();

	const list = $derived($tunnels.data ?? []);
	const loading = $derived(!$tunnels.data && ($tunnels.status === 'idle' || $tunnels.status === 'loading'));

	// Память формы скелетона: число туннелей прошлого визита.
	$effect(() => {
		if (list.length > 0) tunnelsSkeletonCount.set(clampSkeletonCount(list.length, 3));
	});

	let query = $state('');
	const router = $derived($routerTunnels.data);
	const routerShown = $derived(sortFilterRouter(router ?? [], query, true).length);
	const guests = $derived($moduleTunnels.data);
	const guestsShown = $derived(sortFilterModule(guests ?? [], query, true).length);
	const rows = $derived(sortFilterTunnels(list, query, $awgTunnelTableSort.sortBy, $awgTunnelTableSort.sortAsc));
</script>

<PageContainer width="full">
	<PageHeader description={m.tunnels_page_desc()} />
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
	{:else if !$tunnels.data}
		<LoadError title={m.tunnels_load_error_title()} error={$tunnels.error} onretry={() => tunnels.refetch()} />
	{:else}
		<ConfDropZone>
			{#if list.length === 0}
				<NoTunnels />
			{/if}
			{#if list.length > 0 || router?.length || guests?.length}
				<div class="tunnels-search">
					<Input type="search" bind:value={query} placeholder={m.tunnels_search_label()} ariaLabel={m.tunnels_search_label()} />
				</div>
				{#if rows.length > 0}
					<AwgSection list={rows} handlers={s} view={s} />
				{:else if query.trim() && routerShown === 0 && guestsShown === 0}
					<EmptyState title={m.tunnels_search_nothing()} />
				{/if}
			{/if}
			<ModuleSection list={guests} error={$moduleTunnels.error} {query} onretry={() => moduleTunnels.refetch()} />
			<RouterSection list={router} error={$routerTunnels.error} {query} onretry={() => routerTunnels.refetch()} />
			{#if list.length > 0 || guests?.length}
				<CheckAddress />
			{/if}
		</ConfDropZone>
	{/if}
</PageContainer>

<ConfirmModal
	open={s.deleteTarget !== null}
	title={m.tunnels_modals_delete_tunnel_title()}
	message={`${m.tunnels_modals_delete_tunnel_lead()} «${s.deleteTarget?.name ?? ''}»?`}
	secondary={m.tunnel_delete_sites()}
	onConfirm={s.confirmDelete}
	onClose={() => (s.deleteTarget = null)}
/>

<style>
	.tunnels-search {
		max-width: 360px;
		margin-bottom: 16px;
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
