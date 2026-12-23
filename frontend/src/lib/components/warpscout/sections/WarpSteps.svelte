<!-- Вкладка WARP: аккаунт → поиск узла → туннель. Развёрнут текущий шаг, пройденные — строкой с итогом. -->
<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpExportRequest, WarpHit } from '$lib/types/warpscout';
	import { notifyActionFailure } from '$lib/utils/failure';
	import WarpCreateEditor from '../editors/WarpCreateEditor.svelte';
	import WarpSwapEditor from '../editors/WarpSwapEditor.svelte';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpHitsTable from '../WarpHitsTable.svelte';
	import WarpStep from '../WarpStep.svelte';
	import { accountTierLabel, hitPlace, sortHits, warpCause } from '../warpscoutUi';
	import WarpAccountSection from './WarpAccountSection.svelte';
	import WarpSearchSection from './WarpSearchSection.svelte';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	let exportingEp = $state('');
	let createHit = $state<WarpHit | null>(null);
	let swapHit = $state<WarpHit | null>(null);
	/** Что развернул или свернул пользователь; остальное решает текущий шаг. */
	let opened = $state<Record<number, boolean>>({});
	/** Поиск шёл при открытой странице: узлы нужны, даже если туннель WARP уже есть. */
	let searched = $state(false);

	const account = $derived(st.ws?.account ?? null);
	const running = $derived(!!st.ws?.scan.running);
	const manualRun = $derived(running && (st.ws?.scan.owner ?? 'manual') !== 'autopilot');
	const hits = $derived(sortHits(st.ws?.scan.hits));
	const best = $derived(hits.at(0));
	const showTgCol = $derived(st.scanFilters.requireTelegram || hits.some((h) => h.tgOk));
	const tunnels = $derived(st.targets.filter((t) => t.isWarp));
	const picking = $derived(hits.length > 0 && !st.targetsPending && (tunnels.length === 0 || searched));

	// 0 — всё пройдено.
	const current = $derived(
		!account ? 1 : running || (hits.length === 0 && tunnels.length === 0) ? 2 : picking ? 3 : 0,
	);
	const isOpen = (n: number) => opened[n] ?? (n === current || (n === 3 && picking));
	const toggle = (n: number) => (opened[n] = !isOpen(n));

	// Новый поиск раскладывает шаги заново: ход поиска, затем найденные узлы.
	$effect(() => {
		if (!manualRun) return;
		searched = true;
		opened = {};
	});

	const nodeText = (h: WarpHit) =>
		[hitPlace(h), h.pingMs > 0 ? m.warpscout_ms({ ms: h.pingMs }) : ''].filter(Boolean).join(', ') || h.endpoint;
	const searchSummary = $derived(
		!account
			? m.freevpn_step_search_wait()
			: best
				? m.freevpn_step_search_found({ n: hits.length, best: nodeText(best) })
				: m.freevpn_step_search_idle(),
	);
	const tunnelSummary = $derived(
		st.targetsPending
			? m.common_loading()
			: tunnels.length > 0
				? tunnels.map((t) => (t.running ? t.name : m.freevpn_step_tunnel_off({ name: t.name }))).join(', ')
				: st.targetsError
					? m.freevpn_step_tunnel_unknown()
					: m.freevpn_step_tunnel_wait(),
	);

	/** Туннель создан или переключён: узлы больше не нужны. */
	function tunnelReady(): void {
		searched = false;
		opened = {};
	}

	async function exportConf(h: WarpHit): Promise<void> {
		// Повторное нажатие, пока идёт первый экспорт, игнорируется.
		if (exportingEp) return;
		exportingEp = h.endpoint;
		const protocol = st.scanFilters.protocol;
		try {
			const req: WarpExportRequest = { endpoint: h.endpoint, colo: h.colo || undefined, protocol };
			if (protocol === 'awg' && h.awg) req.awg = h.awg;
			const res = await api.warpscoutExport(req);
			const filename = res.filename || 'warp.conf';
			const url = URL.createObjectURL(new Blob([res.content], { type: 'text/plain;charset=utf-8' }));
			const a = document.createElement('a');
			a.href = url;
			a.download = filename;
			document.body.appendChild(a);
			a.click();
			a.remove();
			URL.revokeObjectURL(url);
			notifications.success(m.warpscout_exported_conf_ok({ filename }));
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_export(), warpCause(e));
		} finally {
			exportingEp = '';
		}
	}
</script>

<div>
	<WarpStep
		n={1}
		title={m.freevpn_acct_title()}
		state={account ? 'done' : 'current'}
		summary={account ? accountTierLabel(account) : ''}
		open={isOpen(1)}
		openLabel={account ? m.freevpn_step_details() : undefined}
		ontoggle={() => toggle(1)}
	>
		<WarpAccountSection {st} />
	</WarpStep>

	<WarpStep
		n={2}
		title={m.freevpn_search_title()}
		state={current === 2 ? 'current' : hits.length > 0 ? 'done' : 'todo'}
		summary={searchSummary}
		open={isOpen(2)}
		openLabel={m.freevpn_step_configure()}
		ontoggle={() => toggle(2)}
	>
		{#snippet actions()}
			{#if account}
				<Button size="sm" loading={st.startingScan} disabled={!!st.scanBlocked} title={st.scanBlocked || undefined} onclick={() => st.startScan()}>
					{hits.length > 0 ? m.freevpn_search_again() : m.freevpn_search_start()}
				</Button>
			{/if}
		{/snippet}
		<WarpSearchSection {st} />
	</WarpStep>

	<WarpStep
		n={3}
		title={m.freevpn_step_tunnel()}
		state={current === 3 ? 'current' : tunnels.length > 0 ? 'done' : 'todo'}
		summary={tunnelSummary}
		open={hits.length > 0 && isOpen(3)}
		openLabel={hits.length > 0 ? m.freevpn_step_nodes() : undefined}
		ontoggle={() => toggle(3)}
	>
		{#snippet actions()}
			{#if tunnels.length > 0}<a class="kv-link" href="/tunnels">{m.freevpn_step_open_tunnels()}</a>{/if}
		{/snippet}
		{#if best}
			<p class="best">{m.freevpn_step_best({ node: nodeText(best) })}</p>
			<div class="kv-actions">
				<Button variant="primary" onclick={() => (createHit = best)}>{m.freevpn_step_create_best()}</Button>
			</div>
			<h3 class="kv-sub-title all">{m.freevpn_step_all_nodes()}<span class="kv-muted">{hits.length}</span></h3>
			<WarpHitsTable
				{hits}
				{showTgCol}
				oncreate={(h) => (createHit = h)}
				onswap={(h) => (swapHit = h)}
				onexport={exportConf}
			/>
		{/if}
	</WarpStep>
</div>

{#if createHit}
	<WarpCreateEditor {st} hit={createHit} ondone={tunnelReady} onclose={() => (createHit = null)} />
{:else if swapHit}
	<WarpSwapEditor {st} hit={swapHit} ondone={tunnelReady} onclose={() => (swapHit = null)} />
{/if}

<style>
	.best {
		margin: 0;
		font-size: 14px;
	}
	.all {
		margin: 20px 0 8px;
	}
</style>
