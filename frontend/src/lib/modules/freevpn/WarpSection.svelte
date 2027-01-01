<!-- Раздел «Cloudflare WARP»: получение, подключения и настройки поиска. Живёт и пока страница грузится:
     перезапуск компонента стёр бы несохранённую правку. -->
<script lang="ts">
	import { locale, m } from '$lib/i18n';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { createPersistedStore } from '$lib/stores/persisted';
	import { autoBackend } from '$lib/utils/backendAvailability';
	import { startGetWarp, stopGetWarp, type GetWarpStart } from './api';
	import { notifyFailed, type TunnelControls } from './controls.svelte';
	import { skipLabel } from './places';
	import type { WarpRow } from './rows';
	import { scanViaLabel } from './scanVia';
	import SearchSettings from './SearchSettings.svelte';
	import { keptRow, NO_FASTER, slowness } from './slow';
	import type { FreeVpnState } from './state.svelte';
	import StateNotice from './StateNotice.svelte';
	import {
		blockedReason,
		connectedSince,
		failure,
		fallbackStart,
		quietEnd,
		retryTarget,
		runKey,
		runNews,
		steps,
		targetGone,
		targetMode,
		type Failure,
		type PageView,
	} from './view';
	import VpnDetail from './VpnDetail.svelte';
	import WarpAdvanced from './WarpAdvanced.svelte';
	import WarpEmpty from './WarpEmpty.svelte';
	import WarpFailure from './WarpFailure.svelte';
	import WarpProgress from './WarpProgress.svelte';
	import WarpTable from './WarpTable.svelte';

	interface Props {
		st: FreeVpnState;
		controls: TunnelControls;
		rows: WarpRow[];
		view: PageView;
		/** Подключение подробного вида. */
		detail?: WarpRow;
		onopen: (id: string) => void;
	}

	let { st, controls, rows, view, detail, onopen }: Props = $props();

	const skip = $derived(skipLabel(st.data?.config.excludeColos ?? [], locale.current));
	const nameOf = (id = '') => rows.find((r) => r.id === id)?.name ?? '';

	function progressTitle(targetId = ''): string {
		if (!targetId) return m.m_freevpn_progress_leave();
		const name = nameOf(targetId);
		return name ? m.m_freevpn_progress_swap({ name }) : m.m_freevpn_progress_swap_unnamed();
	}

	const gw = $derived(st.data?.getWarp);
	const running = $derived(gw?.running ?? false);
	// Модуль помнит итог и на следующий день, браузер — какой запуск закрыли и о каком уже сказали.
	const lastRun = { defaultValue: '', deserialize: (raw: string) => raw, serialize: (run: string) => run };
	const dismissed = createPersistedStore('awgm.freevpn.dismissed', lastRun);
	const told = createPersistedStore('awgm.freevpn.warned', lastRun);
	const ended = $derived(gw ? failure(gw, $dismissed, st.system) : null);
	const gone = $derived(ended !== null && targetGone(ended, rows, st.tunnelsLoaded));
	/** Не отказ: быстрее нынешнего сервера не нашлось, подключение работает на нём. */
	const kept = $derived(gw && ended ? keptRow(ended, gw.startedAtUnix, rows) : undefined);
	const fail = $derived(ended === null || ended.code === NO_FASTER || gone || connectedSince(ended, rows) ? null : ended);

	// Запрос запуска в пути; дальше занятость держит `running`.
	let starting = $state(false);
	const busy = $derived(starting || running);
	let stopping = $state('');
	let editing = $state<'skip' | 'via' | null>(null);
	/** Смена сервера, ждущая согласия заменить свою маскировку подключения. */
	let asking = $state.raw<GetWarpStart | null>(null);

	const again = (f: Failure): GetWarpStart => {
		const targetId = retryTarget(f, rows);
		return targetId ? { targetId } : {};
	};

	function launch(req: GetWarpStart): void {
		if (busy) return;
		if (rows.find((r) => r.id === req.targetId)?.ownMasking) asking = req;
		else void run(req);
	}

	async function run(req: GetWarpStart): Promise<void> {
		asking = null;
		starting = true;
		try {
			// Вид называем только новому туннелю: у имеющегося он свой.
			const start = req.targetId ? req : { ...req, mode: targetMode(autoBackend(await st.readSystem())) };
			await st.apply({ getWarp: await startGetWarp(start) });
		} catch (e) {
			notifyFailed(e);
			// Отказ «уже идёт» — запуск из другой вкладки: покажем его ход.
			await st.reload();
		} finally {
			starting = false;
		}
	}

	async function stop(runId: number): Promise<void> {
		stopping = gw ? runKey(gw) : '';
		try {
			await stopGetWarp(runId);
		} catch (e) {
			notifyFailed(e);
			stopping = '';
		}
		await st.reload();
	}

	// Ход операции здесь видели: без слов он исчезнуть не должен.
	let watched = false;
	$effect(() => {
		if (!gw) return;
		if (gw.running) {
			watched = true;
			return;
		}
		const news = runNews(gw);
		if (news && runKey(gw) !== $told) {
			$told = runKey(gw);
			notifications.warning(news);
		} else if (watched && !news) {
			// Список не перечитан — есть ли подключение, пока неизвестно.
			if (ended && st.loadError) return;
			if (gone) notifications.warning(m.m_freevpn_swap_gone());
			else if (stopping !== runKey(gw) && quietEnd(gw)) notifications.warning(quietEnd(gw));
		}
		watched = false;
	});

	$effect(() => {
		if (!asking || rows.some((r) => r.id === asking?.targetId)) return;
		asking = null;
		notifications.warning(m.m_freevpn_swap_gone());
	});
</script>

{#if st.data && gw && view !== 'loading' && (view !== 'loadError' || running || fail)}
	<section class="kv-section">
		<h2 class="kv-title">Cloudflare WARP</h2>
		{#if running}
			<WarpProgress
				steps={steps(gw)}
				title={progressTitle(gw.targetId)}
				runId={gw.runId}
				stopping={stopping === runKey(gw)}
				onstop={stop}
			/>
		{:else if fail}
			<WarpFailure
				failure={fail}
				name={st.loadError ? '' : nameOf(fail.targetId)}
				accountSaved={st.data.account !== null}
				{busy}
				dismissible={rows.length > 0 || fail.outcome === 'unknown'}
				locale={locale.current}
				onretry={() => launch(again(fail))}
				onfallback={() => launch(fallbackStart(fail))}
				ondismiss={() => dismissed.set(fail.run)}
			/>
		{:else if kept && ended}
			{@const slow = slowness(kept)}
			<StateNotice tone="warn" alert text={slow ? ended.text : detail ? '' : m.m_freevpn_fail_swap_kept({ name: kept.name })}>
				{slow ? slow.title : ended.text}
				{#snippet action()}
					<Button variant="link" onclick={() => dismissed.set(ended.run)}>{m.common_close()}</Button>
				{/snippet}
			</StateNotice>
		{/if}
		{#if detail}
			<VpnDetail
				row={detail}
				checks={st.checks[detail.id] ?? []}
				locale={locale.current}
				{busy}
				switching={running && gw.targetId === detail.id}
				explained={!running && kept?.id === detail.id}
				{...controls.for(detail.id)}
				onswitch={() => launch({ targetId: detail.id })}
			>
				<WarpAdvanced
					row={detail}
					{skip}
					{busy}
					via={scanViaLabel(st.data.config.scanInterface, st.routes)}
					onskip={() => (editing = 'skip')}
					onvia={() => {
						editing = 'via';
						// Подключение могло появиться или упасть без события для этой страницы.
						void st.reloadTunnels();
					}}
					onadd={view === 'one' ? () => launch({}) : undefined}
				/>
			</VpnDetail>
		{:else if view === 'many'}
			<WarpTable
				{rows}
				checks={st.checks}
				locale={locale.current}
				toggling={controls.toggling}
				{busy}
				ontoggle={controls.toggle}
				{onopen}
				onadd={() => launch({})}
			/>
		{:else if view === 'empty' && !running && fail?.outcome !== 'failed'}
			<WarpEmpty
				skip={st.data.config.excludeColos}
				locale={locale.current}
				blocked={blockedReason(st.data)}
				{busy}
				onget={() => launch({})}
			/>
		{/if}
	</section>
{/if}

<!-- Вне выбора вида: перезапуск компонента не должен стереть несохранённую правку. -->
{#if st.data}
	<SearchSettings
		bind:open={editing}
		config={st.data.config}
		routes={st.routes}
		locale={locale.current}
		onsaved={(config) => void st.apply({ config })}
		onerror={notifyFailed}
	/>
{/if}

<ConfirmModal
	open={asking !== null}
	title={m.m_freevpn_mask_title()} secondary={m.m_freevpn_switch_keeps()}
	message={m.m_freevpn_mask_message({ name: nameOf(asking?.targetId) })}
	confirmLabel={m.m_freevpn_switch()}
	variant="primary"
	onConfirm={() => {
		if (asking) void run(asking);
	}}
	onClose={() => (asking = null)}
/>
