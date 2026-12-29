<!-- Страница обхода без сервера (rust/crates/awgm-mod-firc/BEHAVIOR.md). -->
<script lang="ts">
	import { untrack } from 'svelte';
	import Columns from '$lib/components/routing/Columns.svelte';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, ConfirmModal, type StatusDotVariant } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import BuiltinDrawer from './BuiltinDrawer.svelte';
	import { CheckStore } from './checkStore.svelte';
	import { DesyncStore } from './desync.svelte';
	import DesyncMemoryCard from './DesyncMemoryCard.svelte';
	import DesyncUplinkCard from './DesyncUplinkCard.svelte';
	import { errorView } from './errors';
	import FindDrawer from './FindDrawer.svelte';
	import FircFrame from './FircFrame.svelte';
	import OwnStrategiesDrawer from './OwnStrategiesDrawer.svelte';
	import StrategiesCard, { type Window } from './StrategiesCard.svelte';
	import StrategyAddDrawer from './StrategyAddDrawer.svelte';
	import StrategyFilesDrawer from './StrategyFilesDrawer.svelte';
	import { fallbackName, rowsOfTunnel, titleOf } from './tunnelCards';

	let { id }: { id: string } = $props();

	const store = new DesyncStore(untrack(() => id));
	/** Проверка и подбор — общие для окон и пометки на странице. */
	const check = new CheckStore();
	const run = () =>
		untrack(() => {
			const stops = [store.start(), check.start()];
			return () => stops.forEach((stop) => stop());
		});

	const tunnel = $derived(store.tunnel);
	const names = $derived({ interfaces: store.interfaces, tunnels: store.tunnels ?? [], states: [], coreTunnels: store.coreTunnels });
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	const writing = $derived(store.pending.has('write'));
	/** Состояние — той же строкой, что на карточке списка. */
	const status = $derived(tunnel && rowsOfTunnel(tunnel, store.live, 0, names)[0]);
	const BADGES: Partial<Record<StatusDotVariant, 'ok' | 'err' | 'warn' | 'off'>> = { success: 'ok', error: 'err', warning: 'warn', muted: 'off' };
	const badge = $derived(tunnel?.enable && status?.dot ? { state: BADGES[status.dot]!, text: status.title ?? '' } : undefined);

	/** `text` — с чем открыть добавление: свой способ на проверку. */
	let open = $state.raw<{ window: Window; text?: string } | null>(null);
	/** Отказ одного окна в другом (и на странице после закрытия) не показывается. */
	function show(next: typeof open) {
		store.actionError = check.actionError = null;
		open = next;
	}
	const close = () => show(null);
	const news = $derived(open?.window === 'find' ? null : check.news);
	const waysLost = $derived(store.strategiesError ?? store.filesError);
	let restarting = $state(false);
</script>

<FircFrame title={tunnel ? titleOf(tunnel) : m.m_firc_desync_name()} back={{ href: '/engine/firc/proxy', label: m.m_firc_proxy_back() }}>
	{#snippet children(view)}
		{#if !view.on}
			{#if !view.locked}<Notice>{m.m_firc_proxy_off()}</Notice>{/if}
		{:else}
			<span hidden {@attach run}></span>
			{#if store.error}<LoadError title={m.m_firc_proxy_load()} error={store.error} onretry={store.load} />{/if}
			{#if !store.tunnels}
				{#if !store.error}<LoadingSpinner />{/if}
			{:else if !tunnel?.desync}
				<Plate>{m.m_firc_desync_gone()}</Plate>
			{:else}
				<div class="top">
					<EngineBar
						on={tunnel.enable}
						title={tunnel.enable ? m.m_firc_desync_on() : m.tunnel_state_off()}
						label={m.m_firc_desync_toggle()}
						{badge}
						busy={writing}
						locked={view.readonly || store.pending.size > 0}
						ontoggle={(on) => void store.toggle(on)}
					>
						{#if !view.readonly && tunnel.enable}
							<Button variant="link" disabled={writing} onclick={() => (restarting = true)}>{m.m_firc_restart()}</Button>
						{/if}
					</EngineBar>
				</div>
				{#if refusal}<div class="top"><Notice tone="error" details={refusal.details}>{refusal.text}</Notice></div>{/if}
				{#if waysLost}
					<div class="top"><Notice tone="warn" details={errorView(waysLost)?.details}>{m.m_firc_ways_failed()}</Notice></div>
				{/if}
				{#if news && !view.readonly}
					<div class="top">
						<Notice>
							{m.m_firc_find_news({ site: (check.finds?.id === news.id && check.finds.site) || (news.sites[0]?.host ?? '') })}
							{#snippet actions()}
								<Button variant="link" onclick={() => show({ window: 'find' })}>{m.m_firc_find_news_open()}</Button>
							{/snippet}
						</Notice>
					</div>
				{/if}
				<Columns>
					{#snippet main()}
						<DesyncMemoryCard {store} fallback={tunnel.desyncFallback ? fallbackName(tunnel.desyncFallback, names) : undefined} readonly={view.readonly} />
					{/snippet}
					{#snippet side()}
						<StrategiesCard strategies={store.strategies} files={store.files} readonly={view.readonly} onopen={(window) => show({ window })} />
						<DesyncUplinkCard {store} {tunnel} {names} readonly={view.readonly} />
					{/snippet}
				</Columns>

				{#if open?.window === 'builtin'}
					<BuiltinDrawer strategies={store.strategies ?? []} onclose={close} />
				{:else if open?.window === 'own'}
					<OwnStrategiesDrawer {store} readonly={view.readonly} oncheck={(text) => show({ window: 'add', text })} onclose={close} />
				{:else if open?.window === 'files'}
					<StrategyFilesDrawer {store} readonly={view.readonly} onclose={close} />
				{:else if open?.window === 'find'}
					<FindDrawer store={check} strategies={store.strategies ?? []} tunnel={tunnel.enable ? tunnel.id : undefined} onadded={store.load} onclose={close} />
				{:else if open?.window === 'add'}
					<StrategyAddDrawer {check} text={open.text} tunnel={tunnel.enable ? tunnel.id : undefined} onadded={store.load} onclose={close} />
				{/if}
			{/if}
		{/if}
	{/snippet}
</FircFrame>

<ConfirmModal
	open={restarting}
	title={m.m_firc_restart_title()}
	message={m.m_firc_restart_text()}
	confirmLabel={m.m_firc_restart()}
	variant="primary"
	onConfirm={() => {
		restarting = false;
		void store.restart();
	}}
	onClose={() => (restarting = false)}
/>

<style>
	.top {
		margin-bottom: 12px;
	}
</style>
