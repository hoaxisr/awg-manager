<!-- Вкладка WARP: аккаунт → поиск узла → туннель. Развёрнут текущий шаг, пройденные — строкой с итогом. -->
<script lang="ts">
	import { tick } from 'svelte';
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
	let rootEl = $state<HTMLElement | null>(null);

	const account = $derived(st.ws?.account ?? null);
	const scan = $derived(st.ws?.scan);
	const running = $derived(!!scan?.running);
	const manual = $derived((scan?.owner ?? 'manual') !== 'autopilot');
	const manualRun = $derived(running && manual);
	const hits = $derived(sortHits(scan?.hits));
	const best = $derived(hits.at(0));
	const showTgCol = $derived(st.scanFilters.requireTelegram || hits.some((h) => h.tgOk));
	const tunnels = $derived(st.targets.filter((t) => t.isWarp));
	// Туннель уже есть: давний поиск не разворачивает шаги, только начатый в этом посещении.
	const relevant = $derived(tunnels.length === 0 || st.searched);
	const picking = $derived(hits.length > 0 && !st.targetsPending && relevant);

	/** Чем плохо кончился поиск; пусто — идёт, не запускался или прошёл как надо. */
	const outcome = $derived(
		running || !manual
			? ''
			: scan?.error
				? m.freevpn_search_failed()
				: scan?.aborted
					? m.freevpn_search_stopped()
					: scan?.total && hits.length === 0
						? m.warpscout_empty_no_hits_title()
						: '',
	);
	// Видно и при готовом туннеле: иначе повторный поиск кончился бы молча.
	// Остановленный с находками сворачивается: дальше — выбрать узел из них.
	const unresolved = $derived(!!outcome && relevant && (hits.length === 0 || (!!scan?.error && picking)));

	// 0 — всё пройдено.
	const current = $derived(
		!account ? 1 : running || (hits.length === 0 && (tunnels.length === 0 || unresolved)) ? 2 : picking ? 3 : 0,
	);
	const isOpen = (n: number) => opened[n] ?? (n === current || (n === 2 && !!account && unresolved) || (n === 3 && picking));
	const toggle = (n: number) => (opened[n] = !isOpen(n));

	// Новый поиск раскладывает шаги заново: ход поиска, затем найденные узлы.
	$effect(() => {
		if (!manualRun) return;
		st.searched = true;
		opened = {};
	});

	const nodeText = (h: WarpHit) =>
		[hitPlace(h), h.pingMs > 0 ? m.warpscout_ms({ ms: h.pingMs }) : ''].filter(Boolean).join(', ') || h.endpoint;
	const searchSummary = $derived(
		!account
			? m.freevpn_step_search_wait()
			: scan && running
				? m.freevpn_search_progress({ done: scan.done, total: scan.total, found: hits.length })
				: [outcome, best ? m.freevpn_step_search_found({ n: hits.length, best: nodeText(best) }) : ''].filter(Boolean).join('. ') ||
					m.freevpn_step_search_idle(),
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
	async function tunnelReady(): Promise<void> {
		st.searched = false;
		opened = {};
		await st.reloadAll();
		await focusActive();
	}

	/** Нажатая кнопка исчезла вместе с шагом: фокус — на заголовок шага, который теперь идёт. */
	async function focusActive(): Promise<void> {
		await tick();
		if (document.activeElement && document.activeElement !== document.body) return;
		const steps = rootEl?.querySelectorAll('section');
		const active = rootEl?.querySelector('[aria-current="step"]') ?? steps?.[steps.length - 1];
		active?.querySelector<HTMLElement>('h2')?.focus();
	}

	async function search(): Promise<void> {
		await st.startScan();
		await focusActive();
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

<div bind:this={rootEl}>
	<WarpStep
		n={1}
		title={m.freevpn_acct_title()}
		state={account ? 'done' : 'current'}
		summary={account ? accountTierLabel(account) : ''}
		open={isOpen(1)}
		openLabel={account ? m.freevpn_step_details() : undefined}
		ontoggle={() => toggle(1)}
	>
		<WarpAccountSection {st} onready={focusActive} />
	</WarpStep>

	<WarpStep
		n={2}
		title={m.freevpn_search_title()}
		state={current === 2 ? 'current' : hits.length > 0 && !scan?.error ? 'done' : 'todo'}
		summary={searchSummary}
		open={isOpen(2)}
		openLabel={m.freevpn_step_configure()}
		ontoggle={() => toggle(2)}
	>
		{#snippet actions()}
			{#if account && !running}
				<Button size="sm" loading={st.startingScan} disabled={!!st.scanBlocked} title={st.scanBlocked || undefined} onclick={search}>
					{hits.length > 0 || outcome ? m.freevpn_search_again() : m.freevpn_search_start()}
				</Button>
			{/if}
		{/snippet}
		<WarpSearchSection {st} onstart={search} />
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
			{#if tunnels.length > 0}
				<a class="kv-link" href="/tunnels" aria-label="{m.freevpn_step_open_tunnels()}: {tunnels.map((t) => t.name).join(', ')}">
					{m.freevpn_step_open_tunnels()}
				</a>
			{/if}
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
