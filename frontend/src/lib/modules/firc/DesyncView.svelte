<!-- Обход без сервера: что сработало, способы и подключение (rust/crates/awgm-mod-firc/BEHAVIOR.md). -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import Columns from '$lib/components/routing/Columns.svelte';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import BuiltinDrawer from './BuiltinDrawer.svelte';
	import { CheckStore } from './checkStore.svelte';
	import { DesyncStore } from './desync.svelte';
	import DesyncMemoryCard from './DesyncMemoryCard.svelte';
	import DesyncUplinkCard from './DesyncUplinkCard.svelte';
	import DisableConfirm from './DisableConfirm.svelte';
	import { errorView } from './errors';
	import FindDrawer from './FindDrawer.svelte';
	import OwnStrategiesDrawer from './OwnStrategiesDrawer.svelte';
	import RestartConfirm from './RestartConfirm.svelte';
	import StrategiesCard, { type Window } from './StrategiesCard.svelte';
	import StrategyAddDrawer from './StrategyAddDrawer.svelte';
	import StrategyFilesDrawer from './StrategyFilesDrawer.svelte';
	import { badgeOf, fallbackName, offQuestion } from './tunnelCards';
	import { tunnelRefusal } from './tunnelRefusal';
	import type { TunnelsStore } from './tunnels.svelte';

	interface Props {
		proxies: TunnelsStore;
		/** Другой туннель — другое чтение: владелец создаёт компонент заново. */
		id: string;
		readonly: boolean;
	}

	let { proxies, id, readonly }: Props = $props();

	// svelte-ignore state_referenced_locally
	const store = new DesyncStore(id, proxies);
	/** Проверка и подбор — общие для окон и пометки на странице. */
	const check = new CheckStore();
	onMount(() => {
		const stops = [store.start(), check.start()];
		return () => stops.forEach((stop) => stop());
	});
	// Процесс поднялся или лёг: память читается по-другому.
	$effect(() => {
		void store.up;
		untrack(() => void store.readMemory());
	});

	const tunnel = $derived(store.tunnel);
	const names = $derived({ interfaces: proxies.interfaces, tunnels: proxies.tunnels ?? [], states: [], coreTunnels: proxies.coreTunnels });
	const refusal = $derived(proxies.actionError === null ? null : tunnelRefusal(proxies.actionError, names.tunnels, id));
	const failed = $derived(store.actionError === null ? null : errorView(store.actionError));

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

	/** Что ждёт согласия на перезапуск. */
	let asking = $state.raw<(() => void) | null>(null);
	let turningOff = $state.raw<ReturnType<typeof offQuestion>>(null);

	function turn(on: boolean) {
		const go = () => void proxies.toggle(id, on);
		turningOff = !on && tunnel ? offQuestion(tunnel, proxies.groups, go) : null;
		if (!turningOff) go();
	}
</script>

{#if tunnel}
	<div class="top">
		<EngineBar
			on={tunnel.enable}
			title={tunnel.enable ? m.m_firc_desync_on() : m.tunnel_state_off()}
			label={m.m_firc_desync_toggle()}
			badge={badgeOf(tunnel, proxies.states.find((s) => s.id === id))}
			busy={proxies.pending.has('write')}
			locked={readonly || proxies.saving}
			ontoggle={turn}
		>
			{#if !readonly && tunnel.enable}
				<Button variant="link" disabled={proxies.saving} onclick={() => (asking = () => void proxies.restart(id))}>{m.m_proxy_restart()}</Button>
			{/if}
		</EngineBar>
	</div>
	{#each [refusal, failed] as said, i (i)}
		{#if said}<div class="top"><Notice tone="error" details={said.details}>{said.text}</Notice></div>{/if}
	{/each}
	{#if waysLost}
		<div class="top"><Notice tone="warn" details={errorView(waysLost)?.details}>{m.m_firc_ways_failed()}</Notice></div>
	{/if}
	{#if news && !readonly}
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
			<DesyncMemoryCard {store} fallback={tunnel.desyncFallback ? fallbackName(tunnel.desyncFallback, names) : undefined} {readonly} />
		{/snippet}
		{#snippet side()}
			<StrategiesCard strategies={store.strategies} files={store.files} {readonly} onopen={(window) => show({ window })} />
			<DesyncUplinkCard {store} {tunnel} {names} {readonly} />
		{/snippet}
	</Columns>

	{#if open?.window === 'builtin'}
		<BuiltinDrawer strategies={store.strategies ?? []} {check} tunnel={tunnel.enable ? tunnel.id : undefined} {readonly} onclose={close} />
	{:else if open?.window === 'own'}
		<OwnStrategiesDrawer {store} {readonly} oncheck={(text) => show({ window: 'add', text })} onclose={close} />
	{:else if open?.window === 'files'}
		<StrategyFilesDrawer {store} {readonly} onclose={close} />
	{:else if open?.window === 'find'}
		<FindDrawer store={check} strategies={store.strategies ?? []} tunnel={tunnel.enable ? tunnel.id : undefined} onadded={store.load} onclose={close} />
	{:else if open?.window === 'add'}
		<StrategyAddDrawer {check} text={open.text} tunnel={tunnel.enable ? tunnel.id : undefined} onadded={store.load} onclose={close} />
	{/if}
{/if}

<RestartConfirm action={asking} onclose={() => (asking = null)} />
<DisableConfirm asked={turningOff} onclose={() => (turningOff = null)} />

<style>
	.top {
		margin-bottom: 12px;
	}
</style>
