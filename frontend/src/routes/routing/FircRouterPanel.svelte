<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/stores';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { notifications } from '$lib/stores/notifications';
	import { singboxRouter as singboxRouterStore } from '$lib/stores/singboxRouter';
	import { fircStatus, fircStatusError, refreshFircStatus, watchFircStatus } from '$lib/stores/firc';
	import { LoadingSpinner } from '$lib/components/layout';
	import { pauseJournal } from '$lib/firc-ui/data/events.svelte';
	import { Badge, Button, ConfirmModal, IconButton, StatusDot, Toggle } from '$lib/components/ui';
	import { FircCatalogButton, FircStateCard, type FircStateCardAction } from '$lib/components/firc';
	import FircUiRoot from '$lib/firc-ui/FircUiRoot.svelte';
	import { RoutesMigrationModal } from '$lib/components/routesmigrate';
	import type { RoutesMigrationState } from '$lib/types/routesmigrate';
	import { RotateCw, Power } from 'lucide-svelte';
	import { fircWebUiUrl, type FircControlAction, type FircStatus } from '$lib/types/firc';
	import { fircSubTab, type FircSubTab } from './fircSubTab';

	// Начальная подвкладка — из ссылки «Открыть» на странице туннелей (?firc=tunnels).
	let fircUiTab = $state<FircSubTab>(fircSubTab($page.url.searchParams.get('firc')));
	let busy = $state(false);
	let confirmSwitch = $state(false);

	let migration = $state<RoutesMigrationState | null>(null);
	let reportOpen = $state(false);

	// Отчёт о переносе правил NDMS: сбой чтения не мешает панели.
	const loadMigration = () => api.routesMigrationGet().then((s) => (migration = s)).catch(() => undefined);

	onMount(() => {
		void loadMigration();
		const offMigration = onResourceInvalidated('routesMigration', () => void loadMigration());
		const offStatus = watchFircStatus();
		return () => {
			offMigration();
			offStatus();
		};
	});

	const st = $derived($fircStatus);
	const ready = $derived(st?.state === 'ready');
	// Запуск — пакета firc; стоп — ещё и неподдерживаемой версии (иначе sing-box
	// не разблокировать). При конфликте с sing-box — только выбор из двух (п. 6.5).
	const canStart = $derived(ready && !st?.selected && !st?.conflict);
	const canStop = $derived(ready ? !!st?.selected : st?.state === 'unsupported' && (st.running || st.selected));
	// Демон поднят мимо панели (поставлен или запущен при работающей панели):
	// конфликт ищется только на её старте, поэтому — «Стоп» рядом с «Запустить».
	const strayRunning = $derived(ready && !!st?.running && !st.selected && !st.conflict);
	const canRestart = $derived(ready && !!st?.selected);
	const webUrl = $derived(st ? fircWebUiUrl(st.webUi.port, window.location) : null);

	const STATE_LABEL: Record<FircStatus['state'], (s: FircStatus) => string> = {
		absent: () => m.firc_pkg_state_absent(),
		ready: (s) => m.firc_pkg_state_ready({ version: s.version ?? '' }),
		unsupported: () => m.firc_pkg_state_unsupported(),
	};

	async function run(fn: () => Promise<FircStatus | void>, ok?: string) {
		if (busy) return;
		busy = true;
		try {
			const next = await fn();
			if (next) fircStatus.set(next);
			if (ok && !confirmSwitch) notifications.success(ok);
		} catch (e) {
			notifications.error((e as Error).message || m.firc_router_daemon_control_failed());
		} finally {
			busy = false;
		}
	}

	function control(action: FircControlAction, stopBox = false) {
		const ok = action === 'start' ? m.firc_router_daemon_started() : action === 'stop' ? m.firc_router_daemon_stopped() : undefined;
		return run(async () => {
			const resume = pauseJournal();
			let next: FircStatus;
			try {
				if (stopBox) await api.singboxControl('stop');
				next = await api.fircControl(action);
			} catch (e) {
				if (!stopBox && action === 'start' && (e as { body?: { code?: string } })?.body?.code === 'SINGBOX_ACTIVE') {
					confirmSwitch = true;
					return;
				}
				if (stopBox) {
					const actual = await api.fircGetStatus().catch(() => null);
					if (actual) fircStatus.set(actual);
					if (actual && !actual.selected && !actual.running && !actual.conflict) {
						await api.singboxControl('start');
					}
				}
				throw e;
			} finally {
				resume();
			}
			// Смена движка меняет и настройки sing-box: их стор подсказок не слушает.
			if (action !== 'restart') void singboxRouterStore.reloadSettings();
			return next;
		}, ok);
	}

	function stateCardAction(action: FircStateCardAction) {
		if (action === 'install' || action === 'upgrade') return run(() => api.fircPackageOp(action));
		return control(action);
	}

	const setWebUi = (on: boolean) => run(() => api.fircSetWebUi(on));
</script>

{#if !st && $fircStatusError}
	<div class="firc-load-error" role="alert">
		<span>{m.firc_router_load_failed({ error: $fircStatusError })}</span>
		<Button size="sm" variant="secondary" onclick={() => void refreshFircStatus().catch(() => undefined)}>{m.common_retry()}</Button>
	</div>
{:else if !st}
	<LoadingSpinner />
{:else}
	<div class="firc-panel">
		<header class="firc-strip">
			<div class="firc-strip-title">
				<h2 class="title">{m.firc_router_title()}</h2>
				<Badge variant={st.state === 'ready' ? 'default' : st.state === 'unsupported' ? 'warning' : 'muted'} size="xs" mono>
					{STATE_LABEL[st.state](st)}
				</Badge>
				{#if st.state !== 'absent'}
					<span class="firc-run">
						<StatusDot variant={st.running ? 'success' : 'muted'} size="sm" />
						{st.running ? m.firc_daemon_running() : m.firc_daemon_stopped()}
					</span>
				{/if}
				{#if st.selected}<Badge variant="accent" size="xs">{m.firc_router_active_engine()}</Badge>{/if}
			</div>
			<div class="firc-strip-tools">
				{#if migration?.report}
					<Button variant="ghost" size="sm" onclick={() => (reportOpen = true)}>{m.routes_migration_report_link()}</Button>
				{/if}
				{#if canRestart}
					<IconButton size="md" onclick={() => control('restart')} disabled={busy} title={m.firc_router_restart()} ariaLabel={m.firc_router_restart()}>
						<RotateCw size={15} />
					</IconButton>
				{/if}
				{#if canRestart && st.running && !st.conflict}
					<FircCatalogButton />
				{/if}
				{#if canStop || strayRunning}
					<Button variant="secondary" size="sm" onclick={() => control('stop')} disabled={busy}>
						{#snippet iconBefore()}<Power size={15} />{/snippet}
						{m.firc_router_stop()}
					</Button>
				{/if}
				{#if canStart}
					<Button variant="primary" size="sm" onclick={() => control('start')} disabled={busy}>
						{#snippet iconBefore()}<Power size={15} />{/snippet}
						{m.firc_router_start()}
					</Button>
				{/if}
			</div>
			{#if ready && !st.conflict}
				<div class="firc-webui">
					<Toggle checked={st.webUi.enabled} onchange={setWebUi} disabled={busy} label={m.firc_pkg_webui()} ariaLabel={m.firc_pkg_webui()} size="sm" />
					{#if st.running && !st.webUi.enabled}
						<span class="firc-webui-hint">{m.firc_pkg_webui_off_hint()}</span>
					{:else if st.running && webUrl}
						<a class="firc-webui-hint" href={webUrl} target="_blank" rel="noopener noreferrer">{m.firc_pkg_webui_open({ port: st.webUi.port ?? 0 })}</a>
					{/if}
				</div>
			{/if}
		</header>

		{#if st.conflict}
			<FircStateCard kind="conflict" status={st} {busy} onaction={stateCardAction} />
		{/if}

		{#if st.state === 'absent'}
			<FircStateCard kind="absent" status={st} {busy} onaction={stateCardAction} />
		{:else if st.state === 'unsupported'}
			<FircStateCard kind="unsupported" status={st} {busy} onaction={stateCardAction} />
		{/if}

		{#if ready && !st.running}
			<p role="status">{m.firc_editor_stopped()}</p>
		{:else if ready}
			<FircUiRoot bind:tab={fircUiTab} tabs={['groups', 'tunnels', 'logs', 'settings']} />
		{/if}
	</div>
{/if}

{#if confirmSwitch}
	<ConfirmModal
		open
		title={m.firc_switch_action()}
		message={m.firc_switch_confirm()}
		confirmLabel={m.firc_switch_action()}
		{busy}
		onConfirm={() => {
			confirmSwitch = false;
			return control('start', true);
		}}
		onClose={() => (confirmSwitch = false)}
	/>
{/if}

{#if migration?.report}
	<RoutesMigrationModal open={reportOpen} data={migration} onclose={() => (reportOpen = false)} />
{/if}

<style>
	.firc-panel {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		margin-top: 0.25rem;
		min-width: 0;
		max-width: 100%;
	}

	.firc-strip {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.5rem var(--sp-4, 1rem);
		padding-bottom: var(--sp-3, 0.75rem);
		border-bottom: 1px solid var(--border);
	}

	.firc-strip-title {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.5rem;
		flex: 1 1 auto;
		min-width: 0;
	}

	.title {
		margin: 0;
		font-size: var(--fs-h3, 1.125rem);
		font-weight: 600;
		color: var(--text-primary);
		line-height: 1.25;
	}

	.firc-run {
		display: inline-flex;
		align-items: center;
		gap: 0.375rem;
		font-size: 0.75rem;
		color: var(--text-muted);
	}

	.firc-strip-tools {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px;
	}

	.firc-webui {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.5rem 0.75rem;
		flex-basis: 100%;
		min-width: 0;
	}

	.firc-load-error {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.75rem;
		margin-top: 0.25rem;
		font-size: var(--fs-sm, 0.8125rem);
		color: var(--danger, #f7768e);
	}

	.firc-webui-hint {
		font-size: var(--fs-sm, 0.8125rem);
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}
</style>
