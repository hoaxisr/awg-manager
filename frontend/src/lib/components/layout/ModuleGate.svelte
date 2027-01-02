<!-- Состояние компонента на месте его страницы (panel.md B20). -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { coreFetch } from '$lib/api/core';
	import { onStream } from '$lib/api/events';
	import { installModule, type CatalogView, type KeepSettings, type Progress } from '$lib/api/coreModules';
	import { Badge, Button, StatusDot } from '$lib/components/ui';
	// Из файлов, а не из barrel: иначе вся страница «Обновлений» уехала бы в кусок оболочки.
	import ComponentActions, { runAction } from '$lib/components/updates/ComponentActions.svelte';
	import ComponentReason from '$lib/components/updates/ComponentReason.svelte';
	import { handOver } from '$lib/components/updates/thirdPartyUpload.svelte';
	import { DOT } from '$lib/components/ui/tones';
	import FailureNotice from '$lib/components/updates/FailureNotice.svelte';
	import VersionBlock from '$lib/components/updates/VersionBlock.svelte';
	import { blockOf } from '$lib/components/updates/versions';
	import { Request } from '$lib/utils/request.svelte';
	import { activeSteps, failures, progressText, refusal, stateStatus, stepStatus, titleOf, type Status } from '$lib/components/updates/view';
	import { locale, m } from '$lib/i18n';
	import type { GateCard } from '$lib/shell/gate';
	import { catalog } from '$lib/stores/moduleCatalog';
	import { modules } from '$lib/stores/modules';
	import { formatBytes } from '$lib/utils/format';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';
	import LoadingSpinner from './LoadingSpinner.svelte';
	import PageContainer from './PageContainer.svelte';
	import PageHeader from './PageHeader.svelte';
	import PageProblem from './PageProblem.svelte';
	import SaveError from './SaveError.svelte';

	let { gate }: { gate: GateCard } = $props();

	const row = $derived(gate.row);
	const data = $derived($catalog.data);
	const list = $derived($modules.data ?? []);
	const titleFor = (name: string) =>
		titleOf(name, list, data ?? ({ modules: [], operation: null } as unknown as CatalogView), locale.current);

	const known = $derived(row ?? gate.entry ?? gate.external);
	const named = $derived(known ?? (gate.operation?.name === gate.module ? gate.operation : undefined));
	const title = $derived(gate.view === 'unknown' ? m.page_not_found() : (named?.title?.[locale.current] ?? gate.module));
	const description = $derived(known?.description[locale.current]);

	let progress = $state.raw<Progress | null>(null);
	let tunnel = $state.raw<{ id: string; name: string }>();
	let alive = true;
	onMount(() => {
		const off = onStream('modules:progress', (p) => (progress = p as Progress));
		return () => {
			alive = false;
			off();
		};
	});
	// Ход прежней операции к следующей не относится.
	$effect(() => {
		if (data && !data.operation) progress = null;
	});

	$effect(() => {
		const dep = row?.waitingFor;
		if (dep?.kind !== 'tunnel') return;
		coreFetch<{ id: string; name: string }[]>('/api/tunnels').then(
			(all) => (tunnel = all.find((t) => t.id === dep.id)),
			// Без имени в строке состояния остаётся номер: отдельного отказа о нём не нужно.
			() => {},
		);
	});

	const shown = $derived.by((): Status => {
		if (gate.view === 'busy') {
			const step = data && activeSteps(data).find((s) => s.name === gate.module);
			if (step) return stepStatus(step, progress);
			// Загрузка новой версии стороннего — не шаг набора; операция у ядра одна, и ход — её.
			return { tone: 'busy', status: progress ? progressText(progress) : m.components_third_probing(), more: null };
		}
		if (!row) return { tone: 'off', status: m.components_mark_absent(), more: null };
		const name = tunnel?.id === row.waitingFor?.id ? tunnel?.name : undefined;
		return stateStatus(row, titleFor, name);
	});

	const operating = $derived(Boolean(data?.operation));
	/** Версия из списка не для этого AWG Manager: ставить нечего. */
	const block = $derived(gate.view === 'absent' ? blockOf(gate.entry) : null);
	/** Есть кнопка, которую гасит чужая операция. */
	const lays = $derived(
		gate.view === 'absent' ? !gate.external : Boolean(row?.actions.some((a) => a === 'install' || a === 'uninstall')),
	);

	const failed = $derived.by(() => {
		const f = data && failures(list, data, locale.current).find((f) => f.name === gate.module);
		// «Установить» или «Обновить» ниже — тот же повтор.
		const again = gate.view === 'absent' ? !gate.external : row?.actions.includes('install');
		return f && again && f.settings === null ? { ...f, actions: f.actions.filter((a) => a !== 'retry') } : f;
	});

	const acts = new Request();

	/** Загрузка, права и подтверждение — в окне на «Обновлениях». */
	function updateFromFile(file: File): void {
		handOver(file);
		void goto(UPDATES_HREF);
	}

	async function act(action: string, settings: KeepSettings): Promise<void> {
		const third = action === 'install' && row?.source === 'thirdParty';
		const name = gate.module;
		const done = await acts.run(() => (row ? runAction(name, action, settings) : installModule(name)));
		await Promise.all([modules.refetch(), catalog.refetch()]);
		// Обновление стороннего скачивается и ждёт подтверждения прав: оно на «Обновлениях».
		const probed = $catalog.data?.pending || $catalog.data?.operation?.kind === 'probe';
		if (alive && done && third && probed) void goto(UPDATES_HREF);
	}
</script>

<svelte:head><title>{title} - AWG Manager</title></svelte:head>

{#if gate.view === 'unknown'}
	<PageProblem status={404} />
{:else}
	<PageContainer width="narrow">
		<PageHeader {title} {description} />
		<section class="kv-section">
			<div class="state">
				{#if shown.tone === 'busy'}<LoadingSpinner size="sm" />{:else}<StatusDot variant={DOT[shown.tone]} />{/if}
				<span role="status">{shown.status}</span>
				{#if row?.source === 'thirdParty' || gate.external}<Badge>{m.components_third_party()}</Badge>{/if}
			</div>
			{#if row && gate.view !== 'busy'}<ComponentReason {row} status={shown.status} fold />{/if}
			{#if gate.view === 'outdated' && row?.actions.includes('install')}<p>{m.components_gate_outdated()}</p>{/if}
			{#if gate.view === 'absent'}
				{#if gate.external}
					<p>{m.components_gate_external()}</p>
				{:else if gate.entry}
					<p class="muted">{m.components_takes({ size: formatBytes(gate.entry.diskBytes, 1) })}</p>
				{/if}
			{/if}
			{#if failed}
				<FailureNotice failure={failed} title={titleFor} {operating} reload={() => catalog.refetch()} />
			{/if}
			{#if acts.error}
				<div class="refused"><SaveError title={m.failure_not_done()} {...refusal(acts.error, titleFor)} /></div>
			{/if}
			{#if gate.view === 'busy'}
				<p class="muted">{gate.operation?.kind === 'uninstall' ? m.components_leave_removal() : m.components_leave_install()}</p>
			{:else if operating && lays}
				<p class="muted">{m.components_gate_operating()}</p>
			{/if}
			{#if block}
				<p><VersionBlock {block} /></p>
			{:else if gate.view === 'absent'}
				<div class="kv-actions">
					{#if gate.external}
						<Button variant="primary" size="md" href={UPDATES_HREF}>{m.components_third_install()}</Button>
					{:else}
						<Button
							variant="primary"
							size="md"
							loading={acts.busy}
							disabled={operating}
							onclick={() => void act('install', 'keep')}>{m.components_third_install()}</Button
						>
					{/if}
				</div>
			{:else if row}
				<ComponentActions
					{row}
					{title}
					busy={acts.busy}
					{operating}
					page
					update={data?.modules.some((e) => e.name === row.name && e.update)}
					onaction={(a, s) => void act(a, s)}
					fromFile={data?.installed[row.name]?.relink ? updateFromFile : undefined}
				/>
			{/if}
		</section>
	</PageContainer>
{/if}

<style>
	.state {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px;
		color: var(--color-text-primary);
		overflow-wrap: anywhere;
	}

	p {
		margin: 12px 0 0;
		overflow-wrap: anywhere;
	}

	.muted {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.refused {
		margin-top: 14px;
	}

	.kv-actions {
		margin-top: 16px;
	}
</style>
