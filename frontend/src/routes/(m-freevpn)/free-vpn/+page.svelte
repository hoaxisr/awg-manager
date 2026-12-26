<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { ApiError } from '$lib/api/core';
	import { locale, m } from '$lib/i18n';
	import { LoadError, LoadingSpinner, ModuleDown, PageContainer, PageHeader } from '$lib/components/layout';
	import { ConfirmModal } from '$lib/components/ui';
	import {
		AutoswapEditor,
		SkipServersEditor,
		SwapHistory,
		WarpAdvanced,
		WarpDetail,
		WarpEmpty,
		WarpFailure,
		WarpProgress,
		WarpTable,
		apiErrorMessage,
		blockedReason,
		connectedSince,
		createFreeVpnState,
		errorReason,
		failure,
		fallbackStart,
		pageView,
		pickMode,
		quietEnd,
		retryTarget,
		runKey,
		runNews,
		saveCheck,
		saveConfig,
		setAutoswap,
		setTunnelEnabled,
		skipLabel,
		startGetWarp,
		steps,
		stopGetWarp,
		targetGone,
		unchecked,
		warpRows,
		type CheckPatch,
		type Failure,
		type GetWarpStart,
	} from '$lib/modules/freevpn';
	import { notifications } from '$lib/stores/notifications';
	import { createPersistedStore } from '$lib/stores/persisted';

	const HOME = '/free-vpn';

	const st = createFreeVpnState();
	onMount(() => st.start());

	const rows = $derived(st.data ? warpRows(st.targets, st.coreTunnels, st.data, st.masking) : []);
	const view = $derived(pageView(st, rows));
	const opened = $derived(rows.find((r) => r.id === $page.url.searchParams.get('t')));
	const detail = $derived(view === 'one' ? rows[0] : opened);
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
	const ended = $derived(gw ? failure(gw, $dismissed, st.kmodAvailable) : null);
	const gone = $derived(ended !== null && targetGone(ended, rows, st.tunnelsLoaded));
	const fail = $derived(ended === null || gone || connectedSince(ended, rows) ? null : ended);

	// Запрос запуска в пути; дальше занятость держит `running`.
	let starting = $state(false);
	const busy = $derived(starting || running);
	let stopping = $state('');
	let toggling = $state<string | null>(null);
	let editing = $state(false);
	let saving = $state(false);
	/** Подключение, у которого открыты «Если связь пропала» и «Смены сервера». */
	let tuning = $state('');
	let history = $state('');
	const tuned = $derived(rows.find((r) => r.id === tuning));
	const recalled = $derived(rows.find((r) => r.id === history));
	let autoStopping = $state(false);
	/** Смена сервера, ждущая согласия заменить свою маскировку подключения. */
	let asking = $state.raw<GetWarpStart | null>(null);

	const newWarp = (): GetWarpStart => ({ mode: pickMode(st.kmodAvailable) });
	const again = (f: Failure): GetWarpStart => {
		const targetId = retryTarget(f, rows);
		return targetId ? { targetId } : newWarp();
	};
	const reloadAll = () => Promise.all([st.reload(), st.reloadTunnels()]);
	const failed = (e: unknown) => void notifications.error(apiErrorMessage(e));

	function launch(req: GetWarpStart): void {
		if (busy) return;
		if (rows.find((r) => r.id === req.targetId)?.ownMasking) asking = req;
		else void run(req);
	}

	async function run(req: GetWarpStart): Promise<void> {
		asking = null;
		starting = true;
		try {
			await st.apply({ getWarp: await startGetWarp(req) });
		} catch (e) {
			failed(e);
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
			failed(e);
			stopping = '';
		}
		await st.reload();
	}

	async function toggle(id: string, on: boolean): Promise<void> {
		if (toggling !== null) return;
		toggling = id;
		try {
			await setTunnelEnabled(id, on);
		} catch (e) {
			failed(e);
		}
		await st.reloadTunnels();
		toggling = null;
	}

	async function saveSkip(excludeColos: string[]): Promise<void> {
		saving = true;
		try {
			const config = await saveConfig({ excludeColos });
			editing = false;
			void st.apply({ config });
		} catch (e) {
			failed(e);
		} finally {
			saving = false;
		}
	}

	async function autoOff(id: string): Promise<void> {
		autoStopping = true;
		try {
			void st.applyAutoswap(await setAutoswap(id, false));
		} catch (e) {
			failed(e);
		} finally {
			autoStopping = false;
		}
	}

	async function saveTuning(id: string, change: { enabled?: boolean; check?: CheckPatch }): Promise<void> {
		saving = true;
		try {
			if (change.check) {
				await saveCheck(id, change.check);
				void st.reloadTunnels();
			}
			if (change.enabled !== undefined) void st.applyAutoswap(await setAutoswap(id, change.enabled));
			tuning = '';
		} catch (e) {
			failed(e);
		} finally {
			saving = false;
		}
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

<PageContainer>
	<PageHeader description={m.m_freevpn_page_desc()} backTo={view === 'many' && detail ? HOME : undefined} />

	{#if st.down}
		<ModuleDown
			kind={st.down}
			title={m.nav_item_freevpn()}
			state={st.loadError instanceof ApiError ? String(st.loadError.details?.state ?? '') : ''}
			onretry={reloadAll}
		/>
	{:else if view === 'loading'}
		<LoadingSpinner />
	{:else}
		{#if st.loadError}
			<div class="error">
				<LoadError
					title={view === 'loadError' ? m.failure_not_loaded() : m.m_freevpn_outdated()}
					error={new Error(errorReason(st.loadError), { cause: st.loadError })}
					onretry={reloadAll}
				/>
			</div>
		{/if}
		{#if st.data && gw && (view !== 'loadError' || running || fail)}
			<section class="kv-section warp">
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
						onfallback={() => launch(fallbackStart(fail, pickMode(st.kmodAvailable)))}
						ondismiss={() => dismissed.set(fail.run)}
					/>
				{/if}
				{#if detail}
					<WarpDetail
						row={detail}
						checks={st.checks[detail.id] ?? []}
						locale={locale.current}
						toggling={toggling === detail.id}
						{busy}
						switching={running && gw.targetId === detail.id}
						stopping={autoStopping}
						ontoggle={(on) => toggle(detail.id, on)}
						onswitch={() => launch({ targetId: detail.id })}
						onautooff={() => autoOff(detail.id)}
						ontune={() => (tuning = detail.id)}
						onhistory={() => (history = detail.id)}
					>
						<WarpAdvanced
							row={detail}
							{skip}
							{busy}
							onskip={() => (editing = true)}
							onadd={view === 'one' ? () => launch(newWarp()) : undefined}
						/>
					</WarpDetail>
				{:else if view === 'many'}
					<WarpTable
						{rows}
						checks={st.checks}
						locale={locale.current}
						{toggling}
						{busy}
						ontoggle={toggle}
						onopen={(id) => goto(`${HOME}?t=${encodeURIComponent(id)}`)}
						onadd={() => launch(newWarp())}
					/>
				{:else if view === 'empty' && !running && fail?.outcome !== 'failed'}
					<WarpEmpty
						skip={st.data.config.excludeColos}
						locale={locale.current}
						blocked={blockedReason(st.data)}
						{busy}
						onget={() => launch(newWarp())}
					/>
				{/if}
			</section>
		{/if}
	{/if}
</PageContainer>

<!-- Вне выбора вида: перезапуск компонента не должен стереть несохранённую правку. -->
{#if st.data}
	<SkipServersEditor
		open={editing}
		codes={st.data.config.excludeColos}
		locale={locale.current}
		{saving}
		onsave={saveSkip}
		onclose={() => (editing = false)}
	/>
{/if}

{#if tuned?.auto && tuned.check}
	<AutoswapEditor
		auto={tuned.auto}
		check={tuned.check}
		locale={locale.current}
		{saving}
		onsave={(change) => saveTuning(tuned.id, change)}
		onclose={() => (tuning = '')}
	/>
{/if}

{#if recalled?.auto}
	<SwapHistory
		auto={recalled.auto}
		colo={recalled.colo}
		endpoint={recalled.endpoint}
		unchecked={unchecked(recalled)}
		locale={locale.current}
		onclose={() => (history = '')}
	/>
{/if}

<ConfirmModal
	open={asking !== null}
	title={m.m_freevpn_mask_title()}
	message={m.m_freevpn_mask_message({ name: nameOf(asking?.targetId) })}
	confirmLabel={m.m_freevpn_switch()}
	variant="primary"
	onConfirm={() => {
		if (asking) void run(asking);
	}}
	onClose={() => (asking = null)}
/>

<style>
	.error {
		margin-bottom: 24px;
	}
	/* Блок хода или отказа — над подключениями, а не вместо них. */
	.warp :global(.warp-box) {
		margin-bottom: 20px;
	}
	/* Порог общий с .kv-table: на телефоне кнопка раздела — во всю ширину. */
	@media (max-width: 760px) {
		.warp :global(.kv-actions > .btn) {
			flex: 1 1 auto;
		}
	}
</style>
