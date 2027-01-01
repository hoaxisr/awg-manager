<!-- Раздел «Компоненты»: установленные, ход установки, отказы. Меняют набор — в окне (`onpick`). -->
<script lang="ts">
	import { abortOperation, hideThirdError, type KeepSettings } from '$lib/api/coreModules';
	import { locale, m } from '$lib/i18n';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, StatusDot } from '$lib/components/ui';
	import { DOT } from '$lib/components/ui/tones';
	import { formatBytes } from '$lib/utils/format';
	import { runAction } from './ComponentActions.svelte';
	import ComponentStateModal from './ComponentStateModal.svelte';
	import type { ComponentsState } from './componentsState.svelte';
	import EngineSwapNotice from './EngineSwapNotice.svelte';
	import FailureNotice from './FailureNotice.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import { handOver } from './thirdPartyUpload.svelte';
	import { failures, progressText, refusal, tableRows, thirdFailure, titleOf } from './view';

	interface Props {
		state: ComponentsState;
		/** Открыть окно набора; там же ход и итог загрузки стороннего. */
		onpick: () => void;
	}

	// `state` в разметке занял бы имя руны.
	let { state: components, onpick }: Props = $props();

	const list = $derived(components.list ?? []);
	const catalog = $derived(components.catalog);
	const rows = $derived(catalog ? tableRows(list, catalog, components.progress, locale.current) : []);
	const failed = $derived(catalog ? failures(list, catalog, locale.current) : []);
	const title = (name: string) => (catalog ? titleOf(name, list, catalog, locale.current) : name);
	const thirdFailed = $derived(catalog && thirdFailure(catalog, title, locale.current));

	/** «Скрыть» у отказа стороннего: до перечитывания он ещё на странице. */
	const hides = new Request();
	const thirdError = $derived(JSON.stringify(catalog?.probeError ?? null));
	/** Что скрывали: сменилось или исчезло — отказ «Скрыть» к новой плашке не относится. */
	let hidden = $state<string | null>(null);
	$effect(() => {
		if (hidden !== thirdError) hidden = null;
	});
	function hide(): void {
		hidden = thirdError;
		void hides.run(() => hideThirdError().then(() => components.reload()));
	}

	/** Сторонний, которым занимаются в окне набора: качается или ждёт решения. */
	const waiting = $derived.by(() => {
		if (catalog?.operation?.kind === 'probe') return components.progress ? progressText(components.progress) : m.components_third_probing();
		if (!catalog?.pending) return null;
		return catalog.pending.same ? m.components_third_same() : m.components_third_waiting({ name: catalog.pending.title[locale.current] });
	});

	// Загрузка стороннего набора не меняет: она идёт и отменяется в окне.
	const operation = $derived(['install', 'uninstall'].includes(catalog?.operation?.kind ?? '') ? catalog!.operation : null);
	/** Слот держит резервная копия или обновление панели: набор менять нельзя, а идёт не установка компонента. */
	const held = $derived(['backup', 'restore', 'core'].includes(catalog?.operation?.kind ?? ''));
	const removing = $derived(
		operation !== null && (operation.steps.length > 0 ? operation.steps : [operation]).every((s) => s.kind === 'uninstall'),
	);

	/**
	 * Операция, которую отменяли: кнопка занята, пока та не закончится или ядро не откажет. Сбрасывать номер незачем:
	 * другой операции он не достанется и после перезапуска ядра.
	 */
	let abortedId = $state<number | null>(null);
	const aborts = new Request();
	const mine = $derived(operation !== null && operation.id === abortedId);
	const aborting = $derived(mine && !aborts.error);

	function abort(id: number): void {
		if (aborting || aborts.busy) return;
		abortedId = id;
		// Перечитать до отказа: опоздавшая отмена говорит об операции, которой уже нет, и показывать нечего.
		void aborts.run(async () => {
			try {
				await abortOperation(id);
			} finally {
				await components.reload();
			}
		});
	}

	/** Чьё окно причины открыто. */
	let openName = $state<string | null>(null);
	const openRow = $derived(list.find((r) => r.name === openName));
	const openShown = $derived(rows.find((r) => r.name === openName));
	// Строка исчезла — иначе окно открылось бы само, когда компонент поставят снова.
	$effect(() => {
		if (!openRow) openName = null;
	});
	const acts = new Request();
	/** Чьё действие в `acts`: окно успевают сменить, пока ядро отвечает. */
	let actedName = $state<string | null>(null);
	const actedHere = $derived(actedName === openName);
	// Компонента уже нет — отказ о нём ничего не говорит: обрыв ответа на удаление, которое прошло.
	$effect(() => {
		if (acts.error && !list.some((r) => r.name === actedName)) acts.error = null;
	});

	function close(): void {
		// Отказ, показанный в этом окне, прочитан.
		if (actedHere) acts.error = null;
		openName = null;
	}

	/** Выбранный файл уходит в окно набора: там загрузка, права и подтверждение. */
	function updateFromFile(file: File): void {
		handOver(file);
		close();
		onpick();
	}

	async function act(name: string, action: string, settings: KeepSettings): Promise<void> {
		actedName = name;
		const done = await acts.run(() => runAction(name, action, settings));
		const here = done && openName === name;
		if (here) openName = null;
		await components.reload();
		// Обновление стороннего сначала скачивается: ход, итог и подтверждение — в окне набора.
		const third = here && action === 'install' && list.some((r) => r.name === name && r.source === 'thirdParty');
		if (third && (catalog?.pending || catalog?.operation?.kind === 'probe')) onpick();
	}

</script>

<section class="kv-section">
	<h2 class="kv-title">{m.components_title()}</h2>
	<p class="kv-desc">{m.components_desc()}</p>

	<!-- Обновление панели само останавливает ядро: его молчание тогда не отказ. -->
	{#if components.reloadError && catalog?.operation?.kind !== 'core'}
		<LoadError title={m.components_reload_failed()} error={components.reloadError} onretry={() => components.reload()} />
	{/if}

	<EngineSwapNotice state={components} />
	{#each failed as f (f.name)}
		<FailureNotice
			failure={f}
			{title}
			operating={Boolean(catalog?.operation)}
			reload={() => components.reload()}
			onswap={(swap) => (components.swap = swap)}
		/>
	{/each}
	{#if thirdFailed}
		<FailureNotice failure={thirdFailed}>
			<div class="kv-links">
				<Button variant="link" disabled={hides.busy} onclick={hide}>{m.common_hide()}</Button>
			</div>
			{#if hidden !== null}<SaveError title={m.failure_not_done()} error={hides.error} />{/if}
		</FailureNotice>
	{/if}
	{#if acts.error && actedName !== null && !actedHere}
		<div class="refused"><SaveError title={m.components_act_failed({ name: title(actedName) })} {...refusal(acts.error, title)} /></div>
	{/if}

	{#if waiting}
		<div class="kv-plate">
			<b>{m.components_third_title()}</b>
			<span>{waiting}</span>
			<div class="kv-links"><Button variant="link" onclick={onpick}>{m.components_third_open()}</Button></div>
		</div>
	{/if}

	{#if rows.length}
		<table class="kv-table components">
			<thead>
				<tr>
					<th>{m.components_col_name()}</th>
					<th>{m.components_col_state()}</th>
					<th>{m.components_col_size()}</th>
				</tr>
			</thead>
			<tbody>
				{#each rows as row (row.name)}
					<tr>
						<td>
							{#if row.href}<a class="kv-link" href={row.href}>{row.title}</a>{:else}{row.title}{/if}
							{#if row.thirdParty}<span class="kv-muted">{m.components_third_party()}</span>{/if}
							{#if row.description}<span class="desc">{row.description}</span>{/if}
						</td>
						<td>
							<span class="status">
								<!-- Точка с подписью не расстаются: на узком экране вниз уходит только ссылка. -->
								<span class="what">
									{#if row.tone === 'busy'}<LoadingSpinner size="sm" />{:else}<StatusDot variant={DOT[row.tone]} />{/if}
									<span>{row.status}</span>
								</span>
								{#if row.more}
									<Button
										variant="link"
										ariaLabel={row.more === 'reason'
											? m.components_reason_of({ name: row.title })
											: m.components_details_of({ name: row.title })}
										onclick={() => (openName = row.name)}>{row.more === 'reason' ? m.components_more_reason() : m.components_more_details()}</Button
									>
								{/if}
							</span>
						</td>
						<td>{row.diskBytes === null ? '—' : formatBytes(row.diskBytes, 1)}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	{:else}
		<div class="kv-plate">{m.components_empty()}</div>
	{/if}

	{#if operation}
		{#if operation.cancellable || aborting}
			<div class="kv-actions">
				<Button variant="secondary" size="md" loading={aborting} onclick={() => abort(operation.id)}>
					{removing ? m.components_cancel_removal() : m.components_cancel_install()}
				</Button>
			</div>
		{/if}
		<p class="leave">{removing ? m.components_leave_removal() : m.components_leave_install()}</p>
	{:else}
		<div class="kv-actions">
			<Button variant="secondary" size="md" disabled={held} onclick={onpick}>{m.components_change_set()}</Button>
		</div>
	{/if}
	{#if mine}<SaveError title={m.failure_not_done()} {...refusal(aborts.error, title)} />{/if}
</section>

{#if openRow && openShown}
	<ComponentStateModal
		row={openRow}
		shown={openShown}
		busy={acts.busy}
		operating={Boolean(catalog?.operation)}
		{...refusal(actedHere ? acts.error : null, title)}
		onaction={(action, settings) => void act(openRow.name, action, settings)}
		fromFile={catalog?.installed[openRow.name]?.relink ? updateFromFile : undefined}
		onclose={close}
	/>
{/if}

<style>
	.refused {
		margin-top: 14px;
	}

	.components td {
		vertical-align: top;
	}

	/* Только название с описанием: столбцу состояния перенос внутри слова отдал бы меньше слова. */
	.components td:first-child {
		overflow-wrap: anywhere;
	}

	.desc {
		display: block;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.status {
		display: inline-flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 4px 8px;
	}

	.what {
		display: inline-flex;
		align-items: center;
		gap: 8px;
	}

	.kv-actions {
		margin-top: 20px;
	}

	.leave {
		margin: 14px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	@media (max-width: 640px) {
		.kv-actions > :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
