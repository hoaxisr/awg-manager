<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { locale, m } from '$lib/i18n';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import { TunnelControls, TunnelWindows, WarpSection, createFreeVpnState, errorReason, pageView, warpRows } from '$lib/modules/freevpn';

	const HOME = '/free-vpn';

	const st = createFreeVpnState();
	onMount(() => st.start());
	const controls = new TunnelControls(st);

	const rows = $derived(st.data ? warpRows(st.targets, st.coreTunnels, st.data, st.masking) : []);
	const view = $derived(pageView(st, rows));
	const opened = $derived(rows.find((r) => r.id === $page.url.searchParams.get('t')));
	const detail = $derived(view === 'one' ? rows[0] : opened);

	const reloadAll = () => Promise.all([st.reload(), st.reloadTunnels()]);
</script>

<PageContainer>
	<PageHeader description={m.m_freevpn_page_desc()} backTo={view === 'many' && detail ? HOME : undefined} />

	{#if view === 'loading'}
		<LoadingSpinner />
	{:else if st.loadError}
		<div class="error">
			<LoadError
				title={view === 'loadError' ? m.failure_not_loaded() : m.m_freevpn_outdated()}
				error={new Error(errorReason(st.loadError), { cause: st.loadError })}
				onretry={reloadAll}
			/>
		</div>
	{/if}
	<div class="vpns">
		<WarpSection {st} {controls} {rows} {view} {detail} onopen={(id) => goto(`${HOME}?t=${encodeURIComponent(id)}`)} />
	</div>
</PageContainer>

<TunnelWindows {controls} {rows} locale={locale.current} />

<style>
	.error {
		margin-bottom: 24px;
	}
	/* Блок хода или отказа — над подключениями, а не вместо них. */
	.vpns :global(.state-box) {
		margin-bottom: 20px;
	}
	/* Порог общий с .kv-table: на телефоне кнопка раздела — во всю ширину. */
	@media (max-width: 760px) {
		.vpns :global(.kv-actions > .btn) {
			flex: 1 1 auto;
		}
	}
</style>
